//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! Contract revision 77 (v0.75.0).

use aiden_remote_proto::{CONTRACT_REVISION, WORKSPACE_FILE_BY_PATH_CONTRACT_REVISION};

/// rust-only: v0.75.0 "revision 77 adds GET /workspaces/{workspaceId}/files/by-path without adding a server
/// feature token"
#[test]
fn revision_77_adds_the_file_by_its_path_without_adding_a_server_feature_token() {
    assert_eq!(WORKSPACE_FILE_BY_PATH_CONTRACT_REVISION, 77);
    assert_eq!(CONTRACT_REVISION, 77);
    let spec: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    let route = &spec["paths"]["/workspaces/{workspaceId}/files/by-path"]["get"];
    assert_eq!(route["x-aiden-capability"].as_str(), Some("files:read"));
    assert_eq!(route["x-aiden-feature"].as_str(), None);
    assert_eq!(route["operationId"].as_str(), Some("readWorkspaceFileByPath"));
    let parameters = route["parameters"].as_array().unwrap();
    let path = parameters.iter().find(|parameter| parameter["name"].as_str() == Some("path")).unwrap();
    assert_eq!((path["in"].as_str(), path["required"].as_bool()), (Some("query"), Some(true)));
}
