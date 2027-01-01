//! What a stored account sign-in and the headers of `models.json` change in a request
//! (`Models.applyAuth`), and where they are looked up: a refresh waits for the provider and for other processes, so never on an async worker, and
//! Stop ends only the wait for it. The refresh itself goes on and saves the new token, since the
//! provider may already have retired the old one (`refreshStoredOAuthCredential`).

use std::future::Future;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use aiden_json::Value;
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::types::{Model, SimpleStreamOptions};

use super::{ProviderAuthPort, ResolvedCliRuntime};

/// How often a wait looks at its signal.
const SIGNAL_POLL: Duration = Duration::from_millis(20);

/// Runs `lookup` on a thread that may block. `None` when `cancelled` came first.
///
/// # Errors
/// What `lookup` says.
pub(super) async fn off_worker<T: Send + 'static>(
    cancelled: impl Future<Output = ()>,
    lookup: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<Option<T>, String> {
    let lookup = tokio::task::spawn_blocking(lookup);
    tokio::select! {
        biased;
        () = cancelled => Ok(None),
        found = lookup => found.map_err(|error| error.to_string())?.map(Some),
    }
}

/// [`off_worker`] for a caller that may block itself.
fn unless_aborted<T: Send + 'static>(
    abort: &AbortHandle,
    lookup: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (done, found) = channel();
    let lookup = move || drop(done.send(lookup()));
    // The server waits for its blocking threads when it stops, so a new token is still saved.
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => drop(runtime.spawn_blocking(lookup)),
        Err(_) => drop(std::thread::spawn(lookup)),
    }
    loop {
        match found.recv_timeout(SIGNAL_POLL) {
            Ok(found) => return found,
            Err(_) if abort.is_aborted() => return Err("Request was aborted".to_owned()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("The provider sign-in was not read.".to_owned()),
        }
    }
}

/// `runtime`'s model and `options` signed in, with its authority checked before and after.
///
/// # Errors
/// The authority is gone, or the sign-in could not be read or refreshed.
pub(super) fn signed(
    runtime: &ResolvedCliRuntime,
    mut options: SimpleStreamOptions,
) -> Result<(Model, SimpleStreamOptions), String> {
    if let Some(check) = &runtime.authority {
        check()?;
    }
    let key = runtime.auth.resolve_api_key(&runtime.model.provider, runtime.api_key.as_deref())?;
    if options.api_key.is_none() || options.api_key == runtime.api_key {
        options.api_key = key;
    }
    options.env = runtime.auth.request_env(&runtime.model.provider, &runtime.model.api)?;
    let model = apply(runtime.auth.as_ref(), &runtime.model, &mut options);
    let key = options.api_key.clone();
    runtime.headers.add_to(&mut options.headers, &model.provider, key.as_deref(), runtime.auth.as_ref())?;
    if let Some(check) = &runtime.authority {
        check()?;
    }
    Ok((model, options))
}

/// [`signed`], until `abort`.
///
/// # Errors
/// Like [`signed`], or the request was aborted.
pub(super) fn signed_unless_aborted(
    runtime: &ResolvedCliRuntime,
    options: SimpleStreamOptions,
    abort: &AbortHandle,
) -> Result<(Model, SimpleStreamOptions), String> {
    let runtime = runtime.clone();
    unless_aborted(abort, move || signed(&runtime, options))
}

/// Puts the key, headers and address of `model`'s account sign-in, if it has one, in the request. They
/// replace the key that a turn began with, so a turn that outlasts its token goes on with the new one.
fn apply(auth: &dyn ProviderAuthPort, model: &Model, options: &mut SimpleStreamOptions) -> Model {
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
