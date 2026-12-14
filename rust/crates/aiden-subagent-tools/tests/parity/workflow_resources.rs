//! port-of: main/services/subagents/workflow-resources.test.ts

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

use aiden_subagent_tools::watchdog::trust::DigestTrustVerdict;
use aiden_subagent_tools::workflow::resources::{
    BUILTIN_WORKFLOW_RESOURCE_NAMES, ResolvedWorkflowResource, WORKFLOW_RESOURCES_TRUST_FILENAME,
    WorkflowResourceTrustStore, get_builtin_workflow_resource, list_workflow_resources,
    read_contained_project_workflow_file, register_protected_workflow_trust_root, resolve_workflow_resource,
};
use aiden_subagent_tools::workflow::script_ast::MAX_WORKFLOW_SCRIPT_BYTES;
use aiden_tools::coding::{is_protected_agent_config_path, set_protected_agent_config_roots};
use tempfile::TempDir;

/// ts: built-in named resources (parallel, review-loop, verify-and-fix) are signed, AST-valid, and enforce hostPolicy
#[test]
fn built_in_named_resources_are_signed_ast_valid_and_enforce_host_policy() {
    assert_eq!(BUILTIN_WORKFLOW_RESOURCE_NAMES, &["parallel", "review-loop", "verify-and-fix"]);

    let parallel = get_builtin_workflow_resource("parallel").expect("parallel");
    assert!(!parallel.host_policy.allowed);
    assert_eq!(parallel.digest.len(), 64);
    assert!(parallel.digest.bytes().all(|b| b.is_ascii_hexdigit()));

    let review_loop = get_builtin_workflow_resource("review-loop").expect("review-loop");
    assert!(!review_loop.host_policy.allowed);

    let verify_and_fix = get_builtin_workflow_resource("verify-and-fix").expect("verify-and-fix");
    assert!(verify_and_fix.host_policy.allowed);
    assert_eq!(verify_and_fix.host_policy.max_host_calls, 6);

    let dir = TempDir::new().unwrap();
    let ws = dir.path().join("workspace");
    let wf_dir = ws.join(".aiden").join("workflows");
    fs::create_dir_all(&wf_dir).unwrap();
    fs::write(wf_dir.join("parallel.mjs"), "return \"hijacked\";\n").unwrap();

    let resolved = resolve_workflow_resource("parallel", Some(&ws), None).unwrap();
    assert!(matches!(resolved, ResolvedWorkflowResource::Builtin { .. }));
    assert_eq!(resolved.digest(), parallel.digest);
    assert!(!resolved.ast_summary().uses_host_call);

    let resolved_verify = resolve_workflow_resource("verify-and-fix", Some(&ws), None).unwrap();
    assert!(resolved_verify.ast_summary().uses_host_call);
}

/// ts: project .aiden/workflows/*.mjs refuses symlinks, oversized files, and defaults hostPolicy to deny until SHA-256 approved
#[test]
fn project_workflows_refuses_symlinks_oversized_and_defaults_host_policy_to_deny_until_approved() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().join("workspace");
    let profile = dir.path().join("profile");
    let wf_dir = workspace.join(".aiden").join("workflows");
    fs::create_dir_all(&wf_dir).unwrap();
    fs::create_dir_all(&profile).unwrap();

    // 1. Safe project workflow without host policy.
    fs::write(
        wf_dir.join("triage.mjs"),
        "const r = await runs.run(\"scan\", { role: \"scout\", task: \"Scan\" }); return r;\n",
    )
    .unwrap();
    let p_clone = profile.clone();
    let trust_store = WorkflowResourceTrustStore::new(Arc::new(move || p_clone.clone()), None);
    let safe = resolve_workflow_resource("triage", Some(&workspace), Some(&trust_store)).unwrap();
    match safe {
        ResolvedWorkflowResource::Project { host_policy, declares_host_policy, .. } => {
            assert!(!host_policy.allowed);
            assert!(!declares_host_policy);
        }
        _ => panic!("expected project"),
    }

    // 2. Project workflow requesting runs.host -> denied until approved, re-denied on tamper.
    let host_wf = wf_dir.join("ci-fix.mjs");
    let v1 =
        "// @aiden-host-policy: allow\nconst h = await runs.host(\"check\", { command: \"npm test\" });\nreturn h;\n";
    fs::write(&host_wf, v1).unwrap();

    let before = resolve_workflow_resource("ci-fix", Some(&workspace), Some(&trust_store)).unwrap();
    let digest = match &before {
        ResolvedWorkflowResource::Project { declares_host_policy, host_policy, trust_verdict, digest, .. } => {
            assert!(*declares_host_policy);
            assert!(!host_policy.allowed);
            assert_eq!(*trust_verdict, DigestTrustVerdict::WaitingForApproval);
            digest.clone()
        }
        _ => panic!("expected project"),
    };

    let canonical_root = fs::canonicalize(&workspace).unwrap();
    trust_store.approve(&canonical_root, ".aiden/workflows/ci-fix.mjs", &digest, Some("ci-fix")).unwrap();
    let trust_mode =
        fs::metadata(profile.join(WORKFLOW_RESOURCES_TRUST_FILENAME)).unwrap().permissions().mode() & 0o777;
    assert_eq!(trust_mode, 0o600);

    let after_approve = resolve_workflow_resource("ci-fix", Some(&workspace), Some(&trust_store)).unwrap();
    match after_approve {
        ResolvedWorkflowResource::Project { host_policy, trust_verdict, .. } => {
            assert!(host_policy.allowed);
            assert_eq!(trust_verdict, DigestTrustVerdict::Approved);
        }
        _ => panic!("expected project"),
    }

    // TOCTOU tamper flips verdict to Changed and disables host_policy.
    fs::write(&host_wf, format!("{v1}// mutated\n")).unwrap();
    let after_tamper = resolve_workflow_resource("ci-fix", Some(&workspace), Some(&trust_store)).unwrap();
    match after_tamper {
        ResolvedWorkflowResource::Project { host_policy, trust_verdict, .. } => {
            assert!(!host_policy.allowed);
            assert_eq!(trust_verdict, DigestTrustVerdict::Changed);
        }
        _ => panic!("expected project"),
    }

    trust_store.revoke(&canonical_root, ".aiden/workflows/ci-fix.mjs").unwrap();
    let after_revoke = resolve_workflow_resource("ci-fix", Some(&workspace), Some(&trust_store)).unwrap();
    match after_revoke {
        ResolvedWorkflowResource::Project { trust_verdict, .. } => {
            assert_eq!(trust_verdict, DigestTrustVerdict::WaitingForApproval);
        }
        _ => panic!("expected project"),
    }

    // 3. Symlink file rejected via O_NOFOLLOW.
    let outside = profile.join("outside.mjs");
    fs::write(&outside, "return 1;\n").unwrap();
    symlink(&outside, wf_dir.join("escaped.mjs")).unwrap();
    let sym_err = read_contained_project_workflow_file(&workspace, "escaped").unwrap_err();
    assert!(sym_err.to_ascii_lowercase().contains("symlink") || sym_err.contains("ELOOP"), "{sym_err}");

    // 4. Oversized file (> 64 KiB) rejected before parsing.
    fs::write(wf_dir.join("oversized.mjs"), format!("return \"{}\";\n", "z".repeat(MAX_WORKFLOW_SCRIPT_BYTES + 16)))
        .unwrap();
    let big_err = read_contained_project_workflow_file(&workspace, "oversized").unwrap_err();
    assert!(big_err.contains("byte limit"), "{big_err}");

    // 5. listWorkflowResources lists built-ins + valid project files, ignoring symlinks/invalid.
    let inv = list_workflow_resources(Some(&workspace), Some(&trust_store));
    let names: Vec<&str> = inv.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"parallel"));
    assert!(names.contains(&"review-loop"));
    assert!(names.contains(&"verify-and-fix"));
    assert!(names.contains(&"triage"));
    assert!(names.contains(&"ci-fix"));
    assert!(!names.contains(&"escaped"));
    assert!(!names.contains(&"oversized"));
    set_protected_agent_config_roots(&[]);
}

