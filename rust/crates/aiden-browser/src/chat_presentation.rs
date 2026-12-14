//! Per-chat browser presentation intent & tab activation planning
//! (`main/services/browser/chat-presentation.ts`).

use std::collections::BTreeMap;

/// Monotonic foreground presentation intent (`BrowserPresentationIntent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserPresentationIntent {
    /// Positive monotonic intent sequence.
    pub sequence: u64,
    /// Foreground chat id (`None` represents the no-chat / draft state).
    pub chat_id: Option<String>,
}

/// Remembered per-chat tab selection (`rememberChatSelection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RememberedChatSelection {
    /// Owning or presenting chat id.
    pub chat_id: String,
    /// Tab id remembered for that chat.
    pub tab_id: String,
}

/// Result of [`plan_browser_tab_activation`] (`BrowserTabActivationPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTabActivationPlan {
    /// Remembered chat selection to persist without changing a shared page's owner.
    pub remember_chat_selection: Option<RememberedChatSelection>,
    /// Keep the visible foreground guest and `activeTabId` untouched.
    pub preserve_foreground: bool,
    /// Transfer floating presentation from the previous tab to the target tab.
    pub transfer_floating: bool,
    /// Hide the previously visible guest before activating the target tab.
    pub hide_previous: bool,
}

/// `validBrowserPresentationIntent`.
pub fn valid_browser_presentation_intent(value: Option<i64>) -> Option<u64> {
    let n = value?;
    (n > 0).then_some(n as u64)
}

/// `advanceBrowserPresentationIntent`.
pub fn advance_browser_presentation_intent(
    current: Option<&BrowserPresentationIntent>,
    intent: Option<i64>,
    chat_id: Option<&str>,
) -> Option<BrowserPresentationIntent> {
    let Some(seq) = valid_browser_presentation_intent(intent) else {
        return current.cloned();
    };
    match current {
        None => Some(BrowserPresentationIntent { sequence: seq, chat_id: chat_id.map(str::to_owned) }),
        Some(cur) if seq > cur.sequence => {
            Some(BrowserPresentationIntent { sequence: seq, chat_id: chat_id.map(str::to_owned) })
        }
        Some(cur) => Some(cur.clone()),
    }
}

/// Input to [`can_admit_restore_selection`].
#[derive(Debug, Clone)]
pub struct RestoreSelectionCheck<'a> {
    /// Current workspace `activeTabId`.
    pub active_tab_id: Option<&'a str>,
    /// Expected `previousTabId` recorded when the restore was dispatched.
    pub previous_tab_id: Option<&'a str>,
    /// `presentationChatId` on the target tab.
    pub target_presentation_chat_id: Option<&'a str>,
    /// Requesting chat context.
    pub context_presentation_chat_id: Option<&'a str>,
    /// Optional monotonic intent token supplied by the caller.
    pub intent: Option<i64>,
    /// Current workspace foreground intent.
    pub current_intent: Option<&'a BrowserPresentationIntent>,
}

/// `canAdmitRestoreSelection`.
pub fn can_admit_restore_selection(params: &RestoreSelectionCheck<'_>) -> bool {
    if params.active_tab_id != params.previous_tab_id {
        return false;
    }
    if let Some(target_chat) = params.target_presentation_chat_id
        && Some(target_chat) != params.context_presentation_chat_id
    {
        return false;
    }
    if params.intent.is_some() && valid_browser_presentation_intent(params.intent).is_none() {
        return false;
    }
    if let Some(current) = params.current_intent {
        let Some(seq) = valid_browser_presentation_intent(params.intent) else {
            return false;
        };
        if seq < current.sequence {
            return false;
        }
        if current.chat_id.as_deref() != params.context_presentation_chat_id {
            return false;
        }
    }
    true
}

/// Target tab descriptor for [`plan_browser_tab_activation`].
#[derive(Debug, Clone)]
pub struct ActivationTarget<'a> {
    /// Tab id.
    pub id: &'a str,
    /// Optional owning chat id.
    pub presentation_chat_id: Option<&'a str>,
}

/// Previous active tab descriptor for [`plan_browser_tab_activation`].
#[derive(Debug, Clone)]
pub struct ActivationPrevious<'a> {
    /// Tab id.
    pub id: &'a str,
    /// Whether the tab's native guest is currently visible.
    pub visible: bool,
    /// Whether the tab is currently floating.
    pub floating: bool,
    /// Optional owning chat id.
    pub presentation_chat_id: Option<&'a str>,
    /// Optional chat id currently presenting this tab.
    pub presented_by_chat_id: Option<&'a str>,
}

/// Input to [`plan_browser_tab_activation`].
#[derive(Debug, Clone)]
pub struct TabActivationParams<'a> {
    /// Target tab being activated.
    pub target: ActivationTarget<'a>,
    /// Currently active tab, if any.
    pub previous: Option<ActivationPrevious<'a>>,
    /// Chat initiating the activation.
    pub initiating_chat_id: Option<&'a str>,
    /// True when the activation originates from a page whose presentation identity is known.
    pub explicit_initiator: bool,
    /// Authoritative foreground presentation intent, if any.
    pub foreground_intent: Option<&'a BrowserPresentationIntent>,
    /// Whether background chats must preserve the visible foreground guest.
    pub preserve_foreground: bool,
}

