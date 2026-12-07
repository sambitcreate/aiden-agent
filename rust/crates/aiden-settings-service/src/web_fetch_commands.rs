//! `web_fetch` settings IPC (`main/handlers/web-fetch.ts`): reading web pages, and extract mode
//! with its extraction model's account ID. Keys stay in the Web Search key pool; nothing here
//! accepts or returns key material.
//!
//! Dependencies are a small host trait so the channels can be registered and invoked without
//! Electron, exactly like the TS test seam.

use aiden_json::Value;

use crate::runtime_settings::{normalize_web_extract_account_id, parse_web_fetch_settings};

/// `WEB_FETCH_CHANNELS`.
pub const WEB_FETCH_CHANNELS: [&str; 4] = [
    "webSearch:pages:get",
    "webSearch:pages:setEnabled",
    "webSearch:pages:setExtractEnabled",
    "webSearch:pages:setExtractAccountId",
];

/// The renderer document is gone (`INACTIVE`).
pub const INACTIVE_RENDERER: &str = "The renderer document is no longer active.";

/// `WebFetchHandlerDependencies` without Electron: a liveness bit, a snapshot and a settings
/// update confined to the `webFetch` document.
pub trait WebFetchCommandHost {
    /// `snapshot()`: the renderer-safe settings snapshot.
    fn snapshot(&mut self) -> Result<Value, String>;
    /// `update(mutation, isCurrent)`: apply and persist the mutated `webFetch` document when the
    /// owner is still current.
    fn update(&mut self, mutation: &mut dyn FnMut(Value) -> Value, is_current: &dyn Fn() -> bool)
    -> Result<(), String>;
}

/// A registered set of `webSearch:pages:*` channels.
pub struct WebFetchCommands<'a> {
    host: &'a mut dyn WebFetchCommandHost,
    destroyed: bool,
}

impl<'a> WebFetchCommands<'a> {
    /// Channels over `host` for one renderer document; `destroyed` is its liveness check.
    pub fn new(host: &'a mut dyn WebFetchCommandHost, destroyed: bool) -> Self {
        Self { host, destroyed }
    }

    /// The channels this dispatcher answers.
    pub fn channels(&self) -> &'static [&'static str] {
        &WEB_FETCH_CHANNELS
    }

    fn live(&self) -> Result<(), String> {
        if self.destroyed { Err(INACTIVE_RENDERER.to_owned()) } else { Ok(()) }
    }

    fn snapshot_for(&mut self) -> Result<Value, String> {
        let snapshot = self.host.snapshot()?;
        self.live()?;
        Ok(snapshot)
    }

    fn change(
        &mut self,
        mut mutation: impl FnMut(Value) -> Value,
        is_current: impl Fn() -> bool,
    ) -> Result<Value, String> {
        self.live()?;
        self.host.update(&mut mutation, &is_current)?;
        self.snapshot_for()
    }

    /// Invoke one channel. Args match the renderer's payload order.
    pub fn invoke(&mut self, channel: &str, args: &[Value]) -> Result<Value, String> {
        let destroyed = self.destroyed;
        match channel {
            "webSearch:pages:get" => {
                self.live()?;
                self.snapshot_for()
            }
            "webSearch:pages:setEnabled" => {
                let Some(enabled) = args.first().and_then(Value::as_bool) else {
                    return Err("Reading web pages must be on or off.".to_owned());
                };
                self.change(
                    move |current| {
                        let mut next = current;
                        if let Some(record) = next.as_object_mut() {
                            record.insert("enabled", Value::Bool(enabled));
                        }
                        next
                    },
                    move || !destroyed,
                )
            }
            "webSearch:pages:setExtractEnabled" => {
                let Some(enabled) = args.first().and_then(Value::as_bool) else {
                    return Err("Extract mode must be on or off.".to_owned());
                };
                self.live()?;
                // Turning it on needs a working model; turning it off never does.
                if enabled {
                    let ready = self
                        .host
                        .snapshot()?
                        .get("extract")
                        .and_then(|extract| extract.get("ready"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !ready {
                        return Err(
                            "Add the Cloudflare account ID and at least one API key before turning on extract mode."
                                .to_owned(),
                        );
                    }
                }
                self.change(
                    move |current| {
                        let mut next = current;
                        if let Some(extract) = next
                            .as_object_mut()
                            .and_then(|record| record.get_mut("extract"))
                            .and_then(Value::as_object_mut)
                        {
                            extract.insert("enabled", Value::Bool(enabled));
                        }
                        next
                    },
                    move || !destroyed,
                )
            }
            "webSearch:pages:setExtractAccountId" => {
                let value = args.first();
                let raw = match value {
                    None | Some(Value::Null) => "",
                    Some(Value::String(text)) => text.as_str(),
                    Some(_) => return Err("The account ID must be text.".to_owned()),
                };
                let trimmed = aiden_shared::js::trim(raw);
                let account_id =
                    if trimmed.is_empty() { None } else { normalize_web_extract_account_id(&Value::from(trimmed)) };
                if !trimmed.is_empty() && account_id.is_none() {
                    return Err("A Cloudflare account ID is 32 letters and digits (0-9, a-f).".to_owned());
                }
                self.change(
                    move |current| {
                        let mut next = current;
                        if let Some(extract) = next
                            .as_object_mut()
                            .and_then(|record| record.get_mut("extract"))
                            .and_then(Value::as_object_mut)
                        {
                            extract.remove("accountId");
                            if let Some(account_id) = &account_id {
                                extract.insert("accountId", Value::from(account_id.as_str()));
                            }
                        }
                        next
                    },
                    move || !destroyed,
                )
            }
            _ => Err(format!("Unknown channel: {channel}.")),
        }
    }
}

/// Whether a stored `webFetch` document parses (used by the host's update path).
pub fn is_parsed_web_fetch_settings(value: &Value) -> bool {
    parse_web_fetch_settings(value).is_some()
}
