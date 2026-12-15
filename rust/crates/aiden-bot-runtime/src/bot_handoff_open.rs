//! What Open on a hand-off card does (`main/services/bot-runtime/bot-handoff-open.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::contracts::{BotHandoffKind, BotPendingHandoff, is_bot_handoff_open_url};
use crate::error::BotResult;

/// `BotHandoffOpenFrom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHandoffOpenFrom {
    /// The Mac.
    Desktop,
    /// A paired phone.
    Phone,
}

/// `BotHandoffOpened`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHandoffOpened {
    /// The system browser.
    External,
    /// The Bot's browser.
    Browser,
    /// The Bot's computer.
    Computer,
    /// The Bot's chat was brought forward.
    Focused,
    /// Nothing opened.
    None,
}

/// `BotHandoffOpened` wire string.
pub fn opened_str(opened: BotHandoffOpened) -> &'static str {
    match opened {
        BotHandoffOpened::External => "external",
        BotHandoffOpened::Browser => "browser",
        BotHandoffOpened::Computer => "computer",
        BotHandoffOpened::Focused => "focused",
        BotHandoffOpened::None => "none",
    }
}

/// The system browser opener.
pub type ExternalOpener = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;
/// Bring the chat forward.
pub type FocusChatOpener = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;
/// Open in the Bot's browser.
pub type BotBrowserOpener =
    Arc<dyn Fn(&str, &str, Option<&str>, &str) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync>;
/// Hand the Bot's computer to the person.
pub type BotComputerOpener =
    Arc<dyn Fn(&str, &str, Option<&str>) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync>;

/// `BotHandoffOpeners`.
#[derive(Clone)]
pub struct BotHandoffOpeners {
    /// The system browser.
    pub external: ExternalOpener,
    /// Bring Aiden forward on the Bot's chat.
    pub focus_chat: FocusChatOpener,
    /// The Bot's own browser.
    pub bot_browser: Option<BotBrowserOpener>,
    /// The Bot's own computer.
    pub bot_computer: Option<BotComputerOpener>,
    /// An opener error.
    pub on_opener_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl BotHandoffOpeners {
    /// Build openers with system browser and focus chat.
    pub fn new(
        external: impl Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync + 'static,
        focus_chat: impl Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            external: Arc::new(external),
            focus_chat: Arc::new(focus_chat),
            bot_browser: None,
            bot_computer: None,
            on_opener_error: None,
        }
    }

    fn report(&self, error: String) {
        if let Some(report) = &self.on_opener_error {
            report(error);
        }
    }
}

fn boxed<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> Pin<Box<dyn Future<Output = T> + Send>> {
    Box::pin(future)
}

async fn open_sign_in(
    prompt: &BotPendingHandoff,
    url: &str,
    openers: &BotHandoffOpeners,
) -> BotResult<BotHandoffOpened> {
    if prompt.target.unwrap_or(crate::contracts::BotHandoffTarget::Browser)
        == crate::contracts::BotHandoffTarget::Computer
    {
        let opened = match &openers.bot_computer {
            Some(opener) => opener(&prompt.bot_id, &prompt.wait_id, Some(url)).await?,
            None => false,
        };
        return Ok(if opened { BotHandoffOpened::Computer } else { BotHandoffOpened::None });
    }
    let opened = match &openers.bot_browser {
        Some(opener) => opener(&prompt.bot_id, &prompt.wait_id, Some(url), "sign_in").await?,
        None => false,
    };
    Ok(if opened { BotHandoffOpened::Browser } else { BotHandoffOpened::None })
}

async fn open_in_bot_browser(prompt: &BotPendingHandoff, url: Option<&str>, openers: &BotHandoffOpeners) -> bool {
    let Some(opener) = &openers.bot_browser else { return false };
    match opener(&prompt.bot_id, &prompt.wait_id, url, "handoff").await {
        Ok(opened) => opened,
        Err(error) => {
            openers.report(error.message().to_owned());
            false
        }
    }
}

async fn open_on_bot_screen(
    prompt: &BotPendingHandoff,
    target: crate::contracts::BotHandoffTarget,
    link: Option<&str>,
    openers: &BotHandoffOpeners,
) -> BotResult<BotHandoffOpened> {
    if target == crate::contracts::BotHandoffTarget::Computer {
        let opened = match &openers.bot_computer {
            Some(opener) => opener(&prompt.bot_id, &prompt.wait_id, link).await?,
            None => false,
        };
        return Ok(if opened { BotHandoffOpened::Computer } else { BotHandoffOpened::None });
    }
    Ok(if open_in_bot_browser(prompt, link, openers).await {
        BotHandoffOpened::Browser
    } else {
        BotHandoffOpened::None
    })
}

/// `openBotHandoff`.
pub fn open_bot_handoff(
    prompt: &BotPendingHandoff,
    from: BotHandoffOpenFrom,
    openers: &BotHandoffOpeners,
) -> Pin<Box<dyn Future<Output = BotResult<BotHandoffOpened>> + Send>> {
    let prompt = prompt.clone();
    let openers = openers.clone();
    boxed(async move {
        let url = prompt.open.as_ref().map(|open| open.url.clone());
        let link = url.as_deref().filter(|url| is_bot_handoff_open_url(url));
        if prompt.kind == BotHandoffKind::SignIn {
            if from == BotHandoffOpenFrom::Desktop {
                return match link {
                    None => Ok(BotHandoffOpened::None),
                    Some(link) => open_sign_in(&prompt, link, &openers).await,
                };
            }
            (openers.focus_chat)(&prompt.bot_id).await?;
            let mut opened = BotHandoffOpened::None;
            if let Some(link) = link {
                match open_sign_in(&prompt, link, &openers).await {
                    Ok(value) => opened = value,
                    Err(error) => openers.report(error.message().to_owned()),
                }
            }
            return Ok(if opened == BotHandoffOpened::None { BotHandoffOpened::Focused } else { opened });
        }
        if let Some(target) = prompt.target {
            if from == BotHandoffOpenFrom::Desktop {
                return open_on_bot_screen(&prompt, target, link, &openers).await;
            }
            (openers.focus_chat)(&prompt.bot_id).await?;
            let mut opened = BotHandoffOpened::None;
            match open_on_bot_screen(&prompt, target, link, &openers).await {
                Ok(value) => opened = value,
                Err(error) => openers.report(error.message().to_owned()),
            }
            return Ok(if opened == BotHandoffOpened::None { BotHandoffOpened::Focused } else { opened });
        }
        if from == BotHandoffOpenFrom::Phone {
            (openers.focus_chat)(&prompt.bot_id).await?;
            return Ok(BotHandoffOpened::Focused);
        }
        let Some(link) = link else { return Ok(BotHandoffOpened::None) };
        if open_in_bot_browser(&prompt, Some(link), &openers).await {
            return Ok(BotHandoffOpened::Browser);
        }
        if prompt.source == crate::contracts::BotHandoffSource::Rule {
            return Ok(BotHandoffOpened::None);
        }
        (openers.external)(link).await?;
        Ok(BotHandoffOpened::External)
    })
}
