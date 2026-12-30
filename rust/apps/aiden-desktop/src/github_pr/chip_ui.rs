//! The composer's Pull requests chip, its popover and Review's pull request footer
//! (`ChatPullRequestsChip`, `ChatPullRequestReviewFooter`, `chat-pull-requests.tsx`).

use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;

use super::*;

/// Opens a GitHub page as the person's link preference says (`openLink`).
pub(super) fn open_link(s: &mut App, url: &str, tx: &mut rune::Tx) {
    let options = aiden_browser::link_opener::OpenLinkOptions::default();
    aiden_feature_transcript::link_open::open_link(s, url, options, tx);
}

/// The composer's Pull requests chip and its popover.
pub fn composer_chip(app: &App, p: &Pal, t: &Type) -> Option<El> {
    if !chip_visible(app) {
        return None;
    }
    let ui = &app.github_pr;
    let chat_id = ui.chat_id.clone()?;
    let labels = chip_labels(ui);
    let mut content = row()
        .items_center()
        .gap(6.0)
        .child(text(labels.text.clone()).font(t.button).color(p.text2).truncate().max_w(224.0));
    if !ui.pending.is_empty() {
        content = content.child(el().size(6.0, 6.0).radius(RADII.pill).fill(p.status(Tone::Warning).ink).a11y_hidden());
    }
    let trigger = Button::<App>::new(PR_CHIP_KEY, labels.text.clone())
        .content(content)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::GIT_PULL_REQUEST)
        .gap(6.0)
        .padding(8.0)
        .tint(p.text2)
        .aria_label(labels.aria_label.clone())
        .on_press(move |s: &mut App, _| {
            let open = !s.github_pr.popover_open;
            s.github_pr.popover_open = open;
            s.github_pr.link_ui.close_menu();
            if open {
                request_refresh(s, &chat_id);
            }
        })
        .build(p, t);
    let trigger = aiden_feature_composer::return_strip_focus::<App>(trigger, chip_visible)
        .drawn_rect_into(ui.chip_rect.get_or_init(|| rune::Live::new([0.0; 4])));
    let mut wrap = el().key("composer-pull-requests-wrap").child(trigger);
    if ui.popover_open {
        wrap = wrap.child(popover(app, p, t));
    }
    let mut strip = row().key("composer-pull-requests").items_center().child(wrap);
    if !ui.chip_announcement.is_empty() {
        strip = strip.child(
            el().key(PR_ANNOUNCEMENT_KEY)
                .role("status")
                .live_region(rune::LiveRegion::Polite)
                .absolute(0.0, 0.0)
                .size(1.0, 1.0)
                .clip_rounded(0.0)
                .child(text(ui.chip_announcement.clone()).font(t.small)),
        );
    }
    Some(strip)
}

