//! DTOs for the owned host's private setup channel. No persistence or network work.
//! The original desktop services own normalization, readiness and progress policy.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

pub const MAX_FRAME_BYTES: usize = 65_536;
pub const MAX_PROFILE_NAME_LENGTH: usize = 80;
const MAX_IDENTITY_UTF16: usize = 128;
const MAX_SAFE_MODEL_COUNT: u64 = 9_007_199_254_740_991;
const INVALID: &str = "Invalid local setup response.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Incomplete,
    Deferred,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SatisfiedStep {
    None,
    Profile,
    Provider,
    Bots,
    Tour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FinishOutcome {
    Completed,
    Deferred,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Onboarding {
    pub version: u8,
    pub outcome: Outcome,
    pub last_satisfied_step: SatisfiedStep,
    #[serde(
        default,
        deserialize_with = "optional_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub selected_provider_id: Option<String>,
    pub profile_ready: bool,
    pub provider_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvailableProvider {
    pub id: String,
    #[serde(deserialize_with = "positive_model_count")]
    pub model_count: u64,
}

fn positive_model_count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let count = u64::deserialize(d)?;
    if count == 0 || count > MAX_SAFE_MODEL_COUNT {
        return Err(serde::de::Error::custom("Invalid setup model count."));
    }
    Ok(count)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "RawSnapshot")]
pub struct Snapshot {
    /// Echo this exact string. It is not a state version or a sortable counter.
    pub revision: String,
    pub profile: Option<Profile>,
    pub onboarding: Onboarding,
    pub available_providers: Vec<AvailableProvider>,
}

// A wrapper makes `profile` required while still allowing an explicit null.
struct NullableProfile(Option<Profile>);

impl<'de> Deserialize<'de> for NullableProfile {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ProfileVisitor;
        impl<'de> serde::de::Visitor<'de> for ProfileVisitor {
            type Value = NullableProfile;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a profile object or null")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(NullableProfile(None))
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                Profile::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(|profile| NullableProfile(Some(profile)))
            }
        }
        d.deserialize_any(ProfileVisitor)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawSnapshot {
    revision: String,
    profile: NullableProfile,
    onboarding: Onboarding,
    available_providers: Vec<AvailableProvider>,
}

fn optional_text<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn identity(value: &str) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= MAX_IDENTITY_UTF16
}

impl TryFrom<RawSnapshot> for Snapshot {
    type Error = &'static str;

    fn try_from(raw: RawSnapshot) -> Result<Self, Self::Error> {
        if !identity(&raw.revision)
            || raw.onboarding.version != 2
            || raw
                .onboarding
                .selected_provider_id
                .as_deref()
                .is_some_and(|id| !identity(id))
            || raw
                .available_providers
                .iter()
                .any(|provider| !identity(&provider.id))
        {
            return Err(INVALID);
        }
        let snapshot = Self {
            revision: raw.revision,
            profile: raw.profile.0,
            onboarding: raw.onboarding,
            available_providers: raw.available_providers,
        };
        // Saved legacy profile names are normalized by the host, but are not
        // revalidated against today's 80-scalar edit limit on snapshot reads.
        // The existing private-frame budget bounds names and the model inventory.
        if serde_json::to_vec(&snapshot).map_err(|_| INVALID)?.len() > MAX_FRAME_BYTES {
            return Err(INVALID);
        }
        Ok(snapshot)
    }
}

impl Snapshot {
    pub fn parse(value: Value) -> Result<Self, String> {
        serde_json::from_value(value).map_err(|_| INVALID.to_owned())
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(INVALID.to_owned());
        }
        serde_json::from_slice(bytes).map_err(|_| INVALID.to_owned())
    }

    pub fn needs_onboarding(&self) -> bool {
        self.onboarding.outcome == Outcome::Incomplete
    }

    /// Mirrors the original desktop's readiness-based Profile/Provider/Tour index.
    pub fn step_index(&self) -> usize {
        if !self.onboarding.profile_ready {
            0
        } else if !self.onboarding.provider_ready {
            1
        } else {
            2
        }
    }
}

/// A private request with no caller-supplied readiness or stored progress fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    method: &'static str,
    params: Value,
}

impl Request {
    pub fn get() -> Self {
        Self {
            method: "onboarding.get",
            params: json!({}),
        }
    }

    pub fn save_profile(revision: &str, name: &str) -> Result<Self, String> {
        // Preserve raw input. The host's original validator applies NFKC,
        // control replacement, whitespace collapse and the 80-scalar limit.
        Self::mutation(
            "onboarding.saveProfile",
            revision,
            json!({"revision": revision, "name": name}),
        )
    }

    pub fn set_provider(revision: &str, provider_id: &str) -> Result<Self, String> {
        if !identity(provider_id) {
            return Err("Invalid setup provider.".to_owned());
        }
        Self::mutation(
            "onboarding.setStep",
            revision,
            json!({
                "revision": revision, "step": "provider", "selectedProviderId": provider_id,
            }),
        )
    }

