//! port-of: main/services/browser/chat-presentation.test.ts

use std::collections::BTreeMap;

use aiden_browser::chat_presentation::{
    ActivationPrevious, ActivationTarget, BrowserPresentationIntent, RememberedChatSelection, RestoreSelectionCheck,
    ReusableTabCandidate, TabActivationParams, advance_browser_presentation_intent, can_admit_restore_selection,
    find_reusable_browser_tab, plan_browser_tab_activation, prune_remembered_browser_tab,
    resolve_browser_popup_presentation, resolve_browser_show_chat_id,
};
use aiden_browser::preferences::same_browser_page;
use aiden_browser::types::{BrowserAppearance, BrowserState, BrowserTab, BrowserViewport, chat_browser_state};

struct SimTab {
    id: String,
    url: String,
    presentation_chat_id: Option<String>,
    presented_by_chat_id: Option<String>,
    visible: bool,
    floating: bool,
}

impl ReusableTabCandidate for SimTab {
    fn tab_url(&self) -> &str {
        &self.url
    }
    fn tab_presentation_chat_id(&self) -> Option<&str> {
        self.presentation_chat_id.as_deref()
    }
}

fn stub_tab(id: &str, chat_id: Option<&str>, selected_in_chat: Option<bool>) -> BrowserTab {
    BrowserTab {
        id: id.to_owned(),
        workspace_id: "ws".to_owned(),
        profile_id: "default".to_owned(),
        presentation_chat_id: chat_id.map(str::to_owned),
        selected_in_chat,
        url: "about:blank".to_owned(),
        title: "New tab".to_owned(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport::default(),
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: None,
        grabbing: None,
        held_for_person: None,
    }
}

/// ts: an in-flight A -> B restore is rejected after a rapid return to A
#[test]
fn an_in_flight_a_b_restore_is_rejected_after_a_rapid_return_to_a() {
    let current = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let current = advance_browser_presentation_intent(current.as_ref(), Some(2), Some("chat-b"));
    let current = advance_browser_presentation_intent(current.as_ref(), Some(3), Some("chat-a"));

    assert!(!can_admit_restore_selection(&RestoreSelectionCheck {
        active_tab_id: Some("tab-a"),
        previous_tab_id: Some("tab-a"),
        target_presentation_chat_id: Some("chat-b"),
        context_presentation_chat_id: Some("chat-b"),
        intent: Some(2),
        current_intent: current.as_ref(),
    }));
    assert!(!can_admit_restore_selection(&RestoreSelectionCheck {
        active_tab_id: Some("tab-a"),
        previous_tab_id: Some("tab-a"),
        target_presentation_chat_id: Some("chat-b"),
        context_presentation_chat_id: Some("chat-b"),
        intent: None,
        current_intent: current.as_ref(),
    }));
    assert!(can_admit_restore_selection(&RestoreSelectionCheck {
        active_tab_id: Some("tab-b"),
        previous_tab_id: Some("tab-b"),
        target_presentation_chat_id: Some("chat-a"),
        context_presentation_chat_id: Some("chat-a"),
        intent: Some(3),
        current_intent: current.as_ref(),
    }));
    assert_eq!(
        advance_browser_presentation_intent(current.as_ref(), Some(2), Some("chat-b")),
        Some(BrowserPresentationIntent { sequence: 3, chat_id: Some("chat-a".to_owned()) })
    );
}

/// ts: background chats preserve a visible ownerless foreground guest
#[test]
fn background_chats_preserve_a_visible_ownerless_foreground_guest() {
    let foreground_intent = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let ownerless_fg = ActivationPrevious {
        id: "shared-1",
        visible: true,
        floating: false,
        presentation_chat_id: None,
        presented_by_chat_id: Some("chat-a"),
    };

    let bg_open = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-b", presentation_chat_id: Some("chat-b") },
        previous: Some(ownerless_fg.clone()),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: foreground_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(bg_open.preserve_foreground);
    assert!(!bg_open.hide_previous);
    assert_eq!(
        bg_open.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-b".to_owned(), tab_id: "tab-b".to_owned() })
    );

    let unattributed_open = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-b", presentation_chat_id: Some("chat-b") },
        previous: Some(ActivationPrevious {
            id: "shared-1",
            visible: true,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: None,
        }),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: None,
        preserve_foreground: true,
    });
    assert!(unattributed_open.preserve_foreground);
    assert!(!unattributed_open.hide_previous);

    let fg_open = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-a", presentation_chat_id: Some("chat-a") },
        previous: Some(ownerless_fg.clone()),
        initiating_chat_id: Some("chat-a"),
        explicit_initiator: false,
        foreground_intent: foreground_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(!fg_open.preserve_foreground);
    assert!(fg_open.hide_previous);

    let switched_intent = advance_browser_presentation_intent(foreground_intent.as_ref(), Some(2), Some("chat-b"));
    let after_switch = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-b", presentation_chat_id: Some("chat-b") },
        previous: Some(ownerless_fg),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: switched_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(!after_switch.preserve_foreground);
    assert!(after_switch.hide_previous);
}

