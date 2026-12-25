//! `providers/radius-config.js`: the models a Radius account may use. An organization can switch
//! models off, so once this list is known it replaces the shipped one. Only a refresh the caller
//! starts fetches it.

use aiden_json::Value;
use aiden_pi_ai::Model;
use aiden_pi_ai::types::API_PI_MESSAGES;

use super::ProviderOAuth;
use super::shared::{get, json_or_null, ok};
use crate::pi_remote_catalog::{PiError, RefreshModelsContext, credential_access, credential_key};

const CONFIG_URL: &str = "https://radius.pi.dev/v1/config";

/// `isRadiusGatewayModel` and what `getRadiusModelsFromConfig` adds. Other entries are left out.
fn gateway_model(entry: &Value, base_url: &str) -> Option<Model> {
    let mut model = entry.as_object()?.clone();
    model.insert("api", Value::from(API_PI_MESSAGES));
    model.insert("provider", Value::from("radius"));
    model.insert("baseUrl", Value::from(base_url));
    aiden_json::from_value(Value::Object(model)).ok()
}

impl ProviderOAuth {
    /// `loadRadiusGatewayConfig`: the chat models of the account or key in `context`.
    ///
    /// # Errors
    /// The gateway could not be reached, refused or answered with something else. Never its text.
    pub fn radius_models(&self, context: &RefreshModelsContext<'_>) -> Result<Vec<Model>, PiError> {
        let credential = context.credential.as_ref();
        let key =
            credential.and_then(|credential| credential_access(credential).or_else(|| credential_key(credential)));
        let bearer = key.filter(|key| !key.is_empty()).map(|key| format!("Bearer {key}"));
        let mut headers = vec![("accept", "application/json")];
        headers.extend(bearer.as_deref().map(|bearer| ("authorization", bearer)));
        let response =
            self.send(get(CONFIG_URL, &headers), &context.signal).map_err(|failure| PiError::new(failure.message))?;
        if !ok(&response) {
            return Err(PiError::new(format!("Could not load the Radius config: {}", response.status)));
        }
        let config = json_or_null(&response);
        // The account's token goes to this address with every message.
        let base_url = config.get("baseUrl").and_then(Value::as_str).filter(|url| url.starts_with("https://"));
        let (Some(base_url), Some(models)) = (base_url, config.get("models").and_then(Value::as_array)) else {
            return Err(PiError::new("Invalid Radius config"));
        };
        Ok(models.iter().filter_map(|model| gateway_model(model, base_url)).collect())
    }
}