fn popover(app: &App, p: &Pal, t: &Type) -> El {
    let ui = &app.github_pr;
    let mut rows: Vec<ChatPullRequestView> = ui.links.clone();
    if let Some(current) = &ui.current
        && !rows.iter().any(|v| same_pull_request_ref(&pr_ref(v), &pr_ref(current)))
    {
        rows.push(current.clone());
    }
    let status = chat_pull_request_list_status(ChatPullRequestListStatusInput {
        rows: rows.len(),
        links_loaded: ui.links_loaded,
        links_failed: ui.links_failed,
    });
    let now = app.now();
    let paused_until = ui.refresh_rate_limited_until.unwrap_or(0).max(ui.current_rate_limited_until.unwrap_or(0));
    let mut body = col().key("chat-pr-popover-body").px(6.0).pb(8.0).max_h(320.0).scroll(rune::ScrollSpec::default());
    for pending in &ui.pending {
        body = body.child(links::pending_row(app, pending, p, t));
    }
    if paused_until > now && status != ChatPullRequestListStatus::Error {
        body = body.child(
            row()
                .role("status")
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(8.0)
                .child(icon(&lucide::CLOCK_3, 14.0).color(p.text2).a11y_hidden())
                .child(
                    text(format!("{}. Showing saved details.", format_github_paused_until(paused_until, now)))
                        .font(t.small)
                        .color(p.text2),
                ),
        );
    }
    if ui.refresh_failed && status != ChatPullRequestListStatus::Error {
        let chat_id = ui.chat_id.clone().unwrap_or_default();
        body = body.child(
            row()
                .role("alert")
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(8.0)
                .child(
                    text("Couldn’t refresh from GitHub. Showing saved details.").font(t.small).color(p.text2).grow(1.0),
                )
                .child(
                    Button::<App>::new("chat-pr-refresh-retry", "Try again")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |s: &mut App, _| request_refresh(s, &chat_id))
                        .build(p, t),
                ),
        );
    }
    match status {
        ChatPullRequestListStatus::Loading => {
            body = body.child(
                col()
                    .role("status")
                    .label("Loading pull requests")
                    .gap(6.0)
                    .px(8.0)
                    .py(12.0)
                    .child(pulsing(el().h(14.0).w_frac(0.75).radius(RADII.pill).fill(p.control)))
                    .child(pulsing(el().h(14.0).w_frac(0.5).radius(RADII.pill).fill(p.control))),
            );
        }
        ChatPullRequestListStatus::Error => {
            let chat_id = ui.chat_id.clone().unwrap_or_default();
            body = body.child(
                row()
                    .role("alert")
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(12.0)
                    .child(text("Couldn’t load pull requests for this chat.").font(t.small).color(p.text2).grow(1.0))
                    .child(
                        Button::<App>::new("chat-pr-load-retry", "Try again")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s: &mut App, _| {
                                reload_open_chat(s, &chat_id);
                                request_refresh(s, &chat_id);
                            })
                            .build(p, t),
                    ),
            );
        }
        ChatPullRequestListStatus::Empty => {
            body = body.child(
                text("No pull requests are linked to this chat yet.")
                    .key("chat-pr-empty")
                    .font(t.small)
                    .color(p.text3)
                    .px(8.0)
                    .py(12.0),
            );
        }
        ChatPullRequestListStatus::List => {
            let mut list = col().role("list");
            for view in &rows {
                let current = ui.current.as_ref().is_some_and(|c| same_pull_request_ref(&pr_ref(view), &pr_ref(c)));
                list = list.child(pr_row(app, view, current, p, t));
            }
            body = body.child(list);
        }
    }
    let mut pop = col()
        .key("chat-pr-popover")
        .role("dialog")
        .label("Pull requests linked to this chat")
        .w(352.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(PR_CHIP_KEY, rune::Side::Top, rune::Align::Start, 6.0)
        .raise()
        // Not modal: an unlink's Undo stays one press away while this is open. A press outside
        // closes it and still reaches what it hit; the chip's own press closes it by itself.
        .on_any_press(|s: &mut App, _, at: rune::PointerEvent, _| {
            let ui = &mut s.github_pr;
            let inside = at.x >= 0.0 && at.y >= 0.0 && at.x <= at.w && at.y <= at.h;
            let on_chip = ui.chip_rect.get().is_some_and(|rect| {
                let [x, y, w, h] = rect.get();
                at.window_x >= x && at.window_y >= y && at.window_x < x + w && at.window_y < y + h
            });
            if !inside && !on_chip {
                ui.popover_open = false;
            }
        })
        .on_key(|s: &mut App, ev, tx| {
            if ev.key == rune::Key::Escape {
                s.github_pr.popover_open = false;
                tx.focus(PR_CHIP_KEY, true);
                return true;
            }
            false
        })
        .child(
            row()
                .items_center()
                .justify_between()
                .px(12.0)
                .pt(10.0)
                .pb(4.0)
                .child(text("Pull requests").role("heading").font(t.small_strong).color(p.text2))
                .child(
                    Button::<App>::new(PR_LINK_KEY, "Link an existing pull request")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::PLUS)
                        .icon_only()
                        .on_press(|s: &mut App, _| links::open_dialog(s))
                        .build(p, t),
                ),
        )
        .child(body);
    if let Some(menu) = links::row_menu(app, &rows, p, t) {
        pop = pop.child(menu);
    }
    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        pop = pop.box_shadow(shadow);
    }
    if let Some(current) = &ui.current {
        let url = current.url.clone();
        let checks = checks_label(current.checks_state.flatten())
            .map(|l| format!(" · {}", l.to_lowercase()))
            .unwrap_or_default();
        pop = pop.child(el().h(1.0).w_full().fill(p.separator)).child(
            row()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(12.0)
                .py(8.0)
                .child(text(format!("PR #{}{checks}", current.number)).font(t.small).color(p.text3))
                .child(
                    Button::<App>::new("chat-pr-view", "View pull request")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .trailing_icon(&lucide::EXTERNAL_LINK)
                        .tint(p.accent_text)
                        .on_press(move |s: &mut App, tx| open_link(s, &url, tx))
                        .build(p, t),
                ),
        );
    }
    pop
}

