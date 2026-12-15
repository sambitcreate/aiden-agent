//! port-of: renderer/components/live-guard.test.tsx
//!
//! React carries a region's guard into its portals through context; Rune hosts pass it to
//! [`live_guard_portal`]. The last two cases use stand-in markup: the Bot access card is not
//! ported yet and the device erase section lives in another crate, so they prove the guard
//! helpers hold for that layout and not that those views use them.

use std::rc::Rc;
use std::sync::Arc;

use aiden_feature_live::live_guard::{
    LiveGuard, effective_guard, live_guard_portal, live_guard_region, picked_answers_confirmation,
};
use aiden_feature_live::live_ribbon::{LiveRibbonAction, LiveRibbonState, live_ribbon, ribbon_view};
use aiden_live::live_activity::LiveActivity;
use aiden_rune_test::Harness;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    AlertFrame, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog, menu, popover,
};
use aiden_ui::motion::Motion;
use rune::{Cx, El, Tx, col, row};

use crate::{guard_of_key, has_text, test_look};

struct App;

fn pick_pages(p: &aiden_ui::Pal, t: &aiden_ui::Type) -> (El, El, El) {
    let motion = Motion::new(false);
    let menu_entry = vec![MenuEntry::Item(MenuItem::new("always", "Always in this workspace"))];
    let guarded_menu = menu::<App>(
        "allow-menu",
        "allow-trigger",
        &menu_entry,
        None,
        MenuHandlers {
            select: Rc::new(|_s: &mut App, _id: &str, _tx: &mut Tx| {}),
            highlight: Rc::new(|_s: &mut App, _row| {}),
            dismiss: Box::new(|_s: &mut App, _tx: &mut Tx| {}),
        },
        &motion,
        p,
        t,
    );
    let alert_state = DialogState::new();
    let footer = row()
        .gap(8.0)
        .child(Button::<App>::new("turn-on-confirm", "Turn on").variant(Variant::Accent).size(Size::Small).build(p, t));
    let alert = alert_dialog::<App>(
        AlertFrame {
            key: "turn-on-dialog",
            title: "Turn on Computer Use?",
            description: None,
            layer: DialogLayer::Modal,
            viewport: (900.0, 700.0),
        },
        &alert_state,
        None,
        footer,
        |_s: &mut App, _tx: &mut Tx| {},
        &motion,
        p,
        t,
    );
    let popover_body = col().child(
        Button::<App>::new("sign-out", "Sign out everywhere").variant(Variant::Muted).size(Size::Small).build(p, t),
    );
    let pop = popover::<App>(
        "signin-popover",
        "signin-options",
        popover_body,
        4.0,
        |_s: &mut App, _tx: &mut Tx| {},
        &motion,
        p,
    );
    (guarded_menu, alert, pop)
}

