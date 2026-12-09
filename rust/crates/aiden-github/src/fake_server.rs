//! In-memory fake GitHub GraphQL server for deterministic tests and replay.
//!
//! Port of `main/services/github/github-fake-server.ts`.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::api::{GitHubTransport, HttpRequest, HttpResponse, TransportError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCheck {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePullRequest {
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub is_draft: bool,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub head_ref_oid: String,
    pub head_owner: String,
    pub checks: Vec<FakeCheck>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub type ScriptFn = Arc<dyn Fn(&HttpRequest, Option<&Value>) -> Option<HttpResponse> + Send + Sync>;

struct FakeState {
    repositories: HashSet<String>,
    pull_requests: Vec<FakePullRequest>,
    remaining: i64,
    served: Vec<HttpRequest>,
    script: Option<ScriptFn>,
}

pub struct FakeGitHub {
    host: String,
    limit: i64,
    clock: Arc<dyn Clock>,
    state: Mutex<FakeState>,
}

impl FakeGitHub {
    pub fn new(
        host: impl Into<String>,
        repositories: Vec<String>,
        pull_requests: Vec<FakePullRequest>,
        clock: Option<Arc<dyn Clock>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            host: host.into(),
            limit: 5_000,
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
            state: Mutex::new(FakeState {
                repositories: repositories.into_iter().map(|r| r.to_lowercase()).collect(),
                pull_requests,
                remaining: 5_000,
                served: Vec::new(),
                script: None,
            }),
        })
    }

    pub fn set_script(&self, script: Option<ScriptFn>) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).script = script;
    }

    pub fn set_pull_requests(&self, prs: Vec<FakePullRequest>) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pull_requests = prs;
    }

    pub fn push_pull_request(&self, pr: FakePullRequest) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pull_requests.push(pr);
    }

    pub fn update_pull_request(&self, repo: &str, number: u64, f: impl FnOnce(&mut FakePullRequest)) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pr) = st.pull_requests.iter_mut().find(|p| p.repository == repo && p.number == number) {
            f(pr);
        }
    }

    pub fn pull_request_checks_len(&self, repo: &str, number: u64) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pull_requests
            .iter()
            .find(|p| p.repository == repo && p.number == number)
            .map_or(0, |p| p.checks.len())
    }

    pub fn served_count(&self) -> usize {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).served.len()
    }

    pub fn answer(&self, request: &HttpRequest) -> HttpResponse {
        let parsed = request.body.as_deref().and_then(|b| serde_json::from_str::<Value>(b).ok());
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.served.push(request.clone());
        if let Some(script) = &st.script
            && let Some(resp) = script(request, parsed.as_ref())
        {
            return resp;
        }
        let Some(query) = parsed.as_ref().and_then(|v| v.get("query")).and_then(Value::as_str) else {
            return json_http(json!({ "message": "Not Found" }), 404);
        };
        if !request.url.ends_with("/graphql") {
            return json_http(json!({ "message": "Not Found" }), 404);
        }
        let variables =
            parsed.as_ref().and_then(|v| v.get("variables")).and_then(Value::as_object).cloned().unwrap_or_default();

        let mut data = Map::new();
        let mut errors: Vec<Value> = Vec::new();
        let mut index = 0usize;
        while variables.contains_key(&format!("o{index}")) {
            let alias = format!("e{index}");
            let owner = variables.get(&format!("o{index}")).and_then(Value::as_str).unwrap_or("");
            let name = variables.get(&format!("n{index}")).and_then(Value::as_str).unwrap_or("");
            let name_with_owner = format!("{owner}/{name}").to_lowercase();
            if !st.repositories.contains(&name_with_owner) {
                data.insert(alias.clone(), Value::Null);
                errors.push(json!({
                    "type": "NOT_FOUND",
                    "message": format!("Could not resolve to a Repository with the name '{name_with_owner}'."),
                    "path": [alias]
                }));
                index += 1;
                continue;
            }
            let mut repo_obj = Map::new();
            repo_obj.insert("nameWithOwner".into(), json!(name_with_owner));
            let in_repo: Vec<&FakePullRequest> =
                st.pull_requests.iter().filter(|e| e.repository == name_with_owner).collect();

            if let Some(num) = variables.get(&format!("p{index}")).and_then(Value::as_u64) {
                if let Some(found) = in_repo.iter().find(|e| e.number == num) {
                    repo_obj.insert("pullRequest".into(), self.node(found));
                } else {
                    repo_obj.insert("pullRequest".into(), Value::Null);
                    errors.push(json!({
                        "type": "NOT_FOUND",
                        "message": "Could not resolve to a PullRequest.",
                        "path": [alias, "pullRequest"]
                    }));
                }
            } else if let Some(head_branch) = variables.get(&format!("h{index}")).and_then(Value::as_str) {
                let mut matching: Vec<&FakePullRequest> =
                    in_repo.into_iter().filter(|e| e.head_ref_name == head_branch).collect();
                matching.sort_by_key(|a| std::cmp::Reverse(a.created_at));
                let nodes: Vec<Value> = matching.into_iter().take(30).map(|e| self.node(e)).collect();
                repo_obj.insert("pullRequests".into(), json!({ "nodes": nodes }));
            } else if let Some(states) = variables.get(&format!("s{index}")).and_then(Value::as_array) {
                let state_strs: Vec<&str> = states.iter().filter_map(Value::as_str).collect();
                let first = variables.get(&format!("f{index}")).and_then(Value::as_u64).unwrap_or(30) as usize;
                let mut matching: Vec<&FakePullRequest> =
                    in_repo.into_iter().filter(|e| state_strs.contains(&e.state.as_str())).collect();
                matching.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
                let nodes: Vec<Value> = matching.into_iter().take(first).map(|e| self.node(e)).collect();
                repo_obj.insert("pullRequests".into(), json!({ "nodes": nodes }));
            }
            data.insert(alias, Value::Object(repo_obj));
            index += 1;
        }

        if query.contains("rateLimit {") || query.contains("rateLimit{") {
            st.remaining = (st.remaining - 1).max(0);
            let reset_iso =
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.clock.now_ms() + 3_600_000) * 1_000_000)
                    .unwrap_or(OffsetDateTime::UNIX_EPOCH)
                    .format(&Rfc3339)
                    .unwrap_or_default();
            data.insert(
                "rateLimit".into(),
                json!({ "cost": 1, "limit": self.limit, "remaining": st.remaining, "resetAt": reset_iso }),
            );
        }
        let body = if errors.is_empty() { json!({ "data": data }) } else { json!({ "data": data, "errors": errors }) };
        json_http(body, 200)
    }

    fn node(&self, entry: &FakePullRequest) -> Value {
        let visible: Vec<Value> = entry
            .checks
            .iter()
            .take(100)
            .map(|c| {
                json!({
                    "__typename": "CheckRun",
                    "name": c.name,
                    "status": c.status,
                    "conclusion": c.conclusion,
                    "detailsUrl": null,
                    "startedAt": null,
                    "completedAt": null,
                    "checkSuite": null
                })
            })
            .collect();
        let rollup_state = fake_rollup_state(&entry.checks);
        let updated_iso = OffsetDateTime::from_unix_timestamp_nanos(i128::from(entry.updated_at) * 1_000_000)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH)
            .format(&Rfc3339)
            .unwrap_or_default();
        json!({
            "number": entry.number,
            "title": entry.title,
            "url": format!("https://{}/{}/pull/{}", self.host, entry.repository, entry.number),
            "state": entry.state,
            "isDraft": entry.is_draft,
            "headRefName": entry.head_ref_name,
            "baseRefName": entry.base_ref_name,
            "headRefOid": entry.head_ref_oid,
            "author": { "login": "octocat" },
            "reviewDecision": null,
            "mergeable": "MERGEABLE",
            "updatedAt": updated_iso,
            "headRepositoryOwner": { "login": entry.head_owner },
            "commits": {
                "nodes": [{
                    "commit": {
                        "statusCheckRollup": {
                            "state": rollup_state,
                            "contexts": {
                                "pageInfo": { "hasNextPage": entry.checks.len() > 100 },
                                "nodes": visible
                            }
                        }
                    }
                }]
            }
        })
    }
}

impl GitHubTransport for FakeGitHub {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        Ok(self.answer(&request))
    }
}

fn json_http(body: Value, status: u16) -> HttpResponse {
    let mut headers = BTreeMap::new();
    headers.insert("content-type".into(), "application/json".into());
    HttpResponse { status, headers, body: body.to_string() }
}

fn fake_rollup_state(checks: &[FakeCheck]) -> Value {
    if checks.is_empty() {
        return Value::Null;
    }
    if checks.iter().any(|c| c.status != "COMPLETED") {
        return json!("PENDING");
    }
    if checks.iter().any(|c| matches!(c.conclusion.as_deref(), Some("FAILURE" | "CANCELLED"))) {
        return json!("FAILURE");
    }
    if checks.iter().any(|c| c.conclusion.as_deref() == Some("SUCCESS")) {
        return json!("SUCCESS");
    }
    json!("PENDING")
}
