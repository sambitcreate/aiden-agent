//! port-of: renderer/components/chat-row-context.test.tsx

use std::rc::Rc;

use aiden_shell::chat_row::{chat_row_context, list_item, pull_request_ink};
use aiden_shell::look::Look;
use aiden_shell_core::sidebar::{PullRequestChecksState, PullRequestState, SidebarRowPullRequest};
use aiden_ui::pal::Tone;
use aiden_ui::platform::Host;
use rune::row;

use crate::support::{Piece, a11y_names, a11y_roles, mount_el};

fn look() -> Look {
    Look::new(false, Host::MacOs, false, true)
}

fn pull_request() -> SidebarRowPullRequest {
    SidebarRowPullRequest {
        number: 42,
        url: "https://github.com/owner/repo/pull/42".into(),
        title: Some("Tighten sidebar rows".into()),
        state: PullRequestState::Open,
        is_draft: false,
        checks_state: Some(PullRequestChecksState::Failing),
    }
}

/// ts: a chat outside a worktree and without a PR renders no context glyphs
#[test]
fn no_worktree_and_no_pr_render_nothing() {
    assert!(chat_row_context("row", None, None, &look()).is_none());
}

/// ts: worktree then PR glyphs expose one accessible name each and hide their icons
#[test]
fn worktree_then_pr_expose_one_name_each() {
    let (el, labels) = chat_row_context("row", Some("aiden/sidebar"), Some(&pull_request()), &look()).unwrap();
    let expected = ["Worktree on aiden/sidebar", "Pull request #42, open, checks failing"];
    assert_eq!(labels, expected);
    let mut h = mount_el(el);
    assert_eq!(a11y_names(&h, "row-context"), expected);
    // Two images and nothing else exposed: the icons are hidden.
    assert_eq!(a11y_roles(&h, "row-context").iter().filter(|r| *r == "image").count(), 2);
    assert_eq!(a11y_roles(&h, "row-context").len(), 3, "the group and its two images");
    assert!(h.hover("row-pull-request"));
    h.advance(2000.0);
    let tip = h.rt.help_tooltip().map(|(t, _)| t.to_owned());
    assert_eq!(tip.as_deref(), Some("Pull request #42, open, checks failing\nTighten sidebar rows"));
}

/// ts: glyphs are images, never controls nested inside the row button
#[test]
fn glyphs_are_images_never_nested_controls() {
    let (ctx, _) = chat_row_context("row", Some("aiden/fix"), Some(&pull_request()), &look()).unwrap();
    let item =
        list_item::<Piece>("item", "Fix flaky test", None, false, false, None, false, Rc::new(|_, _| {}), &look());
    let h = mount_el(row().child(item.child(ctx)));
    let roles = a11y_roles(&h, "item");
    assert_eq!(roles.iter().filter(|r| *r == "button").count(), 1, "{roles:?}");
    assert!(!roles.iter().any(|r| r == "link"), "{roles:?}");
}

/// ts: PR tone follows checks while open and is neutral without a check result
#[test]
fn pr_tone_follows_checks_while_open() {
    let look = look();
    let p = &look.p;
    let tone = |f: &dyn Fn(&mut SidebarRowPullRequest)| {
        let mut pr = pull_request();
        f(&mut pr);
        pull_request_ink(&pr, &look)
    };
    assert_eq!(tone(&|pr| pr.checks_state = Some(PullRequestChecksState::Failing)), p.status(Tone::Red).ink);
    assert_eq!(tone(&|pr| pr.checks_state = Some(PullRequestChecksState::Pending)), p.status(Tone::Warning).ink);
    assert_eq!(tone(&|pr| pr.checks_state = Some(PullRequestChecksState::Passing)), p.status(Tone::Green).ink);
    // No checks reported is not the same as checks passing.
    assert_eq!(tone(&|pr| pr.checks_state = None), p.text3);
    assert_eq!(tone(&|pr| pr.state = PullRequestState::Merged), p.text3);
    assert_eq!(
        tone(&|pr| {
            pr.state = PullRequestState::Closed;
            pr.checks_state = Some(PullRequestChecksState::Passing);
        }),
        p.text3
    );
    assert_eq!(tone(&|pr| pr.is_draft = true), p.text3);
}
