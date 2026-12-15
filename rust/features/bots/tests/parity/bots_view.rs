//! port-of: renderer/main/bots-view.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use aiden_feature_bots::bots_view::{
    BOT_CANONICAL_PHOTO_CACHE_MAX_BYTES, BOT_CANONICAL_PHOTO_MAX_CONCURRENT, BotCanonicalPhotoCache,
    BotEditorAccessDraft, BotEditorIdentityDraft, BotNavigation, BotRouteLocation, BotRouterHistory, CanonicalPhoto,
    CanonicalPhotoCompletion, CanonicalPhotoLimits, ChatLayoutChrome, DEFAULT_BOT_AVATAR, PhotoPriority, bot_chat_path,
    bot_list_location, bot_page_effects, bot_route_bot_id, environment_toggle_target, is_bots_path,
    rebase_bot_editor_access_draft, rebase_bot_editor_identity_draft, sidebar_shows_bot_list,
};

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 63) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 63) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((n >> 6) & 63) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(n & 63) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn canonical_photo(id: usize, bytes: usize) -> CanonicalPhoto {
    let pixels = vec![(id % 255) as u8; bytes];
    CanonicalPhoto {
        asset_revision: format!("avatar_revision_{:032x}", id),
        data_url: format!("data:image/png;base64,{}", base64_encode(&pixels)),
    }
}

/// ts: Bot editor retries preserve only deliberate identity and access edits
#[test]
fn bot_editor_retries_preserve_only_deliberate_identity_and_access_edits() {
    let baseline_identity = BotEditorIdentityDraft {
        name: "Planner".to_owned(),
        description: "Plans projects".to_owned(),
        instructions: "Plan carefully".to_owned(),
        avatar: DEFAULT_BOT_AVATAR,
    };
    let user_identity = BotEditorIdentityDraft { name: "Launch Planner".to_owned(), ..baseline_identity.clone() };
    let authoritative_identity = BotEditorIdentityDraft {
        description: "Changed from another surface".to_owned(),
        instructions: "New Mac instructions".to_owned(),
        ..baseline_identity.clone()
    };
    assert_eq!(
        rebase_bot_editor_identity_draft(&user_identity, &baseline_identity, &authoritative_identity),
        BotEditorIdentityDraft { name: "Launch Planner".to_owned(), ..authoritative_identity.clone() }
    );

    let baseline_access = BotEditorAccessDraft {
        uses_full_access: false,
        web_search_enabled: false,
        provider_id: Some("provider:a".to_owned()),
        model_id: Some("model:a".to_owned()),
        vision_provider_id: Some("provider:vision".to_owned()),
        vision_model_id: Some("model:vision".to_owned()),
        file_scope_ids: vec!["scope:home".to_owned()],
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: vec!["skill:a".to_owned()],
        other_capability_ids: Vec::new(),
    };
    let user_access = BotEditorAccessDraft { model_id: Some("model:user".to_owned()), ..baseline_access.clone() };
    let authoritative_access = BotEditorAccessDraft {
        shell_enabled: true,
        skill_ids: vec!["skill:mac".to_owned()],
        ..baseline_access.clone()
    };
    assert_eq!(
        rebase_bot_editor_access_draft(&user_access, &baseline_access, &authoritative_access),
        BotEditorAccessDraft { model_id: Some("model:user".to_owned()), ..authoritative_access.clone() }
    );

    let user_vision_access = BotEditorAccessDraft {
        vision_provider_id: Some("provider:vision-2".to_owned()),
        vision_model_id: Some("model:vision-2".to_owned()),
        ..baseline_access.clone()
    };
    assert_eq!(
        rebase_bot_editor_access_draft(&user_vision_access, &baseline_access, &authoritative_access),
        BotEditorAccessDraft {
            vision_provider_id: Some("provider:vision-2".to_owned()),
            vision_model_id: Some("model:vision-2".to_owned()),
            ..authoritative_access.clone()
        }
    );

    let concurrent_provider_change = BotEditorAccessDraft {
        provider_id: Some("provider:mac".to_owned()),
        model_id: Some("model:mac".to_owned()),
        ..authoritative_access.clone()
    };
    assert_eq!(
        rebase_bot_editor_access_draft(&user_access, &baseline_access, &concurrent_provider_change),
        BotEditorAccessDraft {
            provider_id: Some("provider:a".to_owned()),
            model_id: Some("model:user".to_owned()),
            ..concurrent_provider_change.clone()
        }
    );
}

