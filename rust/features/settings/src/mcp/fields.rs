//! Field helpers and reusable sub-views for Settings → Connectors
//! (`mcp-oauth-metadata-field.tsx`, `mcp-provider-auth-fields.tsx`,
//! `provider-connector-key-sharing.tsx`, `mcp-secret-fields.tsx`, `mcp-oauth-client-fields.tsx`).

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_mcp::secrets::is_mcp_field_secret_marker;
use aiden_mcp::server::{McpServer, parse_mcp_oauth_metadata_url};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, info_hint, menu};
use aiden_ui::components::settings::{FieldLayout, field_rows};
use aiden_ui::info_hint::OpenHint;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, row, text};

use crate::Look;
use crate::widgets::{dialog_field, field};

/// `COMPOSIO_SERVICE_TOOL_NAME` (`renderer/shared/composio-service.ts`).
pub const COMPOSIO_SERVICE_TOOL_NAME: &str = "composio";

/// `isComposioServiceConnection(server)`.
pub fn is_composio_service_connection(server: &McpServer) -> bool {
    server.preset_id.as_deref() == Some("composio")
}

/// `composioServiceRequiresReview(hiddenTools)`: legacy individual tool restrictions keep Composio
/// off until the person explicitly allows the one service switch.
pub fn composio_service_requires_review(hidden_tools: &[String]) -> bool {
    hidden_tools.iter().any(|name| name != COMPOSIO_SERVICE_TOOL_NAME)
}

/// `argsToLines`: one argument per line, so arguments with embedded spaces survive editing.
pub fn args_to_lines(args: &[String]) -> String {
    args.join("\n")
}

/// `linesToArgs`: strips trailing `\r`, drops blank lines, preserves internal spaces.
pub fn lines_to_args(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// `mcpOAuthMetadataFieldError(value)`.
pub fn mcp_oauth_metadata_field_error(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    parse_mcp_oauth_metadata_url(trimmed, None).err()
}

/// `McpSecretFieldDraft`: one env variable or HTTP header row in the custom connector editor.
#[derive(Debug, Clone, PartialEq)]
pub struct McpSecretFieldDraft {
    pub key: String,
    pub name: TextEdit,
    /// A saved marker while `saved`, otherwise the value being typed.
    pub value: TextEdit,
    pub saved: bool,
    /// Written in `config.json` as plain text (not yet in the keychain): shown as text so saving
    /// from the editor is an informed approval.
    pub visible: bool,
}

/// `mcpSecretFieldDrafts(record)`.
pub fn mcp_secret_field_drafts(record: &BTreeMap<String, String>) -> Vec<McpSecretFieldDraft> {
    record
        .iter()
        .enumerate()
        .map(|(i, (name, value))| {
            let saved = is_mcp_field_secret_marker(value);
            McpSecretFieldDraft {
                key: format!("field-{}", i + 1),
                name: TextEdit::new(name),
                // A keychain marker is never drawn; a value still written in config.json is shown
                // as written so saving it is an informed approval.
                value: if saved { TextEdit::new(value).secure() } else { TextEdit::new(value) },
                saved,
                visible: !saved,
            }
        })
        .collect()
}

/// A new or replaced env/header value: typed as a password (`type="password"`).
pub fn new_secret_value() -> TextEdit {
    TextEdit::default().secure()
}

/// `mcpSecretFieldRecord(fields)`: rows without a name are dropped; later duplicate name wins.
pub fn mcp_secret_field_record(fields: &[McpSecretFieldDraft]) -> BTreeMap<String, String> {
    let mut record = BTreeMap::new();
    for field in fields {
        let name = field.name.text.trim();
        if !name.is_empty() {
            let val = if field.saved || field.visible {
                field.value.text.clone()
            } else {
                field.value.text.trim().to_owned()
            };
            record.insert(name.to_owned(), val);
        }
    }
    record
}

/// `McpOAuthClientSecretDraft`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpOAuthClientSecretDraft {
    pub value: TextEdit,
    pub saved: bool,
}

/// `mcpOAuthClientSecretDraft(value)`.
pub fn mcp_oauth_client_secret_draft(value: Option<&str>) -> McpOAuthClientSecretDraft {
    match value {
        Some(v) if is_mcp_field_secret_marker(v) => {
            McpOAuthClientSecretDraft { value: TextEdit::new(v).secure(), saved: true }
        }
        Some(v) => McpOAuthClientSecretDraft { value: TextEdit::new(v).secure(), saved: false },
        None => McpOAuthClientSecretDraft { value: new_secret_value(), saved: false },
    }
}

/// `mcpOAuthClientSecretValue(clientId, secret)`: kept marker, typed value, or `None` without id.
pub fn mcp_oauth_client_secret_value(client_id: &str, secret: &McpOAuthClientSecretDraft) -> Option<String> {
    if client_id.trim().is_empty() {
        return None;
    }
    if secret.saved {
        Some(secret.value.text.clone())
    } else if secret.value.text.is_empty() {
        None
    } else {
        Some(secret.value.text.clone())
    }
}