/// ts: reusing an ownerless page in the background preserves foreground guest and routes reveal to initiating chat
#[test]
fn reusing_an_ownerless_page_in_the_background_preserves_foreground_guest_and_routes_reveal_to_initiating_chat() {
    let tabs = vec![
        SimTab {
            id: "tab-a".to_owned(),
            url: "http://localhost:3000/a".to_owned(),
            presentation_chat_id: Some("chat-a".to_owned()),
            presented_by_chat_id: None,
            visible: true,
            floating: false,
        },
        SimTab {
            id: "shared-docs".to_owned(),
            url: "http://localhost:3000/docs".to_owned(),
            presentation_chat_id: None,
            presented_by_chat_id: None,
            visible: false,
            floating: false,
        },
        SimTab {
            id: "tab-b".to_owned(),
            url: "http://localhost:3000/b".to_owned(),
            presentation_chat_id: Some("chat-b".to_owned()),
            presented_by_chat_id: None,
            visible: false,
            floating: false,
        },
    ];

    let reused = find_reusable_browser_tab(&tabs, "http://localhost:3000/docs", Some("chat-b"), same_browser_page)
        .expect("reusable tab");
    assert_eq!(reused.id, "shared-docs");
    assert!(reused.presentation_chat_id.is_none());

    let fg_intent = BrowserPresentationIntent { sequence: 1, chat_id: Some("chat-a".to_owned()) };
    let plan = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: &reused.id, presentation_chat_id: reused.presentation_chat_id.as_deref() },
        previous: Some(ActivationPrevious {
            id: "tab-a",
            visible: true,
            floating: false,
            presentation_chat_id: Some("chat-a"),
            presented_by_chat_id: None,
        }),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: Some(&fg_intent),
        preserve_foreground: true,
    });
    assert!(plan.preserve_foreground);
    assert!(!plan.hide_previous);
    assert_eq!(
        plan.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-b".to_owned(), tab_id: "shared-docs".to_owned() })
    );
    assert_eq!(resolve_browser_show_chat_id(Some("chat-b"), reused.presentation_chat_id.as_deref()), Some("chat-b"));

    let mut state = BrowserState::empty("ws");
    state.active_tab_id = Some("tab-a".to_owned());
    let mut selected = BTreeMap::new();
    selected.insert("chat-b".to_owned(), "shared-docs".to_owned());
    state.selected_tab_id_by_chat = Some(selected);
    state.tabs = vec![
        stub_tab("tab-a", Some("chat-a"), Some(true)),
        stub_tab("shared-docs", None, None),
        stub_tab("tab-b", Some("chat-b"), Some(false)),
    ];
    assert_eq!(chat_browser_state(&state, Some("chat-a")).active_tab_id.as_deref(), Some("tab-a"));
    assert_eq!(chat_browser_state(&state, Some("chat-b")).active_tab_id.as_deref(), Some("shared-docs"));
    assert_eq!(prune_remembered_browser_tab(state.selected_tab_id_by_chat.as_ref(), "shared-docs"), None);
}