/// ts: a maximum Bot roster has bounded parallel reads and retained canonical-photo bytes
#[test]
fn a_maximum_bot_roster_has_bounded_parallel_reads_and_retained_canonical_photo_bytes() {
    struct LoaderState {
        running: usize,
        max_running: usize,
        pending: VecDeque<(usize, CanonicalPhotoCompletion)>,
    }
    let state = Rc::new(RefCell::new(LoaderState { running: 0, max_running: 0, pending: VecDeque::new() }));
    let cache = {
        let state = Rc::clone(&state);
        BotCanonicalPhotoCache::new(
            move |bot_id, complete| {
                let id = bot_id.strip_prefix("bot").and_then(|rest| rest.parse::<usize>().ok()).unwrap_or(0);
                let mut loader = state.borrow_mut();
                loader.running += 1;
                loader.max_running = loader.max_running.max(loader.running);
                loader.pending.push_back((id, complete));
            },
            CanonicalPhotoLimits { max_concurrent: 4, max_bytes: 48, max_entries: 4 },
        )
    };
    for index in 0..256 {
        cache.request(&format!("bot{index}"), PhotoPriority::Visible);
    }
    let stats = cache.stats();
    assert_eq!((stats.active, stats.queued, stats.entries, stats.bytes), (4, 252, 0, 0));

    while cache.stats().active > 0 || cache.stats().queued > 0 {
        let wave: Vec<(usize, CanonicalPhotoCompletion)> = {
            let mut loader = state.borrow_mut();
            let count = loader.pending.len();
            (0..count).map(|_| loader.pending.pop_front().expect("queued load")).collect()
        };
        for (id, complete) in wave {
            state.borrow_mut().running -= 1;
            complete.complete(Some(canonical_photo(id, 12)));
        }
        cache.settle();
    }
    assert_eq!(state.borrow().max_running, BOT_CANONICAL_PHOTO_MAX_CONCURRENT);
    let stats = cache.stats();
    assert!(stats.entries <= 4);
    assert!(stats.bytes <= 48);
    assert!(stats.bytes < BOT_CANONICAL_PHOTO_CACHE_MAX_BYTES);
}

/// ts: rapidly offscreen roster rows cancel queued canonical-photo reads
#[test]
fn rapidly_offscreen_roster_rows_cancel_queued_canonical_photo_reads() {
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let completions = Rc::new(RefCell::new(Vec::<CanonicalPhotoCompletion>::new()));
    let released = Rc::new(Cell::new(false));
    let cache = {
        let calls = Rc::clone(&calls);
        let completions = Rc::clone(&completions);
        let released = Rc::clone(&released);
        BotCanonicalPhotoCache::new(
            move |bot_id, complete| {
                let length = {
                    let mut calls = calls.borrow_mut();
                    calls.push(bot_id.to_owned());
                    calls.len()
                };
                if released.get() {
                    complete.complete(Some(canonical_photo(length, 12)));
                } else {
                    completions.borrow_mut().push(complete);
                }
            },
            CanonicalPhotoLimits { max_concurrent: 4, max_bytes: 1_024, max_entries: 8 },
        )
    };

    for index in 0..256 {
        let leave_viewport = cache.subscribe(&format!("bot{index}"), PhotoPriority::Visible, || {});
        cache.request(&format!("bot{index}"), PhotoPriority::Visible);
        leave_viewport.unsubscribe();
    }

    assert_eq!(calls.borrow().len(), BOT_CANONICAL_PHOTO_MAX_CONCURRENT);
    let stats = cache.stats();
    assert_eq!((stats.active, stats.queued, stats.entries, stats.bytes), (4, 0, 0, 0));
    released.set(true);
    let pending: Vec<CanonicalPhotoCompletion> = completions.borrow_mut().drain(..).collect();
    let length = calls.borrow().len();
    for complete in pending {
        complete.complete(Some(canonical_photo(length, 12)));
    }
    assert!(cache.settle());
    assert_eq!(calls.borrow().len(), BOT_CANONICAL_PHOTO_MAX_CONCURRENT);
    assert_eq!(cache.stats().queued, 0);

    let leave_after_reentry = cache.subscribe("bot4", PhotoPriority::Visible, || {});
    cache.request("bot4", PhotoPriority::Visible);
    assert!(cache.settle());
    leave_after_reentry.unsubscribe();
    assert_eq!(calls.borrow().len(), BOT_CANONICAL_PHOTO_MAX_CONCURRENT + 1);
    assert!(cache.snapshot("bot4").is_some());
}