/// ts: a guarded region's menu, dialog and popover carry its guard through the portal
#[test]
fn a_guarded_regions_menu_dialog_and_popover_carry_its_guard_through_the_portal() {
    // A "you" region and its guarded menu portal as siblings: the menu item is portaled out of
    // the region, so its own guard marker is what main's app control finds.
    fn you_menu_view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let (menu, _, _) = pick_pages(&p, &t);
        let region = live_guard_region(
            col().key("you-region").size(260.0, 80.0).child(
                Button::<App>::new("allow-trigger", "More ways to allow")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(&p, &t),
            ),
            None,
            LiveGuard::You,
        );
        col().key("root").w(900.0).h(700.0).gap(8.0).child(region).child(live_guard_portal(
            menu,
            Some(LiveGuard::You),
            None,
        ))
    }
    let h = Harness::mount(App, you_menu_view, (900.0, 700.0), true);
    let item = h.by_key("allow-menu-always").expect("the guarded menu item");
    assert!(!item.info.path.contains("you-region/"), "the menu item is portaled out of its region");
    assert_eq!(guard_of_key(&h, "allow-menu-always"), Some(LiveGuard::You));

    // The guarded alert dialog (portaled out of the region) keeps the region's guard.
    fn you_dialog_view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let (_, alert, _) = pick_pages(&p, &t);
        let region = live_guard_region(col().key("you-dialog-region").size(260.0, 80.0), None, LiveGuard::You);
        col().key("root").w(900.0).h(700.0).child(region).child(live_guard_portal(alert, Some(LiveGuard::You), None))
    }
    let dialog = Harness::mount(App, you_dialog_view, (900.0, 700.0), true);
    assert!(!dialog.by_key("turn-on-confirm").unwrap().info.path.contains("you-dialog-region/"));
    assert_eq!(guard_of_key(&dialog, "turn-on-confirm"), Some(LiveGuard::You));

    // The confirm region's popover carries "confirm".
    fn confirm_popover_view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let (_, _, pop) = pick_pages(&p, &t);
        let region = live_guard_region(
            col().key("confirm-region").size(260.0, 80.0).child(
                Button::<App>::new("signin-options", "Sign-in options")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(&p, &t),
            ),
            None,
            LiveGuard::Confirm,
        );
        col().key("root").w(900.0).h(700.0).gap(8.0).child(region).child(live_guard_portal(
            pop,
            Some(LiveGuard::Confirm),
            None,
        ))
    }
    let confirm = Harness::mount(App, confirm_popover_view, (900.0, 700.0), true);
    assert_eq!(guard_of_key(&confirm, "sign-out"), Some(LiveGuard::Confirm));

    // An unguarded menu stays usable.
    fn plain_menu_view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let motion = Motion::new(false);
        let entries = vec![MenuEntry::Item(MenuItem::new("rename", "Rename"))];
        let plain = menu::<App>(
            "chat-menu",
            "more-trigger",
            &entries,
            None,
            MenuHandlers {
                select: Rc::new(|_s: &mut App, _id: &str, _tx: &mut Tx| {}),
                highlight: Rc::new(|_s: &mut App, _row| {}),
                dismiss: Box::new(|_s: &mut App, _tx: &mut Tx| {}),
            },
            &motion,
            &p,
            &t,
        );
        col()
            .key("root")
            .w(900.0)
            .h(700.0)
            .child(
                Button::<App>::new("more-trigger", "Chat options")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(&p, &t),
            )
            .child(plain)
    }
    let plain = Harness::mount(App, plain_menu_view, (900.0, 700.0), true);
    assert_eq!(guard_of_key(&plain, "chat-menu-rename"), None, "unguarded menus stay usable");
}

/// ts: an inner confirm region never weakens an outer you region
#[test]
fn an_inner_confirm_region_never_weakens_an_outer_you_region() {
    fn view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let motion = Motion::new(false);
        let body = col().child(
            Button::<App>::new("remove-device", "Remove device")
                .variant(Variant::Muted)
                .size(Size::Small)
                .build(&p, &t),
        );
        let pop = popover::<App>(
            "options-popover",
            "options-trigger",
            body,
            4.0,
            |_s: &mut App, _tx: &mut Tx| {},
            &motion,
            &p,
        );
        // Outer "you" context around an inner "confirm" region: the effective guard is "you".
        let inner = live_guard_region(
            col().key("inner-confirm").size(240.0, 80.0).child(
                Button::<App>::new("options-trigger", "Options")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(&p, &t),
            ),
            Some(LiveGuard::You),
            LiveGuard::Confirm,
        );
        let outer =
            live_guard_region(col().key("outer-you").w(900.0).h(700.0).gap(8.0).child(inner), None, LiveGuard::You);
        let portal_guard = effective_guard(Some(LiveGuard::You), Some(LiveGuard::Confirm));
        assert_eq!(portal_guard, Some(LiveGuard::You));
        outer.child(live_guard_portal(pop, portal_guard, None))
    }
    let h = Harness::mount(App, view, (900.0, 700.0), true);
    assert_eq!(guard_of_key(&h, "remove-device"), Some(LiveGuard::You));
}

/// ts: a menu that marks itself the user's stays so inside a confirm region
#[test]
fn a_menu_that_marks_itself_the_users_stays_so_inside_a_confirm_region() {
    fn view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let motion = Motion::new(false);
        let entries = vec![MenuEntry::Item(MenuItem::new("voice", "Voice"))];
        let menu_el = menu::<App>(
            "more-menu",
            "more-trigger",
            &entries,
            None,
            MenuHandlers {
                select: Rc::new(|_s: &mut App, _id: &str, _tx: &mut Tx| {}),
                highlight: Rc::new(|_s: &mut App, _row| {}),
                dismiss: Box::new(|_s: &mut App, _tx: &mut Tx| {}),
            },
            &motion,
            &p,
            &t,
        );
        let region = live_guard_region(
            col().key("confirm-region").w(900.0).h(700.0).gap(8.0).child(
                Button::<App>::new("more-trigger", "More").variant(Variant::Muted).size(Size::Small).build(&p, &t),
            ),
            None,
            LiveGuard::Confirm,
        );
        // The menu content marks itself the user's (`data-live-guard="you"`).
        region.child(live_guard_portal(menu_el, Some(LiveGuard::Confirm), Some(LiveGuard::UserOwned)))
    }
    let h = Harness::mount(App, view, (900.0, 700.0), true);
    assert_eq!(guard_of_key(&h, "more-menu-voice"), Some(LiveGuard::You));
}

