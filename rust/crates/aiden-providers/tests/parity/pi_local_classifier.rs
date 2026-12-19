//! port-of: main/services/pi-local-classifier.test.ts
//!
//! The facade runs over the real `resolve_model_runtime_with` and the real llama.cpp client; only
//! the socket is replaced.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_providers::http::{FetchRequest, FetchResponse};
use aiden_providers::local_classifier::{
    LlamaCppClassifier, LocalClassification, LocalClassifierModels, LocalClassifierSource, local_classifier_base_url,
};
use aiden_providers::runtime::{ResolvedModelRuntime, RuntimeModels, StreamSimple, conservative_limits};

use crate::support::{FakeFetch, json};

fn provider() -> Provider {
    Provider {
        id: "custom:llama".into(),
        kind: "openai".into(),
        label: "Local llama".into(),
        base_url: "http://localhost:8080/proxy/v1/chat/completions".into(),
        deployment: Some("local".into()),
        needs_key: true,
        models: vec!["qwen".into(), "embedding".into()],
        model_metadata: Some(BTreeMap::from([(
            "embedding".to_owned(),
            ProviderModelMetadata {
                source: "provider".into(),
                model_type: Some("embedding".into()),
                ..ProviderModelMetadata::default()
            },
        )])),
        llama_cpp_classifier_enabled: Some(true),
        ..Provider::default()
    }
}

fn questions() -> Object {
    let all = json(
        r#"{"category":{"type":"choice","instructions":"Classify the topic","criteria":{"code":"Software","other":"Other"}}}"#,
    );
    all.as_object().unwrap().clone()
}

type Hook = Box<dyn Fn(&Saved) + Send + Sync>;

/// The saved settings and the key store.
struct Saved {
    provider: Mutex<Provider>,
    key: Mutex<String>,
    resolutions: AtomicUsize,
    after_resolve: Mutex<Option<Hook>>,
}

impl LocalClassifierSource for Saved {
    fn provider(&self, id: &str) -> Result<Option<Provider>, String> {
        Ok(Some(self.provider.lock().unwrap().clone()).filter(|provider| provider.id == id))
    }

    fn resolve_runtime(&self, _provider_id: &str, model_id: &str) -> Result<ResolvedModelRuntime, String> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        let provider = self.provider.lock().unwrap().clone();
        let key = self.key.lock().unwrap().clone();
        let catalog = aiden_providers::catalog::CatalogProvider {
            id: provider.id.clone(),
            kind: Some(provider.kind.clone()),
            base_url: provider.base_url.clone(),
            model_metadata: provider.model_metadata.clone(),
            deployment: provider.deployment.clone(),
        };
        let model = aiden_providers::generation_runtime::build_model(&catalog, model_id, &conservative_limits());
        let mut headers = Object::new();
        if provider.needs_key {
            headers.insert("x-fresh-auth", Value::from(key.as_str()));
        } else {
            headers.insert("authorization", Value::from("chat-placeholder"));
        }
        let streams: Arc<StreamSimple> = Arc::new(|_, _, _| panic!("Chat streaming must not be used"));
        let resolved = ResolvedModelRuntime {
            provider,
            model,
            models: Arc::new(RuntimeModels::streaming(Arc::clone(&streams))),
            api_key: Some(key),
            headers: Some(headers),
            streams,
            stable_heads: Arc::default(),
        };
        if let Some(hook) = self.after_resolve.lock().unwrap().as_ref() {
            hook(self);
        }
        Ok(resolved)
    }
}

struct Fixture {
    models: LocalClassifierModels,
    saved: Arc<Saved>,
    fetch: FakeFetch,
    status: Arc<Mutex<u16>>,
}

fn path_of(request: &FetchRequest) -> String {
    request.url.strip_prefix("http://localhost:8080").unwrap().to_owned()
}

fn header<'a>(request: &'a FetchRequest, name: &str) -> Option<&'a str> {
    request.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