/// ts: newer foreground intent overrides A-owned visible tab until B restores
#[test]
fn newer_foreground_intent_overrides_a_owned_visible_tab_until_b_restores() {
    let mut tabs = vec![
        SimTab {
            id: "tab-a1".to_owned(),
            url: "http://localhost:3000/a1".to_owned(),
            presentation_chat_id: Some("chat-a".to_owned()),
            presented_by_chat_id: Some("chat-a".to_owned()),
            visible: true,
            floating: false,
        },
        SimTab {
            id: "tab-a2".to_owned(),
            url: "http://localhost:3000/a2".to_owned(),
            presentation_chat_id: Some("chat-a".to_owned()),
            presented_by_chat_id: None,
            visible: false,
            floating: false,
        },
        SimTab {
            id: "tab-a3".to_owned(),
            url: "http://localhost:3000/a3".to_owned(),
            presentation_chat_id: Some("chat-a".to_owned()),
            presented_by_chat_id: None,
            visible: false,
            floating: false,
        },
        SimTab {
            id: "tab-b".to_owned(),
            url: "http://localhost:3000/b".to_owned(),
            presentation_chat_id: Some("chat-b".to_owned()),
            presented_by_chat_id: None,
            visible: false,
            floating: false,
        },
    ];
    let mut active_tab_id: Option<String> = Some("tab-a1".to_owned());
    let mut selected: BTreeMap<String, String> =
        BTreeMap::from([("chat-a".to_owned(), "tab-a1".to_owned()), ("chat-b".to_owned(), "tab-b".to_owned())]);
    let foreground_intent = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let foreground_intent = advance_browser_presentation_intent(foreground_intent.as_ref(), Some(2), Some("chat-b"));

    let apply = |tabs: &mut [SimTab],
                 active: &mut Option<String>,
                 sel: &mut BTreeMap<String, String>,
                 target_id: &str,
                 preserve: bool,
                 init_chat: Option<&str>| {
        let target_chat = tabs.iter().find(|t| t.id == target_id).unwrap().presentation_chat_id.clone();
        let prev_idx = active.as_ref().and_then(|aid| tabs.iter().position(|t| t.id == *aid));
        let prev = prev_idx.map(|i| ActivationPrevious {
            id: &tabs[i].id,
            visible: tabs[i].visible,
            floating: tabs[i].floating,
            presentation_chat_id: tabs[i].presentation_chat_id.as_deref(),
            presented_by_chat_id: tabs[i].presented_by_chat_id.as_deref(),
        });
        let plan = plan_browser_tab_activation(&TabActivationParams {
            target: ActivationTarget { id: target_id, presentation_chat_id: target_chat.as_deref() },
            previous: prev,
            initiating_chat_id: init_chat,
            explicit_initiator: false,
            foreground_intent: foreground_intent.as_ref(),
            preserve_foreground: preserve,
        });
        if let Some(ref rem) = plan.remember_chat_selection {
            sel.insert(rem.chat_id.clone(), rem.tab_id.clone());
        }
        if !plan.preserve_foreground {
            if let Some(i) = prev_idx
                && tabs[i].id != target_id
                && plan.hide_previous
            {
                tabs[i].visible = false;
                tabs[i].presented_by_chat_id = None;
            }
            *active = Some(target_id.to_owned());
        }
        plan
    };

    let select_plan = apply(&mut tabs, &mut active_tab_id, &mut selected, "tab-a2", true, Some("chat-a"));
    assert!(select_plan.preserve_foreground);
    assert!(!select_plan.hide_previous);
    assert_eq!(active_tab_id.as_deref(), Some("tab-a1"));
    assert!(tabs[0].visible);
    assert_eq!(selected.get("chat-a").map(String::as_str), Some("tab-a2"));

    let reused =
        find_reusable_browser_tab(&tabs, "http://localhost:3000/a3", Some("chat-a"), same_browser_page).unwrap();
    let reused_id = reused.id.clone();
    let reused_chat = reused.presentation_chat_id.clone();
    assert_eq!(reused_id, "tab-a3");
    let open_link_plan = apply(&mut tabs, &mut active_tab_id, &mut selected, &reused_id, true, Some("chat-a"));
    assert!(open_link_plan.preserve_foreground);
    assert!(!open_link_plan.hide_previous);
    assert_eq!(active_tab_id.as_deref(), Some("tab-a1"));
    assert!(tabs[0].visible);
    assert_eq!(selected.get("chat-a").map(String::as_str), Some("tab-a3"));
    assert_eq!(resolve_browser_show_chat_id(Some("chat-a"), reused_chat.as_deref()), Some("chat-a"));

    tabs[0].visible = false;
    let hidden_handoff = apply(&mut tabs, &mut active_tab_id, &mut selected, "tab-a2", true, Some("chat-a"));
    assert!(hidden_handoff.preserve_foreground);
    assert_eq!(active_tab_id.as_deref(), Some("tab-a1"));
    tabs[0].visible = true;

    assert!(can_admit_restore_selection(&RestoreSelectionCheck {
        active_tab_id: active_tab_id.as_deref(),
        previous_tab_id: Some("tab-a1"),
        target_presentation_chat_id: Some("chat-b"),
        context_presentation_chat_id: Some("chat-b"),
        intent: Some(2),
        current_intent: foreground_intent.as_ref(),
    }));
    let restore_plan = apply(&mut tabs, &mut active_tab_id, &mut selected, "tab-b", false, Some("chat-b"));
    assert!(!restore_plan.preserve_foreground);
    assert!(restore_plan.hide_previous);
    assert!(!restore_plan.transfer_floating);
    assert_eq!(active_tab_id.as_deref(), Some("tab-b"));
    assert!(!tabs[0].visible);

    let floating_takeover = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-b", presentation_chat_id: Some("chat-b") },
        previous: Some(ActivationPrevious {
            id: "tab-a1",
            visible: true,
            floating: true,
            presentation_chat_id: Some("chat-a"),
            presented_by_chat_id: Some("chat-a"),
        }),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: foreground_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(!floating_takeover.preserve_foreground);
    assert!(!floating_takeover.transfer_floating);
    assert!(floating_takeover.hide_previous);
}