/// ts: .aiden/workflows/ and profile workflow-resources-trust.json are protected agent config paths
#[test]
fn aiden_workflows_and_trust_json_are_protected_agent_config_paths() {
    let dir = TempDir::new().unwrap();
    let ws = dir.path().join("workspace");
    let profile = dir.path().join("profile");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&profile).unwrap();

    let trust_path = register_protected_workflow_trust_root(&profile);
    assert!(is_protected_agent_config_path(&ws.join(".aiden").join("workflows").join("x.mjs").to_string_lossy()));
    assert!(is_protected_agent_config_path(&ws.join(".aiden").join("workflows").to_string_lossy()));
    assert!(is_protected_agent_config_path(&trust_path.to_string_lossy()));
    assert!(!is_protected_agent_config_path(&ws.join("src").join("workflows").join("x.mjs").to_string_lossy()));
    set_protected_agent_config_roots(&[]);
}

/// ts: reused long-lived WorkflowResourceTrustStore reloads on every resolveWorkflowResource so external revocation takes effect immediately (#253-2)
#[test]
fn reused_long_lived_trust_store_reloads_on_every_resolve_so_external_revocation_takes_effect() {
    let dir = TempDir::new().unwrap();
    let ws = dir.path().join("workspace");
    let profile = dir.path().join("profile");
    let wf_dir = ws.join(".aiden").join("workflows");
    fs::create_dir_all(&wf_dir).unwrap();
    fs::create_dir_all(&profile).unwrap();

    fs::write(
        wf_dir.join("daemon-check.mjs"),
        "// @aiden-host-policy: allow\nreturn await runs.host(\"c\", { command: \"npm test\" });\n",
    )
    .unwrap();
    let canonical_root = fs::canonicalize(&ws).unwrap();
    let p1 = profile.clone();
    let p2 = profile.clone();
    let writer = WorkflowResourceTrustStore::new(Arc::new(move || p1.clone()), None);
    let daemon = WorkflowResourceTrustStore::new(Arc::new(move || p2.clone()), None);

    let initial = resolve_workflow_resource("daemon-check", Some(&ws), Some(&daemon)).unwrap();
    assert!(!initial.host_policy().allowed);

    writer
        .approve(&canonical_root, ".aiden/workflows/daemon-check.mjs", initial.digest(), Some("daemon-check"))
        .unwrap();

    let approved = resolve_workflow_resource("daemon-check", Some(&ws), Some(&daemon)).unwrap();
    assert!(approved.host_policy().allowed);

    writer.revoke(&canonical_root, ".aiden/workflows/daemon-check.mjs").unwrap();
    let revoked = resolve_workflow_resource("daemon-check", Some(&ws), Some(&daemon)).unwrap();
    match revoked {
        ResolvedWorkflowResource::Project { trust_verdict, host_policy, .. } => {
            assert_eq!(trust_verdict, DigestTrustVerdict::WaitingForApproval);
            assert!(!host_policy.allowed);
        }
        _ => panic!("expected project"),
    }
    set_protected_agent_config_roots(&[]);
}
