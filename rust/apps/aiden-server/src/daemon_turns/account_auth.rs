//! What a stored account sign-in changes in a request (`Models.applyAuth`).

use aiden_json::Value;
use aiden_pi_ai::types::{Model, SimpleStreamOptions};

use super::ProviderAuthPort;

/// Puts the key, headers and address of `model`'s account sign-in, if it has one, in the request. They
/// replace the key that a turn began with, so a turn that outlasts its token goes on with the new one.
pub(super) fn apply(auth: &dyn ProviderAuthPort, model: &Model, options: &mut SimpleStreamOptions) -> Model {
    let mut model = model.clone();
    let Some(account) = auth.account_auth(&model.provider) else { return model };
    options.api_key = account.get("apiKey").and_then(Value::as_str).map(str::to_owned);
    if let Some(address) = account.get("baseUrl").and_then(Value::as_str) {
        address.clone_into(&mut model.base_url);
    }
    for (name, value) in account.get("headers").and_then(Value::as_object).into_iter().flatten() {
        options.headers.push((name.clone(), value.as_str().map(str::to_owned)));
    }
    model
}