fn fixture(initial: Provider) -> Fixture {
    let status = Arc::new(Mutex::new(200));
    let answered = Arc::clone(&status);
    let fetch = FakeFetch::new(move |request| {
        let status = *answered.lock().unwrap();
        if status != 200 {
            return Ok(FetchResponse::json(status, "Native llama-server endpoint unavailable"));
        }
        let body = json(request.body.as_deref().unwrap());
        Ok(FetchResponse::json(
            200,
            &if request.url.ends_with("/tokenize") {
                let tokens: Vec<u32> =
                    body.get("content").and_then(Value::as_str).unwrap().chars().map(u32::from).collect();
                format!(r#"{{"tokens":{tokens:?}}}"#)
            } else if request.url.ends_with("/apply-template") {
                r#"{"prompt":"Render the supplied classification question"}"#.to_owned()
            } else {
                r#"{"completion_probabilities":[{"top_logprobs":[{"id":65,"logprob":-0.1},{"id":66,"logprob":-2.5}]}]}"#
                    .to_owned()
            },
        ))
    });
    let saved = Arc::new(Saved {
        provider: Mutex::new(initial.clone()),
        key: Mutex::new("first-key".into()),
        resolutions: AtomicUsize::new(0),
        after_resolve: Mutex::new(None),
    });
    let client = Arc::new(LlamaCppClassifier::new(Arc::new(fetch.clone())));
    let models = LocalClassifierModels::new(&[initial], Arc::clone(&saved) as Arc<dyn LocalClassifierSource>, client);
    Fixture { models, saved, fetch, status }
}

impl Fixture {
    fn classify(&self) -> LocalClassification {
        self.classify_until(&|| false)
    }
    fn classify_until(&self, cancelled: &dyn Fn() -> bool) -> LocalClassification {
        let model = self.models.model("custom:llama", "qwen").unwrap();
        self.models.classify(&model.provider, &model.id, &json(r#"{"text":"a bug report"}"#), &questions(), cancelled)
    }
    fn requests(&self) -> Vec<FetchRequest> {
        self.fetch.requests.lock().unwrap().clone()
    }
    fn resolutions(&self) -> usize {
        self.saved.resolutions.load(Ordering::SeqCst)
    }
}

fn failure(result: LocalClassification) -> String {
    let LocalClassification::Failed(message) = result else { panic!("expected a failure, got {result:?}") };
    message
}

/// ts: only saved opt-in adds classifier inventory without chat pollution or startup requests
#[test]
fn only_saved_opt_in_adds_classifier_inventory_without_chat_pollution_or_startup_requests() {
    for off in [
        Provider { llama_cpp_classifier_enabled: Some(false), ..provider() },
        Provider { llama_cpp_classifier_enabled: None, ..provider() },
        Provider { deployment: Some("hosted".into()), ..provider() },
    ] {
        let f = fixture(off);
        assert!(f.models.is_empty());
        assert_eq!(f.models.available(None), Vec::new());
        assert_eq!((f.resolutions(), f.requests().len()), (0, 0));
    }
    let f = fixture(provider());
    let available = f.models.available(None);
    assert_eq!(available.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["qwen"]);
    assert_eq!(available[0].name, "qwen (llama.cpp classifier)");
    assert!(f.models.model("custom:llama", "embedding").is_none(), "an embedding model answers no questions");
    assert!(f.models.is_local_provider("custom:llama") && !f.models.is_local_provider("openai"));
    assert_eq!((f.resolutions(), f.requests().len()), (0, 0));
}

struct Several {
    saved: Mutex<Vec<Provider>>,
    reads: Mutex<Vec<String>>,
}

impl LocalClassifierSource for Several {
    fn provider(&self, id: &str) -> Result<Option<Provider>, String> {
        self.reads.lock().unwrap().push(id.to_owned());
        Ok(self.saved.lock().unwrap().iter().find(|provider| provider.id == id).cloned())
    }
    fn resolve_runtime(&self, _: &str, _: &str) -> Result<ResolvedModelRuntime, String> {
        panic!("Listing must not resolve credentials")
    }
}

/// ts: classifier inventory reads each opted-in provider once per listing and still honors revocation
#[test]
fn classifier_inventory_reads_each_opted_in_provider_once_per_listing_and_still_honors_revocation() {
    let first = Provider { models: vec!["qwen".into(), "phi".into(), "embedding".into()], ..provider() };
    let second = Provider {
        id: "custom:other".into(),
        base_url: "http://localhost:9090/v1".into(),
        models: vec!["mini".into()],
        model_metadata: None,
        ..provider()
    };
    let source = Arc::new(Several { saved: Mutex::new(vec![first.clone(), second.clone()]), reads: Mutex::default() });
    let fetch = FakeFetch::new(|_| panic!("Listing must not reach the server"));
    let models = LocalClassifierModels::new(
        &[first, second],
        Arc::clone(&source) as Arc<dyn LocalClassifierSource>,
        Arc::new(LlamaCppClassifier::new(Arc::new(fetch))),
    );
    let listed = |provider: Option<&str>| -> Vec<String> {
        models.available(provider).iter().map(|model| format!("{}/{}", model.provider, model.id)).collect()
    };
    assert_eq!(listed(None), ["custom:llama/qwen", "custom:llama/phi", "custom:other/mini"]);
    assert_eq!(*source.reads.lock().unwrap(), ["custom:llama", "custom:other"]);

    source.reads.lock().unwrap().clear();
    assert_eq!(listed(Some("custom:other")), ["custom:other/mini"]);
    assert_eq!(*source.reads.lock().unwrap(), ["custom:other"], "a provider-scoped listing reads only that provider");

    source.saved.lock().unwrap()[0].models = vec!["qwen".into()];
    source.saved.lock().unwrap()[1].llama_cpp_classifier_enabled = Some(false);
    assert_eq!(listed(None), ["custom:llama/qwen"]);
}

/// ts: real Pi classifier preserves proxy paths, reads current credentials and produces normalized answers
#[test]
fn real_pi_classifier_preserves_proxy_paths_reads_current_credentials_and_produces_normalized_answers() {
    let f = fixture(provider());
    *f.saved.key.lock().unwrap() = "rotated-key".into();
    // The caller names a provider and a model; it has no way to supply an endpoint or a header.
    let result = f.classify();
    let LocalClassification::Answered(answers) = result else { panic!("{result:?}") };
    let answer = answers.get("category").unwrap();
    assert_eq!(answer.get("type").and_then(Value::as_str), Some("choice"));
    assert_eq!(answer.get("choice").and_then(Value::as_str), Some("code"));
    assert!(answer.get("probabilities").unwrap().get("code").and_then(Value::as_f64).unwrap() > 0.9);
    assert_eq!(f.resolutions(), 1);
    let requests = f.requests();
    assert_eq!(
        requests.iter().map(path_of).collect::<BTreeSet<_>>(),
        BTreeSet::from(["/proxy/apply-template", "/proxy/completion", "/proxy/tokenize"].map(String::from))
    );
    for request in &requests {
        assert_eq!(header(request, "authorization"), Some("Bearer rotated-key"));
        assert_eq!(header(request, "x-fresh-auth"), Some("rotated-key"));
    }
    let completion = requests.iter().find(|request| request.url.ends_with("/completion")).unwrap();
    assert_eq!(json(completion.body.as_deref().unwrap()).get("n_predict").and_then(Value::as_i64), Some(1));
}

/// ts: keyless classification never sends the chat auth placeholder
#[test]
fn keyless_classification_never_sends_the_chat_auth_placeholder() {
    let f = fixture(Provider { needs_key: false, ..provider() });
    assert!(matches!(f.classify(), LocalClassification::Answered(_)));
    assert!(!f.requests().is_empty());
    for request in f.requests() {
        assert_eq!(header(&request, "authorization"), None);
    }
}

/// ts: capability revocation, endpoint changes and model removal fence dispatch even during credential resolution
#[test]
fn capability_revocation_endpoint_changes_and_model_removal_fence_dispatch_even_during_credential_resolution() {
    for change in [
        Provider { llama_cpp_classifier_enabled: Some(false), ..provider() },
        Provider { base_url: "http://other.local/v1".into(), ..provider() },
        Provider { models: Vec::new(), ..provider() },
        Provider { needs_key: false, ..provider() },
    ] {
        for during in [false, true] {
            let f = fixture(provider());
            if during {
                let change = change.clone();
                *f.saved.after_resolve.lock().unwrap() =
                    Some(Box::new(move |saved| *saved.provider.lock().unwrap() = change.clone()));
            } else {
                *f.saved.provider.lock().unwrap() = change.clone();
            }
            let message = failure(f.classify());
            assert!(message.contains("configuration changed"), "{message}");
            assert_eq!(f.requests().len(), 0);
        }
    }
}

/// ts: malformed endpoints, unsupported native APIs and cancellation fail without chat fallback
#[test]
fn malformed_endpoints_unsupported_native_apis_and_cancellation_fail_without_chat_fallback() {
    assert_eq!(
        local_classifier_base_url("http://localhost:8080/prefix/v1/chat/completions/").unwrap(),
        "http://localhost:8080/prefix/v1"
    );
    for base_url in ["file:///tmp/foo", "http://key:secret@localhost/v1", "http://localhost/v1?secret=yes"] {
        let f = fixture(Provider { base_url: base_url.into(), ..provider() });
        failure(f.classify());
        assert_eq!((f.resolutions(), f.requests().len()), (0, 0));
    }
    let f = fixture(provider());
    *f.status.lock().unwrap() = 404;
    assert_eq!(failure(f.classify()), "llama.cpp error (404): Native llama-server endpoint unavailable");

    let cancelled = fixture(provider());
    let abort = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&abort);
    *cancelled.saved.after_resolve.lock().unwrap() = Some(Box::new(move |_| stop.store(true, Ordering::SeqCst)));
    let result = cancelled.classify_until(&|| abort.load(Ordering::SeqCst));
    assert!(matches!(result, LocalClassification::Aborted(_)), "{result:?}");
    assert_eq!(cancelled.requests().len(), 0);
}
