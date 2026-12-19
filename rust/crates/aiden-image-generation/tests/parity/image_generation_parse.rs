//! port-of: main/handlers/image-generation-parse.test.ts

use std::cell::RefCell;

use aiden_image_generation::action::run_image_generation_action;
use aiden_image_generation::error::{ImageGenerationError, ImageRuntimeError};
use aiden_image_generation::parse::{
    parse_add_custom_model_request, parse_model_ref, parse_provider_request, parse_set_default_model_request,
    parse_set_key_request, parse_set_model_enabled_request, parse_set_models_enabled_request,
};
use aiden_image_generation::types::{
    ImageGenerationActionResult, ImageGenerationAddCustomModelRequest, ImageGenerationErrorCode,
    ImageGenerationProviderId, ImageGenerationSetKeyRequest, ImageGenerationSetModelEnabledRequest,
    ImageGenerationState, ImageModelRef,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

const FAL: ImageGenerationProviderId = ImageGenerationProviderId::Fal;
const INVALID: &str = "Invalid Image Generation request.";

#[track_caller]
fn assert_invalid<T>(parsed: Result<T, ImageRuntimeError>, value: &Value) {
    let shown: String = aiden_json::to_string(value).chars().take(80).collect();
    assert_eq!(parsed.err().map(|error| error.to_string()).as_deref(), Some(INVALID), "{shown}");
}

/// ts: requests are accepted only in their exact shape
#[test]
fn requests_are_accepted_only_in_their_exact_shape() {
    assert_eq!(parse_provider_request(&json!({ "provider": "fal" })), Ok(FAL));
    assert_eq!(
        parse_set_key_request(&json!({ "provider": "replicate", "key": "r8_abc" })),
        Ok(ImageGenerationSetKeyRequest { provider: ImageGenerationProviderId::Replicate, key: "r8_abc".to_owned() })
    );
    assert_eq!(
        parse_set_model_enabled_request(&json!({ "provider": "openrouter", "id": "a/b", "enabled": false })),
        Ok(ImageGenerationSetModelEnabledRequest {
            provider: ImageGenerationProviderId::Openrouter,
            id: "a/b".to_owned(),
            enabled: false,
        })
    );
    assert_eq!(parse_set_default_model_request(&Value::Null), Ok(None));
    assert_eq!(
        parse_set_default_model_request(&json!({ "provider": "fal", "id": "fal-ai/flux/schnell" })),
        Ok(Some(ImageModelRef { provider: FAL, id: "fal-ai/flux/schnell".to_owned() }))
    );
    assert_eq!(
        parse_add_custom_model_request(
            &json!({ "provider": "fal", "id": "acme/model", "name": "", "editEndpoint": "acme/model/edit" })
        ),
        Ok(ImageGenerationAddCustomModelRequest {
            edit_endpoint: Some("acme/model/edit".to_owned()),
            ..ImageGenerationAddCustomModelRequest::new(FAL, "acme/model")
        })
    );

    for value in [json!({ "provider": "anthropic" }), json!({ "provider": "fal", "extra": true }), json!(["fal"])] {
        assert_invalid(parse_provider_request(&value), &value);
    }
    for value in [
        json!({ "provider": "fal" }),
        json!({ "provider": "fal", "key": 123 }),
        json!({ "provider": "fal", "key": "x".repeat(2000) }),
    ] {
        assert_invalid(parse_set_key_request(&value), &value);
    }
    let value = json!({ "provider": "fal", "id": "a/b", "enabled": "yes" });
    assert_invalid(parse_set_model_enabled_request(&value), &value);
    for value in [json!({ "provider": "fal", "id": "" }), json!({ "provider": "fal", "id": "x".repeat(201) })] {
        assert_invalid(parse_model_ref(&value), &value);
    }
    // An absent argument never reaches a Rust parser; the nearest is a value of the wrong type.
    let value = json!("undefined");
    assert_invalid(parse_set_default_model_request(&value), &value);
    for value in [
        json!({ "provider": "fal", "id": "a/b", "acceptsReferenceImages": "true" }),
        json!({ "provider": "fal", "id": "a/b", "unknownField": 1 }),
    ] {
        assert_invalid(parse_add_custom_model_request(&value), &value);
    }
}

/// ts: action results expose only known codes and messages
#[tokio::test]
async fn action_results_expose_only_known_codes_and_messages() {
    let unexpected = |error: &ImageRuntimeError| panic!("{error}");
    let state = ImageGenerationState { providers: Vec::new(), models: Vec::new(), default_model: None };
    let answered = state.clone();
    let result = run_image_generation_action(async { Ok(answered) }, unexpected).await;
    assert_eq!(result, ImageGenerationActionResult::Ok { state: state.clone() });

    let rejected = ImageGenerationError::new(ImageGenerationErrorCode::RejectedKey, "The fal image key was rejected.");
    assert_eq!(
        run_image_generation_action(async { Err(rejected.into()) }, unexpected).await,
        ImageGenerationActionResult::Err {
            code: ImageGenerationErrorCode::RejectedKey,
            message: "The fal image key was rejected.".to_owned(),
        }
    );
    let parsed = async { parse_provider_request(&json!({ "provider": "nope" })).map(|_| state) };
    assert_eq!(
        run_image_generation_action(parsed, unexpected).await,
        ImageGenerationActionResult::Err {
            code: ImageGenerationErrorCode::InvalidRequest,
            message: INVALID.to_owned(),
        }
    );

    let seen = RefCell::new(Vec::new());
    let leak = "EACCES /Users/me/secret path sk-or-leak";
    let failed = async { Err(ImageRuntimeError::Unexpected(leak.to_owned())) };
    let result = run_image_generation_action(failed, |error| seen.borrow_mut().push(error.to_string())).await;
    assert!(matches!(result, ImageGenerationActionResult::Err { .. }));
    assert!(!format!("{result:?}").contains("sk-or-leak"));
    assert_eq!(*seen.borrow(), [leak]);
}

fn changes(list: Vec<Value>) -> Value {
    let mut request = json!({});
    request.as_object_mut().unwrap().insert("changes", Value::Array(list));
    request
}

/// ts: bulk enable requests carry 1 to 2000 distinct, well-formed changes
#[test]
fn bulk_enable_requests_carry_1_to_2000_distinct_changes() {
    let change = |id: &str, enabled: bool| json!({ "provider": "fal", "id": id, "enabled": enabled });
    let parsed =
        |id: &str, enabled| ImageGenerationSetModelEnabledRequest { provider: FAL, id: id.to_owned(), enabled };
    assert_eq!(
        parse_set_models_enabled_request(&changes(vec![change("a/b", true), change("c/d", false)])),
        Ok(vec![parsed("a/b", true), parsed("c/d", false)])
    );
    // The same id under another provider is a different model.
    let other = json!({ "provider": "replicate", "id": "a/b", "enabled": true });
    assert_eq!(parse_set_models_enabled_request(&changes(vec![change("a/b", true), other])).unwrap().len(), 2);
    let at_limit: Vec<Value> = (0..2000).map(|index| change(&format!("m/{index}"), true)).collect();
    assert_eq!(parse_set_models_enabled_request(&changes(at_limit.clone())).unwrap().len(), 2000);

    let mut extra = changes(vec![change("a/b", true)]);
    extra.as_object_mut().unwrap().insert("extra", true.into());
    let mut over = at_limit;
    over.push(change("one/more", true));
    for value in [
        Value::Null,
        Value::Array(vec![change("a/b", true)]),
        changes(Vec::new()),
        json!({ "changes": "a/b" }),
        extra,
        changes(vec![change("a/b", true), change("a/b", false)]),
        json!({ "changes": [{ "provider": "anthropic", "id": "a/b", "enabled": true }] }),
        json!({ "changes": [{ "provider": "fal", "id": "a/b", "enabled": "yes" }] }),
        json!({ "changes": [{ "provider": "fal", "id": "a/b" }] }),
        changes(over),
    ] {
        assert_invalid(parse_set_models_enabled_request(&value), &value);
    }
}