/// ts: a selected Bot photo jumps ahead of queued roster work
#[test]
fn a_selected_bot_photo_jumps_ahead_of_queued_roster_work() {
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let first_completion = Rc::new(RefCell::new(None::<CanonicalPhotoCompletion>));
    let cache = {
        let calls = Rc::clone(&calls);
        let first_completion = Rc::clone(&first_completion);
        BotCanonicalPhotoCache::new(
            move |bot_id, complete| {
                let length = {
                    let mut calls = calls.borrow_mut();
                    calls.push(bot_id.to_owned());
                    calls.len()
                };
                if bot_id == "roster-first" {
                    *first_completion.borrow_mut() = Some(complete);
                } else {
                    complete.complete(Some(canonical_photo(length, 12)));
                }
            },
            CanonicalPhotoLimits { max_concurrent: 1, max_bytes: 1_024, max_entries: 8 },
        )
    };
    cache.request("roster-first", PhotoPriority::Visible);
    cache.request("roster-second", PhotoPriority::Visible);
    cache.request("selected", PhotoPriority::Selected);
    assert_eq!(*calls.borrow(), vec!["roster-first".to_owned()]);
    first_completion.borrow_mut().take().expect("first read pending").complete(Some(canonical_photo(1, 12)));
    assert!(cache.settle());
    assert_eq!(*calls.borrow(), vec!["roster-first".to_owned(), "selected".to_owned(), "roster-second".to_owned()]);
    let selected = cache.snapshot("selected").flatten().expect("selected photo cached");
    assert_eq!(selected.asset_revision, canonical_photo(2, 12).asset_revision);
}

/// ts: an evicted roster photo reloads after leaving and re-entering the viewport
#[test]
fn an_evicted_roster_photo_reloads_after_leaving_and_re_entering_the_viewport() {
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let cache = {
        let calls = Rc::clone(&calls);
        BotCanonicalPhotoCache::new(
            move |bot_id, complete| {
                let length = {
                    let mut calls = calls.borrow_mut();
                    calls.push(bot_id.to_owned());
                    calls.len()
                };
                complete.complete(Some(canonical_photo(length, 12)));
            },
            CanonicalPhotoLimits { max_concurrent: 1, max_bytes: 1_024, max_entries: 1 },
        )
    };

    let leave_viewport = cache.subscribe("first", PhotoPriority::Visible, || {});
    cache.request("first", PhotoPriority::Visible);
    assert!(cache.settle());
    leave_viewport.unsubscribe();

    cache.request("second", PhotoPriority::Visible);
    assert!(cache.settle());
    assert_eq!(cache.snapshot("first"), None);

    let leave_again = cache.subscribe("first", PhotoPriority::Visible, || {});
    cache.request("first", PhotoPriority::Visible);
    assert!(cache.settle());
    leave_again.unsubscribe();

    assert_eq!(*calls.borrow(), vec!["first".to_owned(), "second".to_owned(), "first".to_owned()]);
    let first = cache.snapshot("first").flatten().expect("reloaded photo cached");
    assert_eq!(first.asset_revision, canonical_photo(3, 12).asset_revision);
    assert_eq!(cache.stats().entries, 1);
}