struct RibbonApp {
    state: LiveRibbonState,
    activity: Option<LiveActivity>,
}

fn ribbon_view_fn(s: &RibbonApp, _cx: &mut Cx<RibbonApp>) -> El {
    let (p, t) = test_look();
    let view = ribbon_view(s.state.clone(), s.activity.clone());
    live_ribbon(&view, |_s: &mut RibbonApp, _a: LiveRibbonAction| {}, &p, &t)
}

/// ts: the Live ribbon's Take over, Confirm and Cancel are the user's alone by main's own rule
#[test]
fn the_live_ribbons_take_over_confirm_and_cancel_are_the_users_alone_by_mains_own_rule() {
    let acting = Harness::mount(
        RibbonApp {
            state: LiveRibbonState { listening: true, ..Default::default() },
            activity: Some(LiveActivity::Acting {
                label: "Pressing “Settings”".to_owned(),
                take_over: Arc::new(|| {}),
            }),
        },
        ribbon_view_fn,
        (800.0, 400.0),
        true,
    );
    assert!(has_text(&acting, "Take over"));
    assert_eq!(guard_of_key(&acting, "live-ribbon-take-over"), Some(LiveGuard::You));

    let confirm = Harness::mount(
        RibbonApp {
            state: LiveRibbonState { listening: true, ..Default::default() },
            activity: Some(LiveActivity::Confirm {
                id: "c1".to_owned(),
                label: "Delete chat".to_owned(),
                confirm: Arc::new(|| {}),
                cancel: Arc::new(|| {}),
            }),
        },
        ribbon_view_fn,
        (800.0, 400.0),
        true,
    );
    assert!(has_text(&confirm, "Confirm"));
    assert!(has_text(&confirm, "Cancel"));
    for key in ["live-ribbon-confirm-yes", "live-ribbon-confirm-no"] {
        assert_eq!(guard_of_key(&confirm, key), Some(LiveGuard::You), "{key}");
    }
}

/// ts: the user's input on the ribbon's Confirm or Cancel answers the question; any other control is a take-over
#[test]
fn the_users_input_on_the_ribbons_confirm_or_cancel_answers_the_question_any_other_control_is_a_take_over() {
    struct ConfirmApp;
    fn view(_: &ConfirmApp, _cx: &mut Cx<ConfirmApp>) -> El {
        let (p, t) = test_look();
        let view = ribbon_view(
            LiveRibbonState { listening: true, ..Default::default() },
            Some(LiveActivity::Confirm {
                id: "c1".to_owned(),
                label: "Delete chat".to_owned(),
                confirm: Arc::new(|| {}),
                cancel: Arc::new(|| {}),
            }),
        );
        col()
            .key("confirm-root")
            .w(900.0)
            .h(600.0)
            .gap(8.0)
            .child(live_ribbon(&view, |_s: &mut ConfirmApp, _a: LiveRibbonAction| {}, &p, &t))
            .child(
                Button::<ConfirmApp>::new("delete-button", "Delete")
                    .variant(Variant::Destructive)
                    .size(Size::Small)
                    .build(&p, &t),
            )
    }
    let h = Harness::mount(ConfirmApp, view, (900.0, 600.0), true);
    let picked_at = |key: &str| {
        let node = h.by_key(key).expect(key);
        let (x, y) = node.center();
        h.rt.element_at(x, y).expect("a hit")
    };
    for key in ["live-ribbon-confirm-yes", "live-ribbon-confirm-no"] {
        let picked = picked_at(key);
        assert!(picked_answers_confirmation(&picked), "{key}");
    }
    assert!(!picked_answers_confirmation(&picked_at("delete-button")), "the guarded control itself");
    let others: Vec<_> = h
        .all_by_role("button")
        .into_iter()
        .filter(|node| !matches!(node.name(), Some("Confirm" | "Cancel")) && h.hittable(node))
        .collect();
    assert!(others.iter().any(|node| node.name() == Some("Delete")));
    for other in &others {
        let (x, y) = other.center();
        let picked = h.rt.element_at(x, y).expect("a hit");
        assert!(!picked_answers_confirmation(&picked), "{:?}", other.name());
    }
    // A point with no control under it.
    assert!(h.rt.element_at(880.0, 580.0).is_none_or(|picked| !picked_answers_confirmation(&picked)));
}

