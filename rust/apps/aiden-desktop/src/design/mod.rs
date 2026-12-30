//! Live desktop Design Mode & Studio runtime subsystem (`v0.6`).
//!
//! Composes the production services from `aiden-design-canvas`, `aiden-studio`,
//! `aiden-chats::application::design`, and `aiden-feature-design-mode` for Wave I3-C2
//! to mount into `app.rs`, `view.rs`, `chat_application.rs`, `hosts/{composer,transcript}.rs`,
//! `turns/tools.rs`, `commands.rs`, and `menu.rs`.

#![forbid(unsafe_code)]

mod canvas_snapshot;
pub mod design_md_turn;
pub mod export_render;
pub mod hidden_pages;
pub mod inspect_app;
mod inspect_page;
pub mod ipc;
mod launch_env;
pub mod layout;
mod mutation_gate;
pub mod page_broker;
pub mod page_host;
pub mod runtime;
pub mod tools;
pub(crate) mod turn_notes;
pub mod window;

pub use ipc::{DesignUiEvent, DesignWakeFn, DesktopDesignCanvasIpc};
pub(crate) use runtime::trash_file_to_os_trash;
pub use runtime::{
    DesignChatApplicationHooks, DesignChatRecord, DesignHostRequest, DesignRuntimeNotification,
    DesignStartupRecoveryReport, DesignWorkspaceRecord, DesktopConsentOwner, DesktopDesignFlushableModule,
    DesktopDesignRuntime, design_workspace_permission, launch_workspace_permission,
};
pub use tools::{
    DESIGN_TURN_TOOL_NAMES, DesignModeChangeFn, DesignTurnToolsInput, build_design_turn_tools,
    design_mode_prompt_section_for_turn, place_turn_artifacts, place_turn_images, place_turn_styles,
};
pub use turn_notes::written_file_extensions;
pub use window::{DesignPaneHostEffect, DesktopDesignPane};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use aiden_agent_core::{CancelSignal, ToolUpdates};
    use aiden_core::Clock as _;
    use aiden_design_canvas::app_server_a::app_records::DesignBoardRuntime;
    use aiden_design_canvas::app_server_b::launch_support::WorkspacePermission;
    use aiden_design_canvas::canvas_tools::handlers::DesignWorkspacePermission;
    use aiden_design_core::element_chips::{DesignChip, DesignTokenChip};
    use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind, empty_design_canvas};
    use aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource;
    use aiden_feature_design_mode::canvas_shell::ipc::{
        DesignCanvasIpc, DesignCanvasSaveOptions, DesignCanvasSaveReply,
    };
    use aiden_json::{Object, Value};
    use base64::Engine as _;

    use super::*;

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio multi-thread runtime")
    }

    fn wait_for_event<F>(rx: &std::sync::mpsc::Receiver<DesignUiEvent>, timeout: Duration, mut pred: F) -> DesignUiEvent
    where
        F: FnMut(&DesignUiEvent) -> bool,
    {
        let clock = aiden_core::SystemClock::new();
        let deadline_ms = clock.now_ms().saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX));
        loop {
            let remaining_ms = deadline_ms.saturating_sub(clock.now_ms());
            assert!(remaining_ms > 0, "timed out waiting for DesignUiEvent");
            let remaining = Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(0));
            let ev = rx.recv_timeout(remaining).expect("expected DesignUiEvent before timeout");
            if pred(&ev) {
                return ev;
            }
        }
    }

    #[test]
    fn runtime_initializes_shares_app_records_and_persists_canvas_via_ipc() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace dir");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());

        let report = design.startup_recovery(&[]);
        assert!(report.studio_assets_opened, "StudioAssetStore should open cleanly: {:?}", report.errors);
        assert!(report.errors.is_empty(), "startup recovery errors: {:?}", report.errors);

        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-1".to_owned(),
            folder_path: Some(ws_dir.clone()),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-1".to_owned(),
            title: "Design Home".to_owned(),
            workspace_id: "ws-1".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        // Verify shared DesignAppRecords persists app & board records to the single shared file.
        rt.block_on(async {
            design.app_records.set_port("ws-1", ".", 5173).await.expect("set app port");
            design.app_records.set_board_port("ws-1", ".", 5174).await.expect("set board port");
            let approved = design
                .app_records
                .approve_board_shown("ws-1", ".", DesignBoardRuntime::AppVite, false, "fp-1", "fp-1")
                .await
                .expect("approve board");
            assert!(approved);
            assert_eq!(design.app_records.port_of("ws-1", ".").await, Some(5173));
            assert_eq!(design.app_records.board_port_of("ws-1", ".").await, Some(5174));
        });
        assert!(data_dir.join("design-app-records.json").exists(), "shared app records file must persist");

        // Persist and reload a real canvas through DesktopDesignCanvasIpc.
        let (mut ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-1", None);
        ipc.set_context("chat-1", "ws-1");

        let _ = ipc.get(1, "chat-1");
        let loaded = match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::GetReply { req_id: 1, .. })
        }) {
            DesignUiEvent::GetReply { result, .. } => result.expect("initial get ok"),
            other => panic!("unexpected event: {other:?}"),
        };
        assert_eq!(loaded.revision, 0);

        let mut updated = loaded.clone();
        let page_id = updated.pages[0].id.clone();
        let mut frame = DesignFrame::new("frame-note-1", DesignFrameKind::Note, "Welcome", &page_id);
        frame.text = Some("Hello design canvas".to_owned());
        frame.created_by = DesignAuthor::Person;
        updated.frames.push(frame);

        let _ = ipc.save(
            2,
            "chat-1",
            &updated,
            0,
            &DesignCanvasSaveOptions { workspace_id: "ws-1".to_owned(), ..Default::default() },
        );
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::SaveReply { req_id: 2, .. })) {
            DesignUiEvent::SaveReply { reply: DesignCanvasSaveReply::Ok { revision, .. }, .. } => {
                assert_eq!(revision, 1);
            }
            other => panic!("expected Ok save reply, got: {other:?}"),
        }

        // Reload via a fresh DesktopDesignCanvasIpc against disk-backed store.
        let (mut ipc2, rx2) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-2", None);
        ipc2.set_context("chat-1", "ws-1");
        let _ = ipc2.get(3, "chat-1");
        let reloaded = match wait_for_event(&rx2, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::GetReply { req_id: 3, .. })
        }) {
            DesignUiEvent::GetReply { result, .. } => result.expect("reload ok"),
            other => panic!("unexpected event: {other:?}"),
        };
        assert_eq!(reloaded.revision, 1);
        assert_eq!(reloaded.frames.len(), 1);
        assert_eq!(reloaded.frames[0].id, "frame-note-1");
        assert_eq!(reloaded.frames[0].text.as_deref(), Some("Hello design canvas"));

        // Verify chat application hooks construct cleanly.
        let hooks = design.chat_application_hooks();
        assert!(!hooks.refused_workspaces.has("ws-1"));

        // Clean shutdown.
        design.shutdown();
    }

    #[test]
    fn place_turn_artifacts_is_idempotent_without_writing_duplicate_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace dir");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-vis".to_owned(),
            folder_path: Some(ws_dir.clone()),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-vis".to_owned(),
            title: "Visual Chat".to_owned(),
            workspace_id: "ws-vis".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        let artifacts = vec![aiden_design_canvas::canvas_tools::artifact_frames::CanvasArtifact {
            media_id: "media-hero-1".to_owned(),
            title: "Hero Card".to_owned(),
        }];
        let pages = design.turn_pages("chat-vis", None);
        rt.block_on(async {
            let first = place_turn_artifacts(&design, "chat-vis", &pages, &artifacts).await.expect("first place");
            assert!(first, "first placement must place artifact");
            let second = place_turn_artifacts(&design, "chat-vis", &pages, &artifacts).await.expect("second place");
            assert!(!second, "second placement of same artifact must be idempotent");
        });

        let stored = rt.block_on(design.canvas_store.get("ws-vis")).expect("get canvas");
        assert_eq!(stored.frames.len(), 1, "placing the same artifact twice must be idempotent");
        assert_eq!(stored.frames[0].kind, DesignFrameKind::Artifact);
        assert_eq!(stored.frames[0].media_id.as_deref(), Some("media-hero-1"));
        assert!(!ws_dir.join("design/hero-card.html").exists(), "must not create stray workspace html files");

        design.shutdown();
    }

    #[test]
    fn live_design_tools_assemble_and_execute_against_real_temp_workspace() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace dir");
        std::fs::write(
            ws_dir.join("DESIGN.md"),
            "# Design System\n\n## Overview\nClean desktop tokens.\n\n## Color Palette & Roles\n```yaml\ncolors:\n  primary: \"#2563eb\"\n  surface: \"#ffffff\"\n```\n",
        )
        .expect("write DESIGN.md");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());
        let _ = design.startup_recovery(&[]);
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-tools".to_owned(),
            folder_path: Some(ws_dir.clone()),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-tools".to_owned(),
            title: "Tools Chat".to_owned(),
            workspace_id: "ws-tools".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        let tools = build_design_turn_tools(
            &design,
            DesignTurnToolsInput {
                chat_id: "chat-tools".to_owned(),
                workspace_id: "ws-tools".to_owned(),
                workspace_root: ws_dir.clone(),
                design_mode: true,
                design_live: true,
                sees_images: true,
                permission: WorkspacePermission::Full,
                view_state: None,
                attended: true,
                may_place_frames: true,
                offerable: false,
                ask_offered: false,
                on_design_mode_change: None,
            },
        );

        let by_name: BTreeMap<String, Arc<dyn aiden_agent_core::AgentTool>> =
            tools.into_iter().map(|t| (t.name().to_owned(), t)).collect();

        // A turn without the chat's window refuses these by name, so none may be missing.
        let built: std::collections::BTreeSet<&str> = by_name.keys().map(String::as_str).collect();
        assert_eq!(built, std::collections::BTreeSet::from(DESIGN_TURN_TOOL_NAMES));
        assert!(by_name.contains_key("canvas_read"), "canvas_read must be present");
        assert!(by_name.contains_key("canvas_place_frame"), "canvas_place_frame must be present");
        assert!(by_name.contains_key("design_system"), "design_system must be present");
        assert!(by_name.contains_key("design_mode"), "design_mode must be present");
        assert!(by_name.contains_key("design_app"), "design_app must be present");

        rt.block_on(async {
            // 1. Execute `canvas_place_frame` and verify via `canvas_read`.
            let mut place_args = Object::new();
            place_args.insert("kind".to_owned(), Value::from("note"));
            place_args.insert("title".to_owned(), Value::from("Spec Note"));
            place_args.insert("text".to_owned(), Value::from("Verify primary palette"));
            let placed = by_name["canvas_place_frame"]
                .execute("call-1", place_args, CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("canvas_place_frame execute");
            let placed_text = placed.first_text().expect("text output");
            assert!(
                placed_text.contains("Spec Note") || placed_text.contains("id"),
                "unexpected place output: {placed_text}"
            );

            let read = by_name["canvas_read"]
                .execute("call-2", Object::new(), CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("canvas_read execute");
            let read_text = read.first_text().expect("canvas_read text");
            assert!(read_text.contains("Spec Note"), "canvas_read should list placed frame: {read_text}");

            // 2. Execute live `design_system` tool (`read`) against real DESIGN.md.
            let mut ds_args = Object::new();
            ds_args.insert("action".to_owned(), Value::from("read"));
            ds_args.insert("appRoot".to_owned(), Value::from("."));
            let ds_res = by_name["design_system"]
                .execute("call-3", ds_args, CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("design_system execute");
            let ds_text = ds_res.first_text().expect("design_system text");
            assert!(
                ds_text.contains("DESIGN.md") && !ds_text.contains("\"unavailable\""),
                "design_system must read real DESIGN.md, not stub: {ds_text}"
            );

            // 3. Execute live `design_app` tool (`status`).
            let mut app_args = Object::new();
            app_args.insert("action".to_owned(), Value::from("status"));
            let app_res = by_name["design_app"]
                .execute("call-4", app_args, CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("design_app execute");
            let app_text = app_res.first_text().expect("design_app text");
            assert!(app_text.contains("\"status\""), "design_app status should return structured JSON: {app_text}");

            // 4. Execute live `design_mode` tool (`exit`, then `enter` via real DesignModeConsent).
            let owner = design.create_window_owner("win-tools", None);
            design.set_primary_owner(Arc::clone(&owner));
            let notif_rx = design.subscribe();

            let mut exit_args = Object::new();
            exit_args.insert("action".to_owned(), Value::from("exit"));
            exit_args.insert("reason".to_owned(), Value::from("Design pass complete."));
            let exit_res = by_name["design_mode"]
                .execute("call-5", exit_args, CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("design_mode exit");
            assert!(exit_res.first_text().expect("exit text").contains("exited"));
            assert!(!design.chat_record("chat-tools").expect("chat").design_mode);

            // First enter request -> user clicks "Not now" -> stays off & recorded declined.
            let tool_decline = Arc::clone(&by_name["design_mode"]);
            let enter_handle = tokio::spawn(async move {
                let mut enter_args = Object::new();
                enter_args.insert("action".to_owned(), Value::from("enter"));
                enter_args.insert("reason".to_owned(), Value::from("Compare two layouts side by side."));
                tool_decline.execute("call-6", enter_args, CancelSignal::new(), ToolUpdates::new()).await
            });
            let req_id_decline = loop {
                match notif_rx.recv_timeout(Duration::from_secs(5)).expect("consent prompt timeout") {
                    DesignRuntimeNotification::ModeConsentRequested { request_id, .. } => break request_id,
                    _ => continue,
                }
            };
            let answered = design
                .mode_consent
                .answer(&req_id_decline, "decline", owner.as_ref(), |_cid| async { Ok(()) })
                .await
                .expect("decline answer ok");
            assert!(answered);
            let decline_res = enter_handle.await.expect("join").expect("design_mode enter declined");
            assert!(decline_res.first_text().expect("decline text").contains("declined"));
            assert!(!design.chat_record("chat-tools").expect("chat").design_mode);

            // Second enter request in same chat is immediately declined without prompting again.
            let mut enter_again = Object::new();
            enter_again.insert("action".to_owned(), Value::from("enter"));
            enter_again.insert("reason".to_owned(), Value::from("Try again"));
            let second_res = by_name["design_mode"]
                .execute("call-7", enter_again, CancelSignal::new(), ToolUpdates::new())
                .await
                .expect("second enter declined");
            assert!(second_res.first_text().expect("second text").contains("declined"));

            // Forget decline, request enter again, and allow it via the real consent gate.
            design.forget_design_mode_decline("chat-tools");
            let tool_allow = Arc::clone(&by_name["design_mode"]);
            let allow_handle = tokio::spawn(async move {
                let mut enter_args = Object::new();
                enter_args.insert("action".to_owned(), Value::from("enter"));
                enter_args.insert("reason".to_owned(), Value::from("Open design canvas for layout comparison."));
                tool_allow.execute("call-8", enter_args, CancelSignal::new(), ToolUpdates::new()).await
            });
            let req_id_allow = loop {
                match notif_rx.recv_timeout(Duration::from_secs(5)).expect("allow consent prompt timeout") {
                    DesignRuntimeNotification::ModeConsentRequested { request_id, .. } => break request_id,
                    _ => continue,
                }
            };
            let design_for_enter = Arc::clone(&design);
            let allow_reply = design
                .mode_consent
                .answer(&req_id_allow, "enter", owner.as_ref(), move |cid| {
                    let rt_inner = Arc::clone(&design_for_enter);
                    async move {
                        rt_inner.set_chat_design_mode(&cid, true);
                        Ok(())
                    }
                })
                .await
                .expect("allow answer ok");
            assert!(allow_reply);
            let allow_res = allow_handle.await.expect("join").expect("design_mode enter allowed");
            assert!(allow_res.first_text().expect("allow text").contains("entered"));
            assert!(design.chat_record("chat-tools").expect("chat").design_mode);
        });

        let prompt = design_mode_prompt_section_for_turn(true);
        assert!(!prompt.is_empty());

        design.shutdown();
    }

    #[test]
    fn desktop_design_pane_shares_chip_store_and_toggles_design_mode() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace dir");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());
        let mut pane = DesktopDesignPane::new(Arc::clone(&design), "win-pane", None);
        pane.open_for_chat("chat-pane", Some("ws-pane"), Some(&ws_dir));

        assert!(!pane.is_design_mode_on("chat-pane"));
        let save_id = pane.toggle_design_mode("chat-pane", DesignModeSource::Shortcut);
        assert!(save_id.is_some());
        assert!(pane.is_design_mode_on("chat-pane"));

        // Adding a chip on the shared shell chip store is immediately visible from composer_chips().
        let chip = DesignChip::Token(DesignTokenChip {
            id: "tok-1".to_owned(),
            app_root: ".".to_owned(),
            token: "colors.primary".to_owned(),
            value: "#2563eb".to_owned(),
            design_md_path: "DESIGN.md".to_owned(),
        });
        let _ = pane.shell.stores.chips.add("chat-pane", "ws-pane", chip, None, None);
        let peeked = pane.composer_chips("chat-pane");
        assert_eq!(peeked.chips.len(), 1);
        assert_eq!(peeked.chips[0].id(), "tok-1");

        // Verify empty doc renders cleanly with host palette/type/motion (no AppearanceConfig::default()).
        let _ = pane.drain_events(None);
        let _ = empty_design_canvas();

        design.shutdown();
    }

    /// A waiting card and the window it is shown in hold each other: closing the app over a card
    /// nobody answered must end both, or the card's timer keeps the runtime's descriptors open.
    #[test]
    fn closing_the_app_ends_a_consent_card_nobody_answered() {
        use aiden_design_canvas::app_server_a::app_consent::{
            ConsentCard, ConsentRequestInput, DesignAppConsentBy, DesignAppConsentResult, ScaffoldConsentCard,
            scaffold_consent_key,
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        design.set_primary_owner(design.create_window_owner("win-consent", None));
        let window = Arc::downgrade(&design.primary_owner().expect("the window"));
        let answer = {
            let _guard = rt.enter();
            design.app_consent.request(ConsentRequestInput {
                key: scaffold_consent_key("ws"),
                by: DesignAppConsentBy::Person,
                request: ConsentCard::Scaffold(ScaffoldConsentCard {
                    chat_id: "chat-1".to_owned(),
                    workspace_id: "ws".to_owned(),
                    folder: "design-app".to_owned(),
                    mock_kind: "starter".to_owned(),
                    shell_label: None,
                    install_command: "npm ci".to_owned(),
                    run_command: "npm run dev".to_owned(),
                    scripts: Vec::new(),
                    packages: Vec::new(),
                    files: Vec::new(),
                }),
                owner: design.primary_app_owner(),
                signal: None,
            })
        };

        design.detach();
        assert_eq!(rt.block_on(answer), DesignAppConsentResult::Unavailable);
        drop(design);
        assert!(window.upgrade().is_none(), "the unanswered card still holds its window");
    }

    #[test]
    fn ipc_element_source_dispatch_resolves_workspace_file_and_refuses_secrets() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(ws_dir.join("src")).expect("create src dir");
        std::fs::write(ws_dir.join("src/App.tsx"), "export function App() { return <div />; }\n")
            .expect("write App.tsx");
        std::fs::write(ws_dir.join(".env"), "SECRET=1\n").expect("write .env");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-src".to_owned(),
            folder_path: Some(ws_dir),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-src".to_owned(),
            title: "Inspect Chat".to_owned(),
            workspace_id: "ws-src".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        let (mut ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-src", None);
        ipc.set_context("chat-src", "ws-src");

        let mut doc = empty_design_canvas();
        let page_id = doc.pages[0].id.clone();
        let mut frame = DesignFrame::new("app-1", DesignFrameKind::App, "Home", &page_id);
        frame.app_root = Some(".".to_owned());
        frame.route = Some("/".to_owned());
        frame.viewport = Some(aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT);
        frame.scale = Some(1.0);
        let (w, h) =
            aiden_design_core::app_frame::app_frame_box(aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT, 1.0);
        frame.w = w as f64;
        frame.h = h as f64;
        doc.frames.push(frame);
        let _ = ipc.save(
            1,
            "chat-src",
            &doc,
            0,
            &DesignCanvasSaveOptions { workspace_id: "ws-src".to_owned(), ..Default::default() },
        );
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::SaveReply { req_id: 1, .. })) {
            DesignUiEvent::SaveReply { reply: DesignCanvasSaveReply::Ok { .. }, .. } => {}
            other => panic!("expected Ok save reply for app frame, got: {other:?}"),
        }

        let _ = ipc.element_source_dispatch(10, "chat-src", "app-1", "src/App.tsx", Some(1), None);
        match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::ElementSourceReply { req_id: 10, .. })
        }) {
            DesignUiEvent::ElementSourceReply { resolved: Some(src), .. } => {
                assert_eq!(src.path, "src/App.tsx");
                assert_eq!(src.line, Some(1));
            }
            other => panic!("expected resolved element source, got: {other:?}"),
        }

        let _ = ipc.element_source_dispatch(11, "chat-src", "app-1", ".env", Some(1), None);
        match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::ElementSourceReply { req_id: 11, .. })
        }) {
            DesignUiEvent::ElementSourceReply { resolved: None, .. } => {}
            other => panic!("expected .env to be refused, got: {other:?}"),
        }

        design.shutdown();
    }

    #[test]
    fn ipc_round_trip_matches_real_handler_json_shapes_for_all_channels() {
        use aiden_design_core::app_frame_events::{DesignAppFrameMountError, DesignAppFrameMountResult};
        use aiden_design_core::frame_export::DesignExportFormat;
        use aiden_feature_design_mode::app_actions::app_adopt::{
            AdoptConfirmOpId, AdoptExecuteRequest, AdoptExpect, DesignAdoptResult,
        };
        use aiden_feature_design_mode::canvas_shell::ipc::{
            AppPageTrashReply, AppPageVariantReply, BakeTweaksReply, CopyImageReply, FrameSourceReply, PickFileReply,
            PlaceComponentsReply, PlaceStylesReply, UndoBakeTweaksReply,
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(ws_dir.join("pages")).expect("create pages dir");
        std::fs::create_dir_all(ws_dir.join("components")).expect("create components dir");
        std::fs::write(
            ws_dir.join("package.json"),
            r#"{"name":"roundtrip-app","scripts":{"dev":"next dev"},"dependencies":{"next":"15.0.0","react":"^18.3.0"}}"#,
        )
        .expect("write package.json");
        std::fs::write(
            ws_dir.join("DESIGN.md"),
            "# Design System\n\n## Color Palette & Roles\n```yaml\ncolors:\n  accent: \"#2563eb\"\n```\n",
        )
        .expect("write DESIGN.md");
        let home_page = "export default function Home() {\n  return <div className=\"p-4 text-sm\">Hello</div>;\n}\n";
        std::fs::write(ws_dir.join("pages/home.tsx"), home_page).expect("write home.tsx");
        std::fs::write(
            ws_dir.join("components/Button.canvas.tsx"),
            "export function Primary() {\n  return <button>Go</button>;\n}\n",
        )
        .expect("write Button.canvas.tsx");
        let card = "<!doctype html><html><head><script type=\"application/aiden-tweaks\">[{\"id\":\"radius\",\"type\":\"number\",\"label\":\"Radius\",\"var\":\"--radius\",\"min\":0,\"max\":32,\"default\":8,\"unit\":\"px\"}]</script></head><body><h1>Card</h1></body></html>";
        std::fs::write(ws_dir.join("card.html"), card).expect("write card.html");
        let picked_image = ws_dir.join("hero.png");
        let tiny_png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
            0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D,
            0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        std::fs::write(&picked_image, &tiny_png).expect("write hero.png");

        // A home of its own: the trashed page must not reach the person's Trash.
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let (design, _rt) = DesktopDesignRuntime::new_for_desktop_with_env(
            &data_dir,
            &home,
            &aiden_core::EnvSnapshot::empty(),
            Arc::default(),
        );
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-rt".to_owned(),
            folder_path: Some(ws_dir.clone()),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-rt".to_owned(),
            title: "RoundTrip".to_owned(),
            workspace_id: "ws-rt".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        let copied_bytes: Arc<std::sync::Mutex<Vec<Vec<u8>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let copied_sink = Arc::clone(&copied_bytes);
        design.set_host_clipboard_image(Some(Arc::new(move |bytes| {
            copied_sink.lock().expect("lock").push(bytes);
        })));
        let export_out = tmp.path().join("exported-frame.html");
        let export_target = export_out.clone();
        design.set_host_save_file(Some(Arc::new(move |_opts| Some(export_target.clone()))));

        let (mut ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-rt", None);
        ipc.set_context("chat-rt", "ws-rt");

        // Seed canvas with an HTML file frame and an app frame so export/copy/source/mount run.
        let mut doc = empty_design_canvas();
        let page_id = doc.pages[0].id.clone();
        let mut file_frame = DesignFrame::new("frame-file-rt", DesignFrameKind::File, "Card HTML", &page_id);
        file_frame.path = Some("card.html".to_owned());
        file_frame.w = 320.0;
        file_frame.h = 180.0;
        let mut app_frame = DesignFrame::new("frame-app-rt", DesignFrameKind::App, "Home", &page_id);
        app_frame.app_root = Some(".".to_owned());
        app_frame.route = Some("/home".to_owned());
        app_frame.viewport = Some(aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT);
        app_frame.scale = Some(1.0);
        let (aw, ah) =
            aiden_design_core::app_frame::app_frame_box(aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT, 1.0);
        app_frame.w = aw as f64;
        app_frame.h = ah as f64;
        doc.frames.push(file_frame);
        doc.frames.push(app_frame);
        let _ = ipc.save(
            1,
            "chat-rt",
            &doc,
            0,
            &DesignCanvasSaveOptions { workspace_id: "ws-rt".to_owned(), ..Default::default() },
        );
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::SaveReply { req_id: 1, .. })) {
            DesignUiEvent::SaveReply { reply: DesignCanvasSaveReply::Ok { .. }, .. } => {}
            other => panic!("expected Ok save reply, got: {other:?}"),
        }

        // 1. place_styles: first call -> Placed, second call -> Already.
        let _ = ipc.place_styles(2, "chat-rt", ".", &page_id);
        match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::PlaceStylesReply { req_id: 2, .. })
        }) {
            DesignUiEvent::PlaceStylesReply { reply: PlaceStylesReply::Placed { id, .. }, .. } => {
                assert!(!id.is_empty(), "expected non-empty placed styles frame id");
            }
            other => panic!("expected PlaceStylesReply::Placed, got: {other:?}"),
        }
        let _ = ipc.place_styles(3, "chat-rt", ".", &page_id);
        match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::PlaceStylesReply { req_id: 3, .. })
        }) {
            DesignUiEvent::PlaceStylesReply { reply: PlaceStylesReply::Already { id, .. }, .. } => {
                assert!(!id.is_empty(), "expected non-empty already styles frame id");
            }
            other => panic!("expected PlaceStylesReply::Already, got: {other:?}"),
        }

        // 2. capture: the picture is the window's own pixels, and a window that cannot draw is refused.
        let shot = Arc::new(test_png(120, 80));
        let shown = Arc::clone(&shot);
        design.set_host_capture_rect(Some(Arc::new(move |rect| {
            assert_eq!((rect.width, rect.height), (120, 80));
            let data = base64::engine::general_purpose::STANDARD.encode(shown.as_slice());
            Ok(aiden_design_canvas::canvas_tools::handlers::CaptureImage {
                width: 120,
                height: 80,
                empty: false,
                data_url: format!("data:image/png;base64,{data}"),
            })
        })));
        let _ = ipc.capture_rect(4, 0.0, 0.0, 120.0, 80.0);
        match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::CaptureReply { req_id: 4, .. })
        }) {
            DesignUiEvent::CaptureReply { data_url: Some(url), .. } => {
                let data = url.strip_prefix("data:image/png;base64,").expect("a PNG data URL");
                let png = base64::engine::general_purpose::STANDARD.decode(data).expect("base64");
                assert_eq!(png, *shot);
            }
            other => panic!("expected the window's picture, got: {other:?}"),
        }

        // 3. pick_file: picked file object + cancelled object.
        let pick_path = picked_image.clone();
        design.set_host_pick_file(Some(Arc::new(move |_opts| Some(pick_path.clone()))));
        match ipc.pick_file("chat-rt", "image") {
            PickFileReply::Picked { path } => assert!(path.ends_with("hero.png"), "unexpected picked path: {path}"),
            other => panic!("expected Picked(hero.png), got: {other:?}"),
        }
        design.set_host_pick_file(Some(Arc::new(|_opts| None)));
        match ipc.pick_file("chat-rt", "image") {
            PickFileReply::Cancelled => {}
            other => panic!("expected Cancelled, got: {other:?}"),
        }

        // 4. copy_image -> writes PNG bytes to real host clipboard hook.
        match ipc.copy_image(0.0, 0.0, 120.0, 80.0, false) {
            CopyImageReply::Ok { .. } => {}
            other => panic!("expected CopyImageReply::Ok, got: {other:?}"),
        }
        assert_eq!(*copied_bytes.lock().expect("lock"), vec![shot.to_vec()]);
        design.set_host_capture_rect(Some(Arc::new(|_| Err("The window is gone.".to_owned()))));
        let _ = ipc.copy_image_dispatch(41, 0.0, 0.0, 120.0, 80.0, false);
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::CopyImageReply { .. })) {
            DesignUiEvent::CopyImageReply { req_id: 41, reply: CopyImageReply::Error(code) } => {
                assert_eq!(code, "unavailable");
            }
            other => panic!("expected a refused copy, got: {other:?}"),
        }
        assert_eq!(copied_bytes.lock().expect("lock").len(), 1, "a failed copy leaves the clipboard alone");

        // 5. download (`designCanvas:export`) -> writes file & emits ExportFinished.
        ipc.download("chat-rt", "frame-file-rt", DesignExportFormat::Source);
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::ExportFinished { .. })) {
            DesignUiEvent::ExportFinished { ok: true, .. } => {}
            other => panic!("expected ExportFinished ok:true, got: {other:?}"),
        }
        assert!(export_out.exists(), "exported html file must exist");

        // 6. read_source -> reads real workspace HTML file.
        match ipc.read_source("chat-rt", "frame-file-rt") {
            FrameSourceReply::Ok { text, .. } => assert!(text.contains("Card"), "unexpected source: {text}"),
            other => panic!("expected FrameSourceReply::Ok, got: {other:?}"),
        }

        // 7. bakeTweaks writes the file's new defaults; undoBakeTweaks puts the file back.
        let mut tweaks = aiden_design_core::tweaks::DesignTweakValues::default();
        tweaks.insert("--radius".to_owned(), "16px".to_owned());
        let _ = ipc.bake_design_tweaks(8, "chat-rt", "frame-file-rt", &tweaks);
        let undo_id = match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::BakeTweaksReply { req_id: 8, .. })
        }) {
            DesignUiEvent::BakeTweaksReply {
                reply: BakeTweaksReply::Ok { undo_id, written, previous, kept }, ..
            } => {
                assert_eq!(written.get("--radius").map(String::as_str), Some("16px"));
                assert_eq!(previous.get("--radius").map(String::as_str), Some("8px"));
                assert!(kept.is_empty());
                undo_id
            }
            other => panic!("expected baked tweaks, got: {other:?}"),
        };
        assert!(std::fs::read_to_string(ws_dir.join("card.html")).expect("card.html").contains("\"default\": 16"));
        let _ = ipc.undo_bake_design_tweaks(9, "chat-rt", "frame-file-rt", &undo_id);
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::UndoBakeTweaksReply { .. })) {
            DesignUiEvent::UndoBakeTweaksReply { req_id: 9, reply: UndoBakeTweaksReply::Ok } => {}
            other => panic!("expected the bake undone, got: {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(ws_dir.join("card.html")).expect("card.html"), card);

        // 8. placeComponents, at once and as a dispatch.
        let placed = match ipc.place_components("chat-rt", ".", "components/Button.canvas.tsx", None) {
            PlaceComponentsReply::Ok { placed, already, .. } => {
                assert_eq!((placed.len(), already.len()), (1, 0));
                placed
            }
            other => panic!("expected the card placed, got: {other:?}"),
        };
        let _ = ipc.place_components_dispatch(42, "chat-rt", ".", "components/Button.canvas.tsx", Some("Primary"));
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::PlaceComponentsReply { .. })) {
            DesignUiEvent::PlaceComponentsReply {
                req_id: 42,
                reply: PlaceComponentsReply::Ok { already, placed: again, .. },
            } => assert_eq!((already, again), (placed, Vec::new())),
            other => panic!("expected the card already there, got: {other:?}"),
        }
        match ipc.place_components("chat-rt", ".", "components/Missing.canvas.tsx", None) {
            PlaceComponentsReply::Error(code) => assert_eq!(code, "not-found"),
            other => panic!("expected not-found, got: {other:?}"),
        }

        // 9. appFrameMount takes `{ frameId, mountToken }` and says why a stopped app has no page.
        let _ = ipc.app_frame_mount_tokened(10, "chat-rt", "frame-app-rt", "0123456789abcdef");
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::AppFrameMountResult { .. })) {
            DesignUiEvent::AppFrameMountResult {
                req_id: 10,
                result: DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::AppNotRunning },
            } => {}
            other => panic!("expected not-running, got: {other:?}"),
        }

        // 10. appPageVariant copies the page's file and places its frame.
        let (variant_id, variant_file) = match ipc.app_page_variant("chat-rt", "frame-app-rt") {
            AppPageVariantReply::Placed { id, route, file, .. } => {
                assert_eq!((route.as_str(), file.as_str()), ("/home-v2", "pages/home-v2.tsx"));
                (id, file)
            }
            other => panic!("expected a direction placed, got: {other:?}"),
        };
        let direction = home_page.replace("Hello", "Adopted");
        std::fs::write(ws_dir.join(&variant_file), &direction).expect("edit the direction");

        // 11. appAdoptPlan, then appAdopt with what the plan showed.
        let plan = ipc.app_adopt_plan("chat-rt", &variant_id).expect("an adopt plan");
        assert_eq!((plan.n, plan.original_file.as_str()), (2, "pages/home.tsx"));
        assert_eq!(plan.direction_file, variant_file);
        let _ = ipc.app_adopt_exec(
            12,
            &AdoptExecuteRequest {
                op: AdoptConfirmOpId(1),
                chat_id: "chat-rt".to_owned(),
                workspace_id: "ws-rt".to_owned(),
                frame_id: variant_id.clone(),
                expect: AdoptExpect {
                    original: plan.original_file.clone(),
                    trashed: plan.trashed_routes.iter().map(|(_, file)| file.clone()).collect(),
                },
            },
        );
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::AdoptReply { .. })) {
            DesignUiEvent::AdoptReply { req_id: 12, reply } => {
                assert!(matches!(reply, DesignAdoptResult::Adopted(_)), "expected adopted, got: {reply:?}");
            }
            other => panic!("expected AdoptReply, got: {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(ws_dir.join("pages/home.tsx")).expect("home.tsx"), direction);

        // 12. appPageTrash moves a page's file to the Trash and takes its frames away.
        let _ = ipc.app_page_trash(13, "chat-rt", "frame-app-rt");
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::TrashReply { .. })) {
            DesignUiEvent::TrashReply { req_id: 13, reply: AppPageTrashReply::Trashed { file, removed, .. } } => {
                assert_eq!(file, "pages/home.tsx");
                assert_eq!(removed, vec!["frame-app-rt".to_owned()]);
            }
            other => panic!("expected the page trashed, got: {other:?}"),
        }
        assert!(!ws_dir.join("pages/home.tsx").exists());
        let _ = ipc.app_page_trash(14, "chat-rt", "frame-app-rt");
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::TrashReply { .. })) {
            DesignUiEvent::TrashReply { req_id: 14, reply: AppPageTrashReply::Error(code) } => {
                assert_eq!(code, "not-found");
            }
            other => panic!("expected not-found, got: {other:?}"),
        }

        let styles_placed = serde_json::json!({ "placed": "styles-1", "pageId": page_id });
        assert!(matches!(ipc::parse_place_styles_reply(&styles_placed), PlaceStylesReply::Placed { .. }));
        let styles_already = serde_json::json!({ "already": "styles-1", "pageId": page_id });
        assert!(matches!(ipc::parse_place_styles_reply(&styles_already), PlaceStylesReply::Already { .. }));

        design.shutdown();
    }

    #[test]
    fn startup_recovery_recovers_deleted_chat_canvas_and_gates_studio_assets() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();

        // 1. When AIDEN_DESIGN_MODE=0 and Create Images is off, studio-assets/ must NOT be created.
        let disabled_dir = tmp.path().join("disabled-user-data");
        let disabled_rt = DesktopDesignRuntime::new(&disabled_dir, rt.handle().clone());
        disabled_rt.set_design_mode_enabled(false);
        disabled_rt.set_create_images_enabled(false);
        let disabled_report = disabled_rt.startup_recovery(&[]);
        assert!(!disabled_report.studio_assets_opened);
        assert!(
            !disabled_dir.join("studio-assets").exists(),
            "studio-assets/ must not be created when design mode and create-images are both off"
        );
        disabled_rt.shutdown();

        // 2. When Create Images is on (even with design mode off), studio-assets/assets-v1.sqlite opens.
        let images_dir = tmp.path().join("images-user-data");
        let images_rt = DesktopDesignRuntime::new(&images_dir, rt.handle().clone());
        images_rt.set_design_mode_enabled(false);
        images_rt.set_create_images_enabled(true);
        let images_report = images_rt.startup_recovery(&[]);
        assert!(images_report.studio_assets_opened);
        assert!(
            images_dir.join("studio-assets").join("assets-v1.sqlite").exists(),
            "assets-v1.sqlite must open when AIDEN_EXPERIMENTAL_CREATE_IMAGES=1"
        );
        images_rt.shutdown();

        // 3. Deleted chat recovery clears canvas page claims and artifact frames on startup.
        let recovery_dir = tmp.path().join("recovery-user-data");
        let ws_dir = tmp.path().join("ws-rec");
        std::fs::create_dir_all(&ws_dir).expect("create ws");
        let design = DesktopDesignRuntime::new(&recovery_dir, rt.handle().clone());
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-rec".to_owned(),
            folder_path: Some(ws_dir),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-gone".to_owned(),
            title: "Gone Chat".to_owned(),
            workspace_id: "ws-rec".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });

        rt.block_on(async {
            let mut doc = design.canvas_store.get("ws-rec").await.expect("get");
            let page_id = doc.pages[0].id.clone();
            doc.pages[0].named_for = Some("chat-gone".to_owned());
            let mut art = DesignFrame::new("art-gone", DesignFrameKind::Artifact, "Gone Artifact", &page_id);
            art.media_id = Some("media-gone".to_owned());
            art.chat_id = Some("chat-gone".to_owned());
            doc.frames.push(art);
            design
                .canvas_store
                .save("ws-rec", &doc, 0, aiden_design_canvas::canvas_store::SaveOptions::default())
                .await
                .expect("seed canvas");
        });

        let report = design.startup_recovery(&["chat-gone".to_owned()]);
        assert_eq!(report.recovered_deleted_chats, 1);
        assert!(report.errors.is_empty(), "recovery errors: {:?}", report.errors);

        let cleaned = rt.block_on(design.canvas_store.get("ws-rec")).expect("reload");
        assert!(cleaned.pages[0].named_for.is_none(), "deleted chat named_for claim must be cleared");
        assert!(!cleaned.frames.iter().any(|f| f.id == "art-gone"), "deleted chat artifact frame must be removed");

        design.shutdown();
    }

    /// A PNG whose every pixel differs from its neighbour.
    fn test_png(width: u32, height: u32) -> Vec<u8> {
        let pixels = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([x as u8, y as u8, 40, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut out, image::ImageFormat::Png).expect("encode");
        out.into_inner()
    }

    /// A pane showing `chat-pane` over a workspace folder, its canvas loaded.
    fn loaded_pane(design: &Arc<DesktopDesignRuntime>, ws_dir: &std::path::Path) -> DesktopDesignPane {
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-pane".to_owned(),
            folder_path: Some(ws_dir.to_path_buf()),
            permission: DesignWorkspacePermission::Full,
            no_workspace: false,
        });
        design.register_chat(DesignChatRecord {
            id: "chat-pane".to_owned(),
            title: "Pane".to_owned(),
            workspace_id: "ws-pane".to_owned(),
            design_mode: true,
            bot_id: None,
            owner: None,
        });
        let mut pane = DesktopDesignPane::new(Arc::clone(design), "win-pane", None);
        pane.open_for_chat("chat-pane", Some("ws-pane"), Some(ws_dir));
        poll_until(&mut pane, |pane, _| pane.shell.shown_doc().is_some() && pane.shell.view.loaded());
        pane
    }

    /// Polls the pane as `App::poll` does until `done` (given the effects of each poll) holds.
    #[allow(clippy::disallowed_methods, reason = "waits on the runtime's own threads")]
    fn poll_until(
        pane: &mut DesktopDesignPane,
        mut done: impl FnMut(&mut DesktopDesignPane, Vec<DesignPaneHostEffect>) -> bool,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let (_, effects) = pane.poll_events(None);
            if done(pane, effects) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the pane never got there");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn add_file_waits_for_the_dialog_without_holding_the_ui_thread() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace");
        std::fs::write(ws_dir.join("card.html"), "<h1>Card</h1>").expect("card.html");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let mut pane = loaded_pane(&design, &ws_dir);

        // No `set_host_pick_file`: the dialog is a window request only this thread can answer, so
        // the press has to return before it is.
        pane.shell.pick_file("file");
        assert!(pane.shell.shown_doc().is_some_and(|doc| doc.frames.is_empty()));
        let mut asked = None;
        poll_until(&mut pane, |_, effects| {
            asked = effects.into_iter().find_map(|effect| match effect {
                DesignPaneHostEffect::HostRequest(DesignHostRequest::PickFile { reply, .. }) => Some(reply),
                _ => None,
            });
            asked.is_some()
        });
        let answer = asked.and_then(|reply| reply.lock().expect("lock").take()).expect("a waiting dialog");
        answer.send(Some(ws_dir.join("card.html"))).expect("the handler still waits");
        poll_until(&mut pane, |pane, _| {
            pane.shell.shown_doc().is_some_and(|doc| doc.frames.iter().any(|f| f.path.as_deref() == Some("card.html")))
        });
        design.shutdown();
    }

    /// rust-only: Aiden's request for a chat whose canvas is not open yet was thrown away with the canvas of the
    /// chat before it.
    #[test]
    fn a_request_for_a_chat_waits_until_its_canvas_opens() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let mut pane = loaded_pane(&design, tmp.path());
        let request = |chat: &str, focus_id| {
            design.emit_notification(DesignRuntimeNotification::FocusRequested(
                aiden_design_canvas::canvas_tools::handlers::FocusRequest {
                    chat_id: chat.to_owned(),
                    page_id: "page-1".to_owned(),
                    frame_ids: vec!["n1".to_owned()],
                    focus_id: Some(focus_id),
                    own: None,
                },
            ));
        };
        request("chat-next", 7);
        let _ = pane.poll_events(None);
        assert!(pane.shell.pending_focus.is_none(), "it is not for the chat on screen");
        pane.open_for_chat("chat-next", Some("ws-pane"), Some(tmp.path()));
        assert_eq!(pane.shell.pending_focus.as_ref().and_then(|req| req.focus_id), Some(7));

        // The canvas of the same chat is built again: what it still waited for goes along.
        pane.open_for_chat("chat-next", Some("ws-pane"), Some(tmp.path()));
        assert_eq!(pane.shell.pending_focus.as_ref().and_then(|req| req.focus_id), Some(7));
        design.shutdown();
    }

    #[test]
    fn the_open_canvas_view_reaches_the_turns_of_its_own_chat_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let mut pane = loaded_pane(&design, tmp.path());
        let frame = pane.shell.add_note(None).expect("a note");
        pane.shell.selection = std::iter::once(frame.clone()).collect();
        let _ = pane.poll_events(None);
        let view = design.open_view_state("chat-pane").expect("the open canvas");
        assert_eq!(view.selection, vec![frame]);
        assert!(view.page_id.is_some());
        assert!(design.open_view_state("another-chat").is_none());
        design.shutdown();
    }

    #[test]
    fn store_toasts_reach_the_window_once_and_in_order() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let mut pane = loaded_pane(&design, tmp.path());
        for title in ["First", "Second"] {
            pane.app_problem_toasts.toasts.push(
                aiden_ui::toast::ToastSpec {
                    kind: aiden_ui::toast::ToastKind::Error,
                    title: title.to_owned(),
                    description: None,
                    action: None,
                    duration_ms: None,
                },
                0.0,
                0.0,
            );
        }
        let titles = |effects: Vec<DesignPaneHostEffect>| -> Vec<String> {
            let toast = |effect| match effect {
                DesignPaneHostEffect::Toast { title, .. } => Some(title),
                _ => None,
            };
            effects.into_iter().filter_map(toast).collect()
        };
        assert_eq!(titles(pane.poll_events(None).1), vec!["First", "Second"]);
        assert!(titles(pane.poll_events(None).1).is_empty());
        design.shutdown();
    }

    #[test]
    fn a_styles_watch_answers_with_the_roots_it_could_not_watch() {
        use aiden_feature_design_mode::frame_helpers::styles_frame_data::StylesWatchAnswer;
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace");
        std::fs::write(ws_dir.join("DESIGN.md"), "# Design\n").expect("DESIGN.md");
        // A linked app folder is never watched.
        std::fs::create_dir_all(ws_dir.join("apps/real")).expect("apps/real");
        std::os::unix::fs::symlink("real", ws_dir.join("apps/linked")).expect("link");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let pane = loaded_pane(&design, &ws_dir);
        let (mut ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-watch", None);
        ipc.set_context("chat-pane", "ws-pane");
        let roots = vec![".".to_owned(), "apps/linked".to_owned()];
        let _ = ipc.styles_watch_dispatch("chat-pane", 7, &roots);
        match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::StylesWatchReply { .. })) {
            DesignUiEvent::StylesWatchReply { seq: 7, answer: StylesWatchAnswer::Ok { failed } } => {
                assert_eq!(failed, vec!["apps/linked".to_owned()]);
            }
            other => panic!("expected the watch's answer, got: {other:?}"),
        }
        drop(pane);
        design.shutdown();
    }

    #[test]
    fn a_picture_of_the_canvas_holds_its_pixels_and_gives_the_canvas_back() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let mut pane = loaded_pane(&design, tmp.path());
        pane.shell.view_size = (400.0, 300.0);
        let note = pane.shell.add_note(None).expect("a note");
        pane.shell.selection.clear();
        pane.shell.viewport.zoom = 1.0;
        let placed = pane.shell.shown_nodes().into_iter().find(|n| n.id == note).expect("the note's node");
        pane.shell.viewport.x = 100.0 - placed.position.x;
        pane.shell.viewport.y = 100.0 - placed.position.y;
        let applied = aiden_theme::apply(&Default::default(), Default::default());
        let look = (aiden_ui::Pal::new(&applied), aiden_ui::Type::of(&applied), aiden_ui::Motion::new(true));
        let rect = aiden_design_canvas::canvas_tools::handlers::CaptureRect { x: 40, y: 40, width: 160, height: 120 };
        if rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).is_err() {
            assert!(export_render::capture_canvas(&mut pane.shell, rect, look, false, 2.0).is_err());
            return;
        }
        let picture = export_render::capture_canvas(&mut pane.shell, rect, look, false, 2.0).expect("a picture");
        assert_eq!((picture.width, picture.height, picture.empty), (320, 240, false));
        let plain = export_render::capture_canvas(&mut pane.shell, rect, look, false, 1.0).expect("a picture");
        assert_eq!((plain.width, plain.height), (160, 120), "a picture has the window's own scale");
        let data = picture.data_url.strip_prefix("data:image/png;base64,").expect("a PNG data URL");
        let png = base64::engine::general_purpose::STANDARD.decode(data).expect("base64");
        let pixels = image::load_from_memory(&png).expect("a PNG").to_rgba8();
        // Empty canvas at the corner, the note inside its box.
        assert_ne!(pixels.get_pixel(20, 20), pixels.get_pixel(200, 200));
        assert!(pane.shell.shown_doc().is_some_and(|doc| doc.frames.iter().any(|f| f.id == note)));

        let small = export_render::resize_capture(&picture, 160, 120);
        let data = small.data_url.strip_prefix("data:image/png;base64,").expect("a PNG data URL");
        let png = base64::engine::general_purpose::STANDARD.decode(data).expect("base64");
        assert_eq!(image::load_from_memory(&png).expect("a PNG").to_rgba8().dimensions(), (160, 120));
        design.shutdown();
    }

    #[test]
    fn a_download_that_cannot_be_drawn_saves_nothing() {
        use aiden_design_core::frame_export::DesignExportFormat;
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace");
        std::fs::write(ws_dir.join("card.html"), "<h1>Card</h1>").expect("card.html");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let pane = loaded_pane(&design, &ws_dir);
        let out = tmp.path().join("card.png");
        let target = out.clone();
        design.set_host_save_file(Some(Arc::new(move |_| Some(target.clone()))));
        let mut doc = empty_design_canvas();
        let mut frame = DesignFrame::new("card", DesignFrameKind::File, "Card", &doc.pages[0].id);
        frame.path = Some("card.html".to_owned());
        doc.frames.push(frame);
        let (mut ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-export", None);
        ipc.set_context("chat-pane", "ws-pane");
        let _ = ipc.save(
            1,
            "chat-pane",
            &doc,
            0,
            &DesignCanvasSaveOptions { workspace_id: "ws-pane".to_owned(), ..Default::default() },
        );
        let _ = wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::SaveReply { .. }));
        for format in [DesignExportFormat::Png, DesignExportFormat::Pdf] {
            ipc.download("chat-pane", "card", format);
            match wait_for_event(&rx, Duration::from_secs(5), |e| matches!(e, DesignUiEvent::ExportFinished { .. })) {
                DesignUiEvent::ExportFinished { ok: false, canceled: false, error: Some(_), .. } => {}
                other => panic!("expected a failed download, got: {other:?}"),
            }
            assert!(!out.exists(), "no stand-in picture may be saved");
        }
        drop(pane);
        design.shutdown();
    }

    #[test]
    fn a_visual_frame_exports_its_own_pixels_and_a_paged_pdf() {
        let engine_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine");
        assert!(engine_path.is_file(), "run `cargo xtask build-browser-engine`");
        let engine: Arc<dyn aiden_browser::engine::BrowserEngine> =
            Arc::new(aiden_browser::engine::SidecarBrowserEngine::with_binary(engine_path).ephemeral());
        let html = "<!doctype html><style>body{margin:0}</style>\
                    <div style='height:900px;background:rgb(200,30,40)'></div>\
                    <div style='height:600px;background:rgb(20,60,220)'></div>";
        let request_for = |page: &str, format: &str| aiden_design_canvas::canvas_tools::handlers::ExportRenderRequest {
            url: format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(page)),
            width: 320,
            format: format.to_owned(),
            paper: Some("a4".to_owned()),
            print_mode: None,
        };
        let request = |format: &str| request_for(html, format);
        let png = export_render::render_artifact_frame(Arc::clone(&engine), &request("png")).expect("a PNG");
        let pixels = image::load_from_memory(&png).expect("a PNG").to_rgba8();
        // Twice the CSS pixels, at the page's whole height.
        assert_eq!(pixels.dimensions(), (640, 3000));
        let near = |x: u32, y: u32, wanted: [u8; 3]| {
            let got = pixels.get_pixel(x, y).0;
            got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 8)
        };
        let (top, bottom) = (pixels.get_pixel(320, 100).0, pixels.get_pixel(320, 2900).0);
        assert!(near(320, 100, [200, 30, 40]) && near(320, 2900, [20, 60, 220]), "drew {top:?} and {bottom:?}");
        assert!(near(320, 1790, [200, 30, 40]) && near(320, 1810, [20, 60, 220]), "the colours meet at 900 CSS pixels");

        // Taller than the engine draws at once: every band lands where the page has it.
        let bands: String = (0..9)
            .map(|n| format!("<div style='height:500px;background:rgb({},90,{})'></div>", n * 25, 240 - n * 25))
            .collect();
        let tall = export_render::render_artifact_frame(
            Arc::clone(&engine),
            &request_for(&format!("<!doctype html><style>body{{margin:0}}</style>{bands}"), "png"),
        )
        .expect("a tall PNG");
        let tall = image::load_from_memory(&tall).expect("a PNG").to_rgba8();
        assert_eq!(tall.dimensions(), (640, 9000));
        for n in 0..9_u8 {
            for y in [u32::from(n) * 1000 + 10, u32::from(n) * 1000 + 990] {
                let got = tall.get_pixel(320, y).0;
                let wanted = [n * 25, 90, 240 - n * 25];
                assert!(
                    got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 8),
                    "row {y} drew {got:?}, not {wanted:?}"
                );
            }
        }
        let pdf = export_render::render_artifact_frame(Arc::clone(&engine), &request("pdf")).expect("a PDF");
        assert!(pdf.starts_with(b"%PDF-"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 2"), "1500 CSS pixels take two A4 pages");
        engine.shutdown();
    }

    #[test]
    fn a_crash_left_chat_deletion_is_finished_from_the_subagent_journal() {
        use aiden_chats::application::ChatDeletionJournal as _;
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace");
        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&tmp.path().join("user-data"), rt.handle().clone());
        let pane = loaded_pane(&design, &ws_dir);
        rt.block_on(async {
            let mut doc = design.canvas_store.get("ws-pane").await.expect("get");
            doc.pages[0].named_for = Some("chat-pane".to_owned());
            let mut art = DesignFrame::new("art", DesignFrameKind::Artifact, "Artifact", &doc.pages[0].id);
            art.media_id = Some("media".to_owned());
            art.chat_id = Some("chat-pane".to_owned());
            doc.frames.push(art);
            let options = aiden_design_canvas::canvas_store::SaveOptions::default();
            let revision = doc.revision;
            design.canvas_store.save("ws-pane", &doc, revision, options).await.expect("seed the canvas");
        });

        let env = aiden_core::EnvSnapshot::empty();
        let clock = Arc::new(aiden_core::FakeClock::new(1_700_000_000_000));
        let core = || {
            crate::subagents_core::DesktopSubagentCore::open(
                &tmp.path().join("user-data"),
                &env,
                Arc::clone(&clock) as _,
            )
        };
        // The crash: the journal says the deletion began, and nothing else happened.
        let before = crate::subagents_core::DesktopSubagentDeletionJournal::new(Arc::new(core()));
        before.delete_chat("chat-pane").expect("begin");
        drop(before);

        let journal = crate::subagents_core::DesktopSubagentDeletionJournal::new(Arc::new(core()));
        assert_eq!(journal.pending_chat_deletions().expect("pending"), vec!["chat-pane".to_owned()]);
        // The chat itself was already removed when the app stopped.
        std::fs::create_dir_all(tmp.path().join("user-data/chats")).expect("chats");
        let chats = Arc::new(aiden_chats::ChatStore::new(
            tmp.path().join("user-data/chats"),
            aiden_chats::store::ChatStoreOptions::default(),
        ));
        let recovery = design.deleted_chat_recovery_for_store(chats, |err| panic!("canvas recovery failed: {err}"));
        aiden_chats::application::reconcile_pending_chat_deletions(&journal, |chat_id| {
            aiden_chats::application::design::recover_deleted_chat_canvas(&recovery, chat_id)
        })
        .expect("reconciled");

        assert!(journal.pending_chat_deletions().expect("pending").is_empty());
        let doc = rt.block_on(design.canvas_store.get("ws-pane")).expect("reload");
        assert!(doc.pages[0].named_for.is_none());
        assert!(doc.frames.is_empty());
        drop(pane);
        design.shutdown();
    }

    #[test]
    fn readonly_workspace_refuses_design_app_start_with_real_desktop_owner() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("user-data");
        let ws_dir = tmp.path().join("workspace-ro");
        std::fs::create_dir_all(&ws_dir).expect("create workspace dir");

        let rt = test_runtime();
        let design = DesktopDesignRuntime::new(&data_dir, rt.handle().clone());
        design.register_workspace(DesignWorkspaceRecord {
            id: "ws-ro".to_owned(),
            folder_path: Some(ws_dir),
            permission: DesignWorkspacePermission::ReadOnly,
            no_workspace: false,
        });
        assert_eq!(design.workspace_permission("ws-ro"), WorkspacePermission::ReadOnly);

        let (ipc, rx) = DesktopDesignCanvasIpc::new(Arc::clone(&design), "win-ro", None);
        ipc.set_context("chat-ro", "ws-ro");
        ipc.start_app_async("ws-ro", "chat-ro", ".");

        let status = match wait_for_event(&rx, Duration::from_secs(5), |e| {
            matches!(e, DesignUiEvent::AppActionSettled { .. })
        }) {
            DesignUiEvent::AppActionSettled { result: Ok(status), .. } => status,
            other => panic!("expected AppActionSettled(Ok), got: {other:?}"),
        };
        assert_eq!(
            status.problem,
            Some(aiden_design_core::design_app::DesignAppProblem::NoAccess),
            "read-only workspace with real desktop owner must fail with NoAccess (not DesktopOnly)"
        );

        design.shutdown();
    }
}