/// ts: no-chat foreground intent overrides stale ownership and presentation attribution
#[test]
fn no_chat_foreground_intent_overrides_stale_ownership_and_presentation_attribution() {
    let initial = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let no_chat = advance_browser_presentation_intent(initial.as_ref(), Some(2), None);
    assert_eq!(no_chat, Some(BrowserPresentationIntent { sequence: 2, chat_id: None }));

    let owned_prev = ActivationPrevious {
        id: "tab-a1",
        visible: true,
        floating: false,
        presentation_chat_id: Some("chat-a"),
        presented_by_chat_id: Some("chat-a"),
    };
    let bg_select = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-a2", presentation_chat_id: Some("chat-a") },
        previous: Some(owned_prev.clone()),
        initiating_chat_id: Some("chat-a"),
        explicit_initiator: false,
        foreground_intent: no_chat.as_ref(),
        preserve_foreground: true,
    });
    assert!(bg_select.preserve_foreground);
    assert!(!bg_select.hide_previous);
    assert_eq!(
        bg_select.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-a".to_owned(), tab_id: "tab-a2".to_owned() })
    );

    let bg_over_ownerless = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-a2", presentation_chat_id: Some("chat-a") },
        previous: Some(ActivationPrevious {
            id: "shared-1",
            visible: true,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: Some("chat-a"),
        }),
        initiating_chat_id: Some("chat-a"),
        explicit_initiator: false,
        foreground_intent: no_chat.as_ref(),
        preserve_foreground: true,
    });
    assert!(bg_over_ownerless.preserve_foreground);
    assert!(!bg_over_ownerless.hide_previous);

    let no_chat_open = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "shared-2", presentation_chat_id: None },
        previous: Some(owned_prev),
        initiating_chat_id: None,
        explicit_initiator: false,
        foreground_intent: no_chat.as_ref(),
        preserve_foreground: true,
    });
    assert!(!no_chat_open.preserve_foreground);
    assert!(no_chat_open.hide_previous);
    assert!(no_chat_open.remember_chat_selection.is_none());
}