/// A provider summary for `mcpShareableProviders` and `ProviderConnectorKeySharing`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpShareableProviderView {
    pub id: String,
    pub label: String,
    pub is_builtin: bool,
    pub has_key: bool,
    /// `"api_key"` or `"oauth"`.
    pub credential_type: Option<String>,
    pub connector_key_sharing: bool,
}

/// `providerKeyShareable(provider)`: built-in provider with a saved API key (never OAuth/sign-in).
pub fn provider_key_shareable(provider: &McpShareableProviderView) -> bool {
    provider.is_builtin && provider.has_key && provider.credential_type.as_deref() == Some("api_key")
}

/// `mcpShareableProviders(providers, selectedId)`.
pub fn mcp_shareable_providers(
    providers: &[McpShareableProviderView],
    selected_id: &str,
) -> Vec<McpShareableProviderView> {
    providers
        .iter()
        .filter(|p| {
            p.is_builtin
                && ((p.has_key && p.credential_type.as_deref() == Some("api_key") && p.connector_key_sharing)
                    || (!selected_id.is_empty() && p.id == selected_id))
        })
        .cloned()
        .collect()
}

/// `McpOAuthMetadataField` view.
pub fn mcp_oauth_metadata_field<S: 'static>(
    key: &'static str,
    edit: &TextEdit,
    focused: bool,
    access: fn(&mut S) -> &mut TextEdit,
    set_focus: fn(&mut S, bool),
    (open_hint, hint_slot): (&OpenHint, fn(&mut S) -> &mut OpenHint),
    look: &Look,
) -> El {
    let error = mcp_oauth_metadata_field_error(&edit.text);
    let mut inner = col().w_full().gap(4.0).child(input(
        key,
        "Authorization metadata URL",
        edit,
        access,
        "Automatic discovery",
        (error.is_some(), false),
        Focus { focused, set: set_focus },
        &look.p,
        &look.t,
    ));
    if let Some(err) = error {
        inner = inner.child(
            el().key(format!("{key}-error"))
                .role("alert")
                .child(text(err).font(look.t.small).color(look.p.status(Tone::Red).ink).wrap()),
        );
    }
    let hint = info_hint(
        &format!("{key}-hint"),
        (
            "authorization metadata URL",
            "Use the address from your server administrator when automatic discovery fails. Changing it requires signing in again.",
        ),
        open_hint,
        hint_slot,
        &look.m,
        &look.p,
        &look.t,
    );
    dialog_field(
        &format!("{key}-field"),
        ("Authorization metadata URL", Some(hint)),
        Some("Optional metadata URL when automatic sign-in discovery fails."),
        inner,
        FieldLayout::Vertical,
        look,
    )
}

/// Key of the `Provider API key` select trigger in [`mcp_provider_auth_fields`].
pub const PROVIDER_AUTH_SELECT_KEY: &str = "mcp-provider-auth-select";
/// The `Do not share` option's id in the provider picker.
pub const PROVIDER_AUTH_NONE: &str = "none";

/// `onProviderChange(id)` handler.
pub type ProviderChangeHandler<S> = Rc<dyn Fn(&mut S, &str)>;
/// `onConsent(allowed)` handler.
pub type ProviderConsentHandler<S> = Box<dyn Fn(&mut S, bool, &mut Tx)>;

/// Callbacks for [`mcp_provider_auth_fields`].
pub struct McpProviderAuthHandlers<S> {
    /// Opens or closes the provider picker (a dismissal closes it).
    pub toggle_picker: Rc<dyn Fn(&mut S)>,
    /// `onProviderChange(id)`: `""` for `Do not share`.
    pub on_provider_change: ProviderChangeHandler<S>,
    /// `onConsent(allowed)`.
    pub on_consent: ProviderConsentHandler<S>,
}

/// `McpProviderAuthFields` view.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn mcp_provider_auth_fields<S: 'static>(
    provider_id: &str,
    endpoint: &str,
    approved: bool,
    busy: bool,
    disabled: bool,
    providers: &[McpShareableProviderView],
    picker_open: bool,
    handlers: McpProviderAuthHandlers<S>,
    look: &Look,
) -> El {
    mcp_provider_auth_fields_with(
        None,
        (provider_id, endpoint),
        (approved, busy, disabled),
        providers,
        picker_open,
        handlers,
        look,
    )
}

