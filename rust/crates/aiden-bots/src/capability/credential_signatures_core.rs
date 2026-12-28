//! Keyed Bot provider credential signatures: `main/services/bot-capability-credential-signatures-core.ts`.

use std::sync::Arc;

use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::cleanup::mcp_authority_connection_snapshot;
use aiden_mcp_oauth::session::{McpOAuthSession, mcp_oauth_grant_identity};
use aiden_mcp_oauth::store::McpOAuthStoreError;
use serde_json::{Map, Value, json};

use crate::capability::abort::BotAbortSignal;
use crate::capability::inventory_support::ProviderConfig;
use crate::capability::shared::{CapResult, CapabilityError, canonical_json, hex_encode, hmac_sha256};

/// `botCredentialSignature`.
pub fn bot_credential_signature(key: &[u8], domain: &str, value: &Value) -> CapResult<String> {
    sign_canonical(key, domain, &canonical_json(value))
}

fn sign_canonical(key: &[u8], domain: &str, canonical: &str) -> CapResult<String> {
    if key.len() != 32 {
        return Err(CapabilityError::Message("Bot credential signature key is invalid.".to_owned()));
    }
    let prefix = format!("aiden-bot-{domain}-credential-v1\0");
    Ok(hex_encode(&hmac_sha256(key, &[prefix.as_bytes(), canonical.as_bytes()])))
}

/// `piCredentialGrantIdentity`.
pub fn pi_credential_grant_identity(credential: &Value) -> Value {
    match aiden_json::Value::from(credential.clone()) {
        aiden_json::Value::Object(object) => {
            Value::from(&aiden_secrets::pi_store::pi_credential_grant_identity(&object))
        }
        _ => credential.clone(),
    }
}

/// `providerConnectionSnapshot` in the signature's canonical form, where an absent `needsKey`
/// is spelled out rather than written as `null`.
fn canonical_provider_connection(provider: &ProviderConfig) -> String {
    format!(
        "{{\"baseUrl\":{},\"id\":{},\"kind\":{},\"needsKey\":{}}}",
        canonical_json(&Value::from(provider.base_url.as_str())),
        canonical_json(&Value::from(provider.id.as_str())),
        canonical_json(&Value::from(provider.kind.as_str())),
        provider.needs_key.map_or("<undefined>", |needs_key| if needs_key { "true" } else { "false" }),
    )
}

/// `BotProviderCredentialSignatureDependencies`.
pub trait BotProviderCredentialSignatureDependencies: Send + Sync {
    /// Read the stored builtin credential.
    fn read_builtin_credential(&self, provider_id: &str) -> CapResult<Option<Value>>;
    /// Read the custom provider credential.
    fn read_custom_credential(&self, provider: &ProviderConfig) -> CapResult<Option<Value>>;
}

/// The same credentials as a Pi that did not yet list Copilot's decision models stored them. Main
/// signs that list, so an approval from before it carries another signature for the same account.
pub struct WithoutClassifierModels(pub Arc<dyn BotProviderCredentialSignatureDependencies>);

impl BotProviderCredentialSignatureDependencies for WithoutClassifierModels {
    fn read_builtin_credential(&self, provider_id: &str) -> CapResult<Option<Value>> {
        let mut credential = self.0.read_builtin_credential(provider_id)?;
        if let Some(fields) = credential.as_mut().and_then(Value::as_object_mut)
            && fields.get("type").and_then(Value::as_str) == Some("oauth")
        {
            fields.remove(aiden_secrets::pi_store::CLASSIFIER_MODELS_FIELD);
        }
        Ok(credential)
    }

    fn read_custom_credential(&self, provider: &ProviderConfig) -> CapResult<Option<Value>> {
        self.0.read_custom_credential(provider)
    }
}