/// ts: ownerless foreground open updates the foreground chat's remembered tab without reverting to an earlier page
#[test]
fn ownerless_foreground_open_updates_the_foreground_chats_remembered_tab_without_reverting_to_an_earlier_page() {
    let fg_intent = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let mut selected =
        BTreeMap::from([("chat-a".to_owned(), "shared-html".to_owned()), ("chat-b".to_owned(), "tab-b".to_owned())]);
    let open_pdf = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "shared-pdf", presentation_chat_id: None },
        previous: Some(ActivationPrevious {
            id: "shared-html",
            visible: true,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: Some("chat-a"),
        }),
        initiating_chat_id: None,
        explicit_initiator: false,
        foreground_intent: fg_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(!open_pdf.preserve_foreground);
    assert!(open_pdf.hide_previous);
    assert_eq!(
        open_pdf.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-a".to_owned(), tab_id: "shared-pdf".to_owned() })
    );
    if let Some(rem) = open_pdf.remember_chat_selection {
        selected.insert(rem.chat_id, rem.tab_id);
    }

    let mut state = BrowserState::empty("ws");
    state.active_tab_id = Some("shared-pdf".to_owned());
    state.selected_tab_id_by_chat = Some(selected);
    state.tabs = vec![
        stub_tab("shared-html", None, None),
        stub_tab("shared-pdf", None, None),
        stub_tab("tab-b", Some("chat-b"), Some(true)),
    ];
    assert_eq!(chat_browser_state(&state, Some("chat-a")).active_tab_id.as_deref(), Some("shared-pdf"));
    assert_eq!(chat_browser_state(&state, Some("chat-b")).active_tab_id.as_deref(), Some("tab-b"));
}

/// ts: ownerless popup from A's still-presented shared tab preserves B's pending foreground handoff
#[test]
fn ownerless_popup_from_as_still_presented_shared_tab_preserves_bs_pending_foreground_handoff() {
    let mut source_visible = true;
    let mut source_presented_by: Option<&str> = Some("chat-a");
    let mut active_tab_id = "shared-a";
    let mut selected =
        BTreeMap::from([("chat-a".to_owned(), "shared-a".to_owned()), ("chat-b".to_owned(), "tab-b".to_owned())]);
    let fg = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let fg = advance_browser_presentation_intent(fg.as_ref(), Some(2), Some("chat-b"));

    let popup = resolve_browser_popup_presentation(None, source_presented_by);
    assert!(popup.presentation_chat_id.is_none());
    assert_eq!(popup.initiating_chat_id.as_deref(), Some("chat-a"));
    assert!(popup.explicit_initiator);

    let popup_plan = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "shared-popup", presentation_chat_id: popup.presentation_chat_id.as_deref() },
        previous: Some(ActivationPrevious {
            id: active_tab_id,
            visible: source_visible,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: source_presented_by,
        }),
        initiating_chat_id: popup.initiating_chat_id.as_deref(),
        explicit_initiator: popup.explicit_initiator,
        foreground_intent: fg.as_ref(),
        preserve_foreground: true,
    });
    assert!(popup_plan.preserve_foreground);
    assert!(!popup_plan.hide_previous);
    assert_eq!(
        popup_plan.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-a".to_owned(), tab_id: "shared-popup".to_owned() })
    );
    assert_eq!(
        resolve_browser_show_chat_id(popup.initiating_chat_id.as_deref(), popup.presentation_chat_id.as_deref()),
        Some("chat-a")
    );
    if let Some(rem) = popup_plan.remember_chat_selection {
        selected.insert(rem.chat_id, rem.tab_id);
    }
    assert_eq!(active_tab_id, "shared-a");
    assert!(source_visible);
    assert_eq!(selected.get("chat-b").map(String::as_str), Some("tab-b"));
    assert_eq!(selected.get("chat-a").map(String::as_str), Some("shared-popup"));

    assert!(can_admit_restore_selection(&RestoreSelectionCheck {
        active_tab_id: Some(active_tab_id),
        previous_tab_id: Some("shared-a"),
        target_presentation_chat_id: Some("chat-b"),
        context_presentation_chat_id: Some("chat-b"),
        intent: Some(2),
        current_intent: fg.as_ref(),
    }));
    let restore_plan = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget { id: "tab-b", presentation_chat_id: Some("chat-b") },
        previous: Some(ActivationPrevious {
            id: "shared-a",
            visible: source_visible,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: source_presented_by,
        }),
        initiating_chat_id: Some("chat-b"),
        explicit_initiator: false,
        foreground_intent: fg.as_ref(),
        preserve_foreground: false,
    });
    assert!(!restore_plan.preserve_foreground);
    assert!(restore_plan.hide_previous);
    source_visible = false;
    source_presented_by = None;
    let _ = (source_visible, source_presented_by);
    active_tab_id = "tab-b";

    let mut state = BrowserState::empty("ws");
    state.active_tab_id = Some(active_tab_id.to_owned());
    state.selected_tab_id_by_chat = Some(selected);
    state.tabs = vec![
        stub_tab("shared-a", None, None),
        stub_tab("tab-b", Some("chat-b"), Some(true)),
        stub_tab("shared-popup", None, None),
    ];
    assert_eq!(chat_browser_state(&state, Some("chat-b")).active_tab_id.as_deref(), Some("tab-b"));
    assert_eq!(chat_browser_state(&state, Some("chat-a")).active_tab_id.as_deref(), Some("shared-popup"));
}