/// ts: visible and selected subscribers share one active canonical-photo read
#[test]
fn visible_and_selected_subscribers_share_one_active_canonical_photo_read() {
    let calls = Rc::new(Cell::new(0usize));
    let loading_completion = Rc::new(RefCell::new(None::<CanonicalPhotoCompletion>));
    let cache = {
        let calls = Rc::clone(&calls);
        let loading_completion = Rc::clone(&loading_completion);
        BotCanonicalPhotoCache::new(
            move |_bot_id, complete| {
                calls.set(calls.get() + 1);
                *loading_completion.borrow_mut() = Some(complete);
            },
            CanonicalPhotoLimits { max_concurrent: 2, max_bytes: 1_024, max_entries: 2 },
        )
    };
    cache.request("shared", PhotoPriority::Visible);
    cache.request("shared", PhotoPriority::Selected);
    assert_eq!(calls.get(), 1);
    let stats = cache.stats();
    assert_eq!((stats.active, stats.queued, stats.entries, stats.bytes), (1, 0, 0, 0));
    loading_completion.borrow_mut().take().expect("shared read pending").complete(Some(canonical_photo(1, 12)));
    assert!(cache.settle());
    assert_eq!(calls.get(), 1);
}

/// ts: Bots is a stable sidebar destination and bot rosters do not open the terminal
#[test]
fn bots_is_a_stable_sidebar_destination_and_bot_rosters_do_not_open_the_terminal() {
    assert!(is_bots_path("/bots"));
    assert!(is_bots_path("/bots/bot-1"));
    assert!(is_bots_path("/bots/bot-1/chat"));
    assert!(is_bots_path("/host/mac/bots/bot-1/chat"));
    assert!(!is_bots_path("/chat/c1"));
    let listed = bot_list_location();
    assert_eq!(listed.pathname, "/bots");
    assert_eq!(listed.state.aiden_bot_list, Some(true));
    assert!(sidebar_shows_bot_list("/bots", None, false));
    assert!(sidebar_shows_bot_list("/bots/bot-1", Some(&listed.state), true));
    assert!(!sidebar_shows_bot_list("/bots/bot-1", None, true));
    assert_eq!(environment_toggle_target("/bots"), "none");
    assert_eq!(environment_toggle_target(bot_chat_path("bot-1").as_str()), "bot-panel");
    let roster = ChatLayoutChrome { pathname: "/bots", chat_id: None, on_remote_host: false, studio_surface: false };
    assert!(roster.bots_surface());
    assert!(!roster.terminal_drawer_visible());
    let roster_bot_page = ChatLayoutChrome { pathname: "/bots/bot-1", ..roster };
    assert!(!roster_bot_page.terminal_drawer_visible());
    let bot_chat = ChatLayoutChrome {
        pathname: "/bots/bot-1/chat",
        chat_id: Some("bot-1"),
        on_remote_host: false,
        studio_surface: false,
    };
    assert!(bot_chat.terminal_drawer_visible());
}

/// ts: an old allowed deep link opens Settings → Approvals instead
#[test]
fn an_old_allowed_deep_link_opens_settings_approvals_instead() {
    let initial = BotRouteLocation::parse("/bots/bot%3Aa?page=allowed");
    assert_eq!(bot_route_bot_id(&initial.pathname).as_deref(), Some("bot:a"));
    let effects = bot_page_effects(&bot_route_bot_id(&initial.pathname).expect("bot id"), initial.query_param("page"));
    assert!(effects.panel_show.is_none());
    let navigation: BotNavigation = effects.navigation.expect("settings navigation");
    let mut router = BotRouterHistory::new(initial);
    router.navigate(&navigation);
    assert_eq!(router.location().href(), "/settings?section=approvals");
}