/// `planBrowserTabActivation`.
pub fn plan_browser_tab_activation(params: &TabActivationParams<'_>) -> BrowserTabActivationPlan {
    let chat_id = params.initiating_chat_id.or(params.target.presentation_chat_id);
    let has_initiator = chat_id.is_some() || params.explicit_initiator;
    let previous = params.previous.as_ref();
    let foreground_chat_id = if let Some(intent) = params.foreground_intent {
        intent.chat_id.as_deref()
    } else {
        previous.and_then(|p| p.presentation_chat_id.or(p.presented_by_chat_id))
    };
    let remember_chat_id = if has_initiator { chat_id } else { foreground_chat_id };
    let remember_chat_selection = remember_chat_id
        .map(|cid| RememberedChatSelection { chat_id: cid.to_owned(), tab_id: params.target.id.to_owned() });

    if has_initiator
        && params.preserve_foreground
        && let Some(prev) = previous
        && (prev.visible || params.foreground_intent.is_some())
        && prev.id != params.target.id
        && foreground_chat_id != chat_id
    {
        return BrowserTabActivationPlan {
            remember_chat_selection,
            preserve_foreground: true,
            transfer_floating: false,
            hide_previous: false,
        };
    }

    if let Some(prev) = previous
        && prev.id != params.target.id
    {
        let previous_chat_id = prev.presentation_chat_id.or(prev.presented_by_chat_id);
        let can_transfer_floating = prev.floating
            && (previous_chat_id.is_none() || (!has_initiator && chat_id.is_none()) || previous_chat_id == chat_id);
        return BrowserTabActivationPlan {
            remember_chat_selection,
            preserve_foreground: false,
            transfer_floating: can_transfer_floating,
            hide_previous: !can_transfer_floating && prev.visible,
        };
    }

    BrowserTabActivationPlan {
        remember_chat_selection,
        preserve_foreground: false,
        transfer_floating: false,
        hide_previous: false,
    }
}

/// Output of [`resolve_browser_popup_presentation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupPresentation {
    /// Inherited tab ownership (remains `None` for ownerless source tabs).
    pub presentation_chat_id: Option<String>,
    /// Initiating chat identity for activation planning.
    pub initiating_chat_id: Option<String>,
    /// Always `true`: a popup has an explicit source page identity.
    pub explicit_initiator: bool,
}

/// `resolveBrowserPopupPresentation`.
pub fn resolve_browser_popup_presentation(
    presentation_chat_id: Option<&str>,
    presented_by_chat_id: Option<&str>,
) -> PopupPresentation {
    PopupPresentation {
        presentation_chat_id: presentation_chat_id.map(str::to_owned),
        initiating_chat_id: presentation_chat_id.or(presented_by_chat_id).map(str::to_owned),
        explicit_initiator: true,
    }
}

/// `resolveBrowserShowChatId`.
pub fn resolve_browser_show_chat_id<'a>(
    initiating_chat_id: Option<&'a str>,
    tab_presentation_chat_id: Option<&'a str>,
) -> Option<&'a str> {
    initiating_chat_id.or(tab_presentation_chat_id)
}

/// Tab candidate for [`find_reusable_browser_tab`].
pub trait ReusableTabCandidate {
    /// Current tab URL.
    fn tab_url(&self) -> &str;
    /// Optional owning chat id.
    fn tab_presentation_chat_id(&self) -> Option<&str>;
}

/// `findReusableBrowserTab`.
pub fn find_reusable_browser_tab<'a, T, F>(
    tabs: &'a [T],
    url: &str,
    initiating_chat_id: Option<&str>,
    matches_url: F,
) -> Option<&'a T>
where
    T: ReusableTabCandidate,
    F: Fn(&str, &str) -> bool,
{
    if let Some(chat_id) = initiating_chat_id
        && let Some(owned) =
            tabs.iter().find(|c| c.tab_presentation_chat_id() == Some(chat_id) && matches_url(c.tab_url(), url))
    {
        return Some(owned);
    }
    tabs.iter().find(|c| c.tab_presentation_chat_id().is_none() && matches_url(c.tab_url(), url))
}

/// `pruneRememberedBrowserTab`.
pub fn prune_remembered_browser_tab(
    selected_tab_id_by_chat: Option<&BTreeMap<String, String>>,
    closed_tab_id: &str,
) -> Option<BTreeMap<String, String>> {
    let map = selected_tab_id_by_chat?;
    let mut changed = false;
    let mut next = BTreeMap::new();
    for (chat_id, tab_id) in map {
        if tab_id == closed_tab_id {
            changed = true;
        } else {
            next.insert(chat_id.clone(), tab_id.clone());
        }
    }
    if !changed {
        return Some(map.clone());
    }
    (!next.is_empty()).then_some(next)
}