/// `createBotProviderCredentialSignatureCore`.
pub fn create_bot_provider_credential_signature_core(
    dependencies: Arc<dyn BotProviderCredentialSignatureDependencies>,
) -> impl Fn(&ProviderConfig, &[u8], &BotAbortSignal) -> CapResult<Option<String>> + Send + Sync {
    move |provider, key, signal| {
        signal.check()?;
        let credential: Option<Value>;
        if provider.is_builtin == Some(true) {
            if provider.needs_key == Some(true) {
                let stored = dependencies.read_builtin_credential(&provider.id)?;
                let Some(stored) = stored else { return Ok(None) };
                if stored.get("type").and_then(Value::as_str) == Some("api_key") {
                    let key_text = stored.get("key").and_then(Value::as_str).unwrap_or("").trim();
                    if key_text.is_empty() {
                        return Ok(None);
                    }
                }
                let mut wrapper = Map::new();
                wrapper.insert("source".to_owned(), Value::String("stored".to_owned()));
                wrapper.insert("value".to_owned(), pi_credential_grant_identity(&stored));
                credential = Some(Value::Object(wrapper));
            } else {
                let mut wrapper = Map::new();
                wrapper.insert("source".to_owned(), Value::String("keyless".to_owned()));
                wrapper.insert("value".to_owned(), Value::Null);
                credential = Some(Value::Object(wrapper));
            }
        } else {
            credential = dependencies.read_custom_credential(provider)?;
        }
        signal.check()?;
        let canonical = format!(
            "{{\"connection\":{},\"credential\":{},\"providerId\":{}}}",
            canonical_provider_connection(provider),
            canonical_json(&credential.unwrap_or(Value::Null)),
            canonical_json(&Value::from(provider.id.as_str())),
        );
        sign_canonical(key, "provider", &canonical).map(Some)
    }
}

/// A saved MCP sign-in as the signature sees it.
#[derive(Debug, Clone, Copy)]
pub enum BotMcpSignIn<'a> {
    /// The connection uses no OAuth sign-in.
    None,
    /// The saved session.
    Session(&'a McpOAuthSession),
    /// A saved sign-in exists but secure storage cannot read it.
    Unreadable,
}

/// `botMcpCredentialSignatureCore`: the connection's own configuration (stdio env, headers), a
/// preset API key, and the OAuth grant identity. Access tokens and expiry are left out, so a
/// routine refresh keeps the same credential incarnation.
pub fn bot_mcp_credential_signature_core(
    key: &[u8],
    server: &McpServer,
    preset_key: &Value,
    sign_in: BotMcpSignIn<'_>,
) -> CapResult<String> {
    let oauth_session = match sign_in {
        BotMcpSignIn::None => Value::Null,
        BotMcpSignIn::Unreadable => json!({ "unreadable": true }),
        BotMcpSignIn::Session(session) => mcp_oauth_grant_identity(session).map_or(Value::Null, |identity| {
            json!({
                "authorizationBinding": identity.authorization_binding,
                "clientId": identity.client_id,
                "grantId": identity.grant_id,
                "scope": identity.scope,
                "authorized": identity.authorized,
                "refreshable": identity.refreshable,
            })
        }),
    };
    bot_credential_signature(
        key,
        "mcp",
        &json!({
            // Display fields are not credentials: a rename keeps the incarnation.
            "server": Value::from(&mcp_authority_connection_snapshot(server).to_value()),
            "presetKey": preset_key,
            "oauthSession": oauth_session,
        }),
    )
}

/// `BotMcpCredentialSignatureDependencies`.
pub trait BotMcpCredentialSignatureDependencies: Send + Sync {
    /// The preset API key, or `null`.
    fn read_preset_key(&self, server: &McpServer) -> CapResult<Value>;
    /// The saved OAuth session of one server.
    fn read_oauth_session(&self, server_id: &str) -> Result<McpOAuthSession, McpOAuthStoreError>;
}

/// `createBotMcpCredentialSignatureCore`: one saved sign-in that secure storage cannot read signs
/// as a distinct "unreadable" credential instead of failing every other connection.
pub fn create_bot_mcp_credential_signature_core(
    dependencies: Arc<dyn BotMcpCredentialSignatureDependencies>,
) -> impl Fn(&McpServer, &[u8]) -> CapResult<String> + Send + Sync {
    move |server, key| {
        let preset_key = dependencies.read_preset_key(server)?;
        if !server.oauth {
            return bot_mcp_credential_signature_core(key, server, &preset_key, BotMcpSignIn::None);
        }
        match dependencies.read_oauth_session(&server.id) {
            Ok(session) => bot_mcp_credential_signature_core(key, server, &preset_key, BotMcpSignIn::Session(&session)),
            Err(error) if error.is_storage_unavailable() => {
                bot_mcp_credential_signature_core(key, server, &preset_key, BotMcpSignIn::Unreadable)
            }
            Err(error) => Err(CapabilityError::Message(error.message().to_owned())),
        }
    }
}