    pub fn finish(
        revision: &str,
        outcome: FinishOutcome,
        provider_id: Option<&str>,
    ) -> Result<Self, String> {
        if provider_id.is_some_and(|id| !identity(id)) {
            return Err("Invalid setup provider.".to_owned());
        }
        let mut params = json!({"revision": revision, "outcome": outcome});
        if let Some(id) = provider_id {
            params["selectedProviderId"] = json!(id);
        }
        Self::mutation("onboarding.finish", revision, params)
    }

    fn mutation(method: &'static str, revision: &str, params: Value) -> Result<Self, String> {
        if !identity(revision) {
            return Err("Invalid setup revision.".to_owned());
        }
        // Leave room for the existing host envelope in the same frame budget.
        let envelope = json!({"id": "00000000-0000-0000-0000-000000000000", "method": method, "params": params});
        if serde_json::to_vec(&envelope)
            .map_err(|_| "Invalid setup request.")?
            .len()
            + 1
            > MAX_FRAME_BYTES
        {
            return Err("Setup request is too large.".to_owned());
        }
        Ok(Self { method, params })
    }

    pub fn method(&self) -> &'static str {
        self.method
    }
    pub fn params(&self) -> &Value {
        &self.params
    }
    pub fn into_parts(self) -> (&'static str, Value) {
        (self.method, self.params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Value {
        json!({
            "revision": "launch-owned:1", "profile": null,
            "onboarding": {"version": 2, "outcome": "incomplete", "lastSatisfiedStep": "none", "profileReady": false, "providerReady": false},
            "availableProviders": [{"id": "local", "modelCount": 1}],
        })
    }

    #[test]
    fn fresh_snapshot_does_not_seed_profile_or_infer_readiness_from_inventory() {
        let snapshot = Snapshot::from_slice(&serde_json::to_vec(&fresh()).unwrap()).unwrap();
        assert_eq!(snapshot.profile, None);
        assert_eq!(snapshot.available_providers[0].model_count, 1);
        assert!(snapshot.needs_onboarding());
        assert_eq!(snapshot.step_index(), 0);
    }

    #[test]
    fn saved_profile_does_not_prove_profile_step_or_provider_evidence() {
        let mut value = fresh();
        value["profile"] = json!({"name": "Saved preference"});
        value["onboarding"]["selectedProviderId"] = json!("local");
        let snapshot = Snapshot::parse(value).unwrap();
        assert_eq!(snapshot.profile.as_ref().unwrap().name, "Saved preference");
        assert_eq!(snapshot.step_index(), 0);
    }

    #[test]
    fn readiness_controls_navigation_and_deferred_is_not_completed() {
        let mut value = fresh();
        value["onboarding"]["profileReady"] = json!(true);
        value["onboarding"]["outcome"] = json!("deferred");
        value["onboarding"]["lastSatisfiedStep"] = json!("profile");
        let deferred = Snapshot::parse(value.clone()).unwrap();
        assert!(!deferred.needs_onboarding());
        assert_eq!(deferred.onboarding.outcome, Outcome::Deferred);
        assert_eq!(deferred.step_index(), 1);
        value["onboarding"]["providerReady"] = json!(true);
        assert_eq!(Snapshot::parse(value).unwrap().step_index(), 2);
    }

    #[test]
    fn rejects_unknown_fields_at_every_object_level() {
        let mut root = fresh();
        root["profileReady"] = json!(true);
        assert!(Snapshot::parse(root).is_err());
        let mut profile = fresh();
        profile["profile"] = json!({"name": "Person", "prompt": "untrusted"});
        assert!(Snapshot::parse(profile).is_err());
        let mut onboarding = fresh();
        onboarding["onboarding"]["completed"] = json!(true);
        assert!(Snapshot::parse(onboarding).is_err());
        let mut provider = fresh();
        provider["availableProviders"][0]["apiKey"] = json!("untrusted");
        assert!(Snapshot::parse(provider).is_err());
    }

    #[test]
    fn rejects_missing_or_malformed_required_fields_and_explicit_null_selection() {
        for key in ["revision", "profile", "onboarding", "availableProviders"] {
            let mut value = fresh();
            value.as_object_mut().unwrap().remove(key);
            assert!(Snapshot::parse(value).is_err(), "missing {key}");
        }
        for (key, malformed) in [
            ("version", json!(3)),
            ("version", json!("2")),
            ("outcome", json!("skipped")),
            ("lastSatisfiedStep", json!("workspace")),
            ("profileReady", json!(1)),
            ("providerReady", Value::Null),
            ("selectedProviderId", Value::Null),
        ] {
            let mut value = fresh();
            value["onboarding"][key] = malformed;
            assert!(Snapshot::parse(value).is_err(), "malformed {key}");
        }
        let mut value = fresh();
        value["availableProviders"][0]["modelCount"] = json!([1]);
        assert!(Snapshot::parse(value).is_err());
    }

    #[test]
    fn model_count_is_a_positive_safe_integer_without_an_inventory_size_cap() {
        let mut value = fresh();
        value["availableProviders"][0]["modelCount"] = json!(9_007_199_254_740_991_u64);
        let snapshot = Snapshot::parse(value).unwrap();
        assert_eq!(
            snapshot.available_providers[0].model_count,
            9_007_199_254_740_991
        );
        assert!(!snapshot.onboarding.provider_ready);
        for invalid in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992_u64),
            json!(u64::MAX),
            json!("1"),
            Value::Null,
            json!([]),
            json!(["model"]),
        ] {
            let mut value = fresh();
            value["availableProviders"][0]["modelCount"] = invalid;
            assert!(Snapshot::parse(value).is_err());
        }
        let mut missing = fresh();
        missing["availableProviders"][0]
            .as_object_mut()
            .unwrap()
            .remove("modelCount");
        assert!(Snapshot::parse(missing).is_err());
        let mut old_inventory = fresh();
        old_inventory["availableProviders"][0] = json!({"id": "local", "modelIds": ["model"]});
        assert!(Snapshot::parse(old_inventory).is_err());
        for invalid_list in [Value::Null, json!({}), json!([null])] {
            let mut value = fresh();
            value["availableProviders"] = invalid_list;
            assert!(Snapshot::parse(value).is_err());
        }
    }

    #[test]
    fn identity_limits_use_javascript_utf16_and_revision_stays_opaque() {
        let mut value = fresh();
        value["revision"] = json!("arbitrary owner/operation");
        value["availableProviders"][0]["id"] = json!("🚀".repeat(64));
        assert_eq!(
            Snapshot::parse(value.clone()).unwrap().revision,
            "arbitrary owner/operation"
        );
        value["availableProviders"][0]["id"] = json!("🚀".repeat(65));
        assert!(Snapshot::parse(value).is_err());
        for revision in ["".to_owned(), "x".repeat(129)] {
            let mut value = fresh();
            value["revision"] = json!(revision);
            assert!(Snapshot::parse(value).is_err());
        }
    }

    #[test]
    fn snapshot_and_raw_frame_budgets_bound_large_inventory_and_names() {
        let mut value = fresh();
        value["availableProviders"] = json!(vec![json!({"id": "local", "modelCount": 1}); 3000]);
        assert!(Snapshot::parse(value).is_err());
        let mut oversized_name = fresh();
        oversized_name["profile"] = json!({"name": "x".repeat(MAX_FRAME_BYTES)});
        assert!(Snapshot::parse(oversized_name).is_err());
        let mut bytes = serde_json::to_vec(&fresh()).unwrap();
        bytes.resize(MAX_FRAME_BYTES + 1, b' ');
        assert!(Snapshot::from_slice(&bytes).is_err());
        let mut legacy = fresh();
        legacy["profile"] = json!({"name": "x".repeat(81)});
        assert_eq!(
            Snapshot::parse(legacy).unwrap().profile.unwrap().name.len(),
            81
        );
    }

    #[test]
    fn malformed_json_and_duplicate_security_fields_are_rejected() {
        assert!(Snapshot::from_slice(b"{").is_err());
        let bytes = serde_json::to_string(&fresh()).unwrap();
        let duplicate = bytes.replacen("{", "{\"revision\":\"other-owner\",", 1);
        assert!(Snapshot::from_slice(duplicate.as_bytes()).is_err());
    }

    #[test]
    fn requests_preserve_profile_text_and_echo_only_original_method_fields() {
        let request = Request::save_profile("owner:2", "  Ａ\nPerson  ").unwrap();
        assert_eq!(request.method(), "onboarding.saveProfile");
        assert_eq!(
            request.params(),
            &json!({"revision": "owner:2", "name": "  Ａ\nPerson  "})
        );
        let (method, params) = Request::set_provider("owner:3", "local")
            .unwrap()
            .into_parts();
        assert_eq!(method, "onboarding.setStep");
        assert_eq!(
            params,
            json!({"revision": "owner:3", "step": "provider", "selectedProviderId": "local"})
        );
        assert_eq!(Request::get().into_parts(), ("onboarding.get", json!({})));
    }

    #[test]
    fn finish_serializes_deferred_and_completed_without_fabricating_readiness() {
        assert_eq!(
            Request::finish("owner:4", FinishOutcome::Deferred, None)
                .unwrap()
                .params(),
            &json!({"revision": "owner:4", "outcome": "deferred"})
        );
        assert_eq!(
            Request::finish("owner:5", FinishOutcome::Completed, Some("local"))
                .unwrap()
                .params(),
            &json!({"revision": "owner:5", "outcome": "completed", "selectedProviderId": "local"})
        );
        assert!(Request::finish("owner:5", FinishOutcome::Completed, Some("")).is_err());
        assert!(Request::save_profile("", "Person").is_err());
        assert!(Request::set_provider("owner:1", &"🚀".repeat(65)).is_err());
        assert!(Request::save_profile("owner:1", &"x".repeat(MAX_FRAME_BYTES)).is_err());
        // Whitespace normalization may make a long raw name valid at the host.
        assert!(Request::save_profile("owner:1", &format!("{}Person", " ".repeat(100))).is_ok());
    }
}