fn pr_row(app: &App, view: &ChatPullRequestView, current: bool, p: &Pal, t: &Type) -> El {
    let mut title = row().min_w(0.0).items_center().gap(6.0).child(
        text(format!("#{}{}", view.number, view.title.as_deref().map(|t| format!(" {t}")).unwrap_or_default()))
            .font(t.small_strong_plain)
            .color(p.text)
            .truncate(),
    );
    if current {
        title = title.child(badge("Current", BadgeColor::Blue, true, p, t));
    }
    if !view.linked {
        title = title.child(badge("Not linked", BadgeColor::Gray, true, p, t));
    }
    let branches = format!(
        "{}{} → {}",
        if view.repository.is_empty() { String::new() } else { format!("{} · ", view.repository) },
        view.head_branch.as_deref().unwrap_or("?"),
        view.base_branch.as_deref().unwrap_or("?")
    );
    let mut status = row().items_center().gap(8.0).mt(4.0);
    status = match checks_label(view.checks_state.flatten()) {
        Some(label) => status.child(badge(
            label,
            match view.checks_state.flatten() {
                Some(ChatPullRequestChecksState::Passing) => BadgeColor::Green,
                Some(ChatPullRequestChecksState::Failing) => BadgeColor::Red,
                _ => BadgeColor::Warning,
            },
            true,
            p,
            t,
        )),
        None => status.child(text(state_label(view)).font(t.small).color(p.text3)),
    };
    if let Some(hint) = source_hint(view) {
        status = status.child(text(hint).font(t.small).color(p.text3).truncate());
    }
    row()
        .key(format!("chat-pr-row-{}-{}", view.repository, view.number))
        .role("listitem")
        .min_w(0.0)
        .items_start()
        .gap(8.0)
        .radius(RADII.control)
        .px(8.0)
        .py(8.0)
        .child(el().pt(2.0).child(state_icon(view, p)))
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(title)
                .child(text(branches).font(t.small).color(p.text3).truncate().mt(2.0))
                .child(status),
        )
        .child(links::row_menu_trigger(app, view, p, t))
}

/// Under Review: the chat's current pull request and its checks (`ChatPullRequestReviewFooter`).
pub fn review_footer(app: &App, p: &Pal, t: &Type) -> Option<El> {
    let view = app.github_pr.current.as_ref()?;
    let state = checks_label(view.checks_state.flatten()).unwrap_or_else(|| state_label(view));
    let url = view.url.clone();
    Some(
        col().w_full().child(el().h(1.0).w_full().fill(p.separator)).child(
            row()
                .key(PR_REVIEW_FOOTER_KEY)
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(12.0)
                .py(8.0)
                .child(
                    row().min_w(0.0).items_center().gap(6.0).child(state_icon(view, p)).child(
                        text(format!("PR #{} \u{b7} {state}", view.number)).font(t.small).color(p.text2).truncate(),
                    ),
                )
                .child(
                    Button::<App>::new("review-pull-request-open", "View pull request \u{2192}")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .padding(6.0)
                        .tint(p.accent_text)
                        .on_press(move |s: &mut App, tx| open_link(s, &url, tx))
                        .build(p, t),
                ),
        ),
    )
}