/// ts: ownerless popup activates in foreground when its presenting chat is still foreground, and preserves B when opened from an unattributed page
#[test]
fn ownerless_popup_activates_in_foreground_when_its_presenting_chat_is_still_foreground_and_preserves_b_when_opened_from_an_unattributed_page()
 {
    let chat_a_intent = advance_browser_presentation_intent(None, Some(1), Some("chat-a"));
    let fg_popup = resolve_browser_popup_presentation(None, Some("chat-a"));
    let fg_plan = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget {
            id: "shared-popup-a",
            presentation_chat_id: fg_popup.presentation_chat_id.as_deref(),
        },
        previous: Some(ActivationPrevious {
            id: "shared-a",
            visible: true,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: Some("chat-a"),
        }),
        initiating_chat_id: fg_popup.initiating_chat_id.as_deref(),
        explicit_initiator: fg_popup.explicit_initiator,
        foreground_intent: chat_a_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(fg_popup.presentation_chat_id.is_none());
    assert!(!fg_plan.preserve_foreground);
    assert!(fg_plan.hide_previous);
    assert_eq!(
        fg_plan.remember_chat_selection,
        Some(RememberedChatSelection { chat_id: "chat-a".to_owned(), tab_id: "shared-popup-a".to_owned() })
    );

    let chat_b_intent = advance_browser_presentation_intent(chat_a_intent.as_ref(), Some(2), Some("chat-b"));
    let unattr_popup = resolve_browser_popup_presentation(None, None);
    let unattr_plan = plan_browser_tab_activation(&TabActivationParams {
        target: ActivationTarget {
            id: "shared-popup-unattributed",
            presentation_chat_id: unattr_popup.presentation_chat_id.as_deref(),
        },
        previous: Some(ActivationPrevious {
            id: "shared-draft",
            visible: true,
            floating: false,
            presentation_chat_id: None,
            presented_by_chat_id: None,
        }),
        initiating_chat_id: unattr_popup.initiating_chat_id.as_deref(),
        explicit_initiator: unattr_popup.explicit_initiator,
        foreground_intent: chat_b_intent.as_ref(),
        preserve_foreground: true,
    });
    assert!(unattr_plan.preserve_foreground);
    assert!(!unattr_plan.hide_previous);
    assert!(unattr_plan.remember_chat_selection.is_none());
}