/// ts: a Bot's access card is the user's to answer, including Deny and the menu that holds Always for this folder
#[test]
fn a_bots_access_card_is_the_users_to_answer_including_deny_and_the_menu_that_holds_always_for_this_folder() {
    fn view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let motion = Motion::new(false);
        let entries = vec![MenuEntry::Item(MenuItem::new("always", "Always for this folder"))];
        let menu_el = live_guard_portal(
            menu::<App>(
                "allow-more-menu",
                "more-ways-to-allow",
                &entries,
                None,
                MenuHandlers {
                    select: Rc::new(|_s: &mut App, _id: &str, _tx: &mut Tx| {}),
                    highlight: Rc::new(|_s: &mut App, _row| {}),
                    dismiss: Box::new(|_s: &mut App, _tx: &mut Tx| {}),
                },
                &motion,
                &p,
                &t,
            ),
            Some(LiveGuard::You),
            None,
        );
        let card = live_guard_region(
            col().key("access-request-card").w(900.0).h(600.0).gap(8.0).child(
                row()
                    .gap(8.0)
                    .child(
                        Button::<App>::new("access-deny", "Deny")
                            .variant(Variant::Filled)
                            .size(Size::Medium)
                            .build(&p, &t),
                    )
                    .child(
                        Button::<App>::new("access-allow-once", "Allow once")
                            .variant(Variant::Accent)
                            .size(Size::Medium)
                            .build(&p, &t),
                    )
                    .child(
                        Button::<App>::new("more-ways-to-allow", "More ways to allow")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .build(&p, &t),
                    ),
            ),
            None,
            LiveGuard::You,
        );
        card.child(menu_el)
    }
    let h = Harness::mount(App, view, (900.0, 600.0), true);
    for key in ["access-deny", "access-allow-once", "more-ways-to-allow"] {
        assert_eq!(guard_of_key(&h, key), Some(LiveGuard::You), "{key}");
    }
    assert_eq!(guard_of_key(&h, "allow-more-menu-always"), Some(LiveGuard::You));
}

/// ts: erasing a simulator is the user's, in the panel and in the confirmation it opens
#[test]
fn erasing_a_simulator_is_the_users_in_the_panel_and_in_the_confirmation_it_opens() {
    fn view(_: &App, _cx: &mut Cx<App>) -> El {
        let (p, t) = test_look();
        let motion = Motion::new(false);
        let alert_state = DialogState::new();
        let footer = row().gap(8.0).child(
            Button::<App>::new("erase-confirm", "Erase").variant(Variant::Destructive).size(Size::Medium).build(&p, &t),
        );
        let dialog = alert_dialog::<App>(
            AlertFrame {
                key: "erase-dialog",
                title: "Erase this simulator?",
                description: Some("This cannot be undone."),
                layer: DialogLayer::Modal,
                viewport: (900.0, 600.0),
            },
            &alert_state,
            None,
            footer,
            |_s: &mut App, _tx: &mut Tx| {},
            &motion,
            &p,
            &t,
        );
        let panel = live_guard_region(
            col().key("device-panel").w(900.0).h(600.0).gap(8.0).child(
                Button::<App>::new("erase-open", "Erase all content and settings…")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(&p, &t),
            ),
            None,
            LiveGuard::You,
        );
        panel.child(live_guard_portal(dialog, Some(LiveGuard::You), None))
    }
    let h = Harness::mount(App, view, (900.0, 600.0), true);
    assert_eq!(guard_of_key(&h, "erase-open"), Some(LiveGuard::You));
    assert_eq!(guard_of_key(&h, "erase-confirm"), Some(LiveGuard::You));
}