/// [`mcp_provider_auth_fields`] with the hint beside its label.
pub fn mcp_provider_auth_fields_with<S: 'static>(
    hint: Option<El>,
    (provider_id, endpoint): (&str, &str),
    (approved, busy, disabled): (bool, bool, bool),
    providers: &[McpShareableProviderView],
    picker_open: bool,
    handlers: McpProviderAuthHandlers<S>,
    look: &Look,
) -> El {
    let p = &look.p;
    let t = &look.t;
    let McpProviderAuthHandlers { toggle_picker, on_provider_change, on_consent } = handlers;
    let picker_control = if providers.is_empty() && provider_id.is_empty() {
        text("No provider keys are shared with connectors.").font(t.small).color(p.text2).wrap()
    } else {
        let value =
            providers.iter().find(|item| item.id == provider_id).map_or("Do not share", |item| item.label.as_str());
        let trigger = select_trigger(
            PROVIDER_AUTH_SELECT_KEY,
            "Provider API key",
            value,
            picker_open,
            (SelectSize::Small, false),
            {
                let toggle = toggle_picker.clone();
                move |s: &mut S| toggle(s)
            },
            p,
            t,
        );
        let mut control = row().w_full().min_w(0.0).child(trigger.grow(1.0).min_w(0.0));
        if picker_open {
            let mut entries = vec![MenuEntry::Item(MenuItem::new(PROVIDER_AUTH_NONE, "Do not share"))];
            entries.extend(providers.iter().map(|item| MenuEntry::Item(MenuItem::new(&item.id, &item.label))));
            let highlighted = if provider_id.is_empty() {
                Some(0)
            } else {
                providers.iter().position(|item| item.id == provider_id).map(|i| i + 1)
            };
            let change = on_provider_change;
            let close = toggle_picker;
            control = control.child(menu(
                "mcp-provider-auth-menu",
                PROVIDER_AUTH_SELECT_KEY,
                &entries,
                highlighted,
                MenuHandlers {
                    select: Rc::new(move |s: &mut S, id: &str, _tx: &mut Tx| {
                        change(s, if id == PROVIDER_AUTH_NONE { "" } else { id });
                    }),
                    highlight: Rc::new(|_s: &mut S, _row: Option<usize>| {}),
                    dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| close(s)),
                },
                &look.m,
                p,
                t,
            ));
        }
        control
    };
    let mut rows = vec![dialog_field(
        "mcp-provider-auth-field",
        ("Provider API key", hint),
        Some("Optional. Can’t be combined with OAuth or custom headers."),
        picker_control,
        FieldLayout::Split,
        look,
    )];
    if !provider_id.is_empty() {
        let target = if endpoint.is_empty() { "Add an HTTPS server URL" } else { endpoint };
        let next_allowed = !approved;
        let btn_label = if busy {
            "Updating…"
        } else if approved {
            "Stop sharing the key"
        } else {
            "Allow the key"
        };
        let status_copy = if approved {
            "Approved on this device."
        } else {
            "Not approved on this device. Saving the server does not grant access."
        };
        let consent_body = col()
            .w_full()
            .gap(8.0)
            .child(
                text(format!(
                    "Allow this server to receive the selected provider’s API key on every request: {target}"
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            )
            .child(
                row().child(
                    Button::new("mcp-provider-auth-consent", btn_label)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(disabled || busy)
                        .on_press(move |s: &mut S, tx| on_consent(s, next_allowed, tx))
                        .build(p, t),
                ),
            )
            .child(
                el().key("mcp-provider-auth-status")
                    .role("status")
                    .child(text(status_copy).font(t.small).color(p.text2).wrap()),
            );
        rows.push(dialog_field(
            "mcp-provider-auth-consent-field",
            ("Key sharing", None),
            Some("Only attended workspace chats can use this connection. Each device needs your approval; imports can’t approve it."),
            consent_body,
            FieldLayout::Vertical,
            look,
        ));
    }
    col().w_full().children(field_rows(rows, p))
}

/// `ProviderConnectorKeySharing` (Settings → Providers row). Returns empty `el()` when the
/// provider is not a built-in saved API key.
pub fn provider_connector_key_sharing<S: 'static>(
    provider: &McpShareableProviderView,
    busy: bool,
    on_toggle: impl Fn(&mut S, bool) + 'static,
    look: &Look,
) -> El {
    if !provider_key_shareable(provider) {
        return el();
    }
    let next = !provider.connector_key_sharing;
    let label = format!("Let custom connectors use the {} key", provider.label);
    let mut sw = switch(
        &format!("provider-connector-key-sharing-{}", provider.id),
        &label,
        provider.connector_key_sharing,
        move |s: &mut S| {
            if !busy {
                on_toggle(s, next);
            }
        },
        &look.p,
    );
    if busy {
        sw = sw.disabled(true);
    }
    field(
        &format!("provider-connector-key-sharing-field-{}", provider.id),
        "Let custom connectors use this key",
        Some(
            "Off by default. Each custom connector still needs your approval in Settings → Skills & Connectors → Connectors on this device.",
        ),
        sw,
        FieldLayout::Trailing,
        look,
    )
}
