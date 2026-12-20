//! Feature tour art (`renderer/components/onboarding-art/`): cropped, code-drawn slices of real
//! Aiden surfaces. Body text is drawn as bars and only the words that carry meaning stay real.
//! Nothing here moves and nothing can be pressed; [`crate::gallery`] hides the art from assistive
//! technology, because the tile's own name already describes it.

use aiden_core::Platform;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::shape::ShapeExt as _;
use rune::{El, col, el, icon, row, text};

use crate::Look;

/// The tour's own small print (`--oa-text`).
fn tiny(look: &Look) -> rune::TextStyle {
    rune::TextStyle { size: 8.0, ..look.t.mini }.lh(11.0)
}

fn strong(look: &Look) -> rune::TextStyle {
    rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..tiny(look) }
}

fn micro(look: &Look) -> rune::TextStyle {
    rune::TextStyle { size: 7.0, ..look.t.mini }.lh(9.5)
}

fn micro_strong(look: &Look) -> rune::TextStyle {
    rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..micro(look) }
}

fn words(value: impl Into<String>, look: &Look) -> El {
    text(value.into()).font(tiny(look)).color(look.p.text2).nowrap()
}

fn strong_words(value: impl Into<String>, look: &Look) -> El {
    text(value.into()).font(strong(look)).color(look.p.text).nowrap()
}

fn group(key: &str, label: &str) -> El {
    col().key(format!("onboarding-art-{key}")).role("group").label(label.to_owned()).w_full()
}

fn list(key: &str, label: &str, vertical: bool) -> El {
    let list = if vertical { col().w_full() } else { row().items_center() };
    list.key(format!("onboarding-art-{key}")).role("list").label(label.to_owned())
}

/// `Bar`: a stand-in for a line of text, `share` of its column wide.
fn bar(share: f32, look: &Look) -> El {
    el().w_frac(share).h(4.0).radius(RADII.pill).fill(look.p.control)
}

/// `Bar tone="ink"`.
fn ink(share: f32, look: &Look) -> El {
    bar(share, look).fill(look.p.text2)
}

fn glyph(shape: &'static rune::Icon, look: &Look) -> El {
    icon(shape, 9.0).color(look.p.text2)
}

/// `ArtChip`.
fn chip(shape: Option<&'static rune::Icon>, label: &str, look: &Look) -> El {
    let mut chip = row().h(15.0).px(5.0).gap(3.0).items_center().radius(RADII.pill).fill(look.p.control);
    if let Some(shape) = shape {
        chip = chip.child(glyph(shape, look));
    }
    chip.child(words(label, look))
}

/// `ArtWindow`.
fn window(look: &Look) -> El {
    let mut window = col().w_full().radius(RADII.control).fill(look.p.popover);
    for shadow in look.p.elevation.control {
        window = window.box_shadow(to_shadow(shadow));
    }
    window
}

/// The stage a vignette is cropped to.
fn stage(id: &str, look: &Look) -> El {
    col()
        .key(crate::gallery::art_key(id))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(RADII.control)
        .clip_rounded(RADII.control)
        .fill(look.p.well)
        .padding(5.0)
        .gap(5.0)
}

/// The resting chat composer (`ArtComposer`).
fn composer(look: &Look) -> El {
    col()
        .w_full()
        .padding(6.0)
        .gap(6.0)
        .radius(RADII.control)
        .fill(look.p.background)
        .child(words("Let’s work on", look))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(glyph(&lucide::PLUS, look))
                .child(chip(Some(&lucide::SHIELD_CHECK), "Ask first", look))
                .child(el().grow(1.0))
                .child(send(look)),
        )
}

fn send(look: &Look) -> El {
    row()
        .size(14.0, 14.0)
        .items_center()
        .justify_center()
        .circle()
        .fill(look.p.fill_accent.rest)
        .child(icon(&lucide::ARROW_UP, 9.0).color(look.p.fill_accent.foreground))
}

/// The person's message at the end of a chat line.
fn bubble(shares: [f32; 2], look: &Look) -> El {
    row().w_full().justify_end().child(
        col()
            .w_frac(0.6)
            .padding(5.0)
            .gap(3.0)
            .radius(RADII.control)
            .fill(look.p.control)
            .child(ink(shares[0], look))
            .child(ink(shares[1], look)),
    )
}

fn reply(shares: &[f32], look: &Look) -> El {
    let mut reply = col().w_full().gap(3.0);
    for (index, share) in shares.iter().enumerate() {
        reply = reply.child(if index == 0 { ink(*share, look) } else { bar(*share, look) });
    }
    reply
}

fn chat_head(look: &Look) -> El {
    row().w_full().items_center().gap(4.0).child(glyph(&lucide::MESSAGE_SQUARE, look)).child(ink(0.34, look))
}

/// A Bot's face on its tint.
fn bot_face(size: f32, look: &Look) -> El {
    let (_, tint) = crate::gallery::tile_tint("peach", &look.p);
    row()
        .size(size, size)
        .items_center()
        .justify_center()
        .circle()
        .fill(tint)
        .child(icon(&lucide::BOT, size * 0.6).color(look.p.text))
}

/// The vignette of `id`, or `None` for a tile whose art lives elsewhere.
pub fn feature_vignette(id: &str, platform: Platform, look: &Look) -> Option<El> {
    Some(match id {
        "bots" => bots_art(look),
        "botOpenWork" => bot_open_work_art(look),
        "botRoutineModels" => bot_routine_models_art(look),
        "botPeers" => bot_peers_art(look),
        "subagents" => subagents_art(look),
        "schedules" => scheduled_automations_art(look),
        "keepGoing" => keep_going_art(look),
        "chatsRunChats" => chats_that_run_chats_art(look),
        "quickChat" => quick_chat_art(platform, look),
        "otherApps" => apps_using_aiden_art(platform, look),
        "browser" => browser_art(look),
        _ => return None,
    })
}

/// `BotsArt`: the first Bot's chat. It asks, the person answers and it sets itself up; the chat
/// can also float as a bubble that counts its unread replies.
pub fn bots_art(look: &Look) -> El {
    let replies = list("bots-replies", "Replies to tap", false).gap(4.0);
    let replies = [34.0, 26.0].into_iter().fold(replies, |replies, width| {
        replies.child(
            row()
                .role("listitem")
                .h(13.0)
                .px(5.0)
                .items_center()
                .radius(RADII.pill)
                .fill(look.p.control)
                .child(el().w(width).h(4.0).radius(RADII.pill).fill(look.p.text3)),
        )
    });
    let ask = group("bots-ask", "Chief asks what it should help with")
        .gap(4.0)
        .child(words("What should I help with?", look).color(look.p.text))
        .child(bar(0.82, look))
        .child(replies);
    let answer = group("bots-answer", "Your answer").child(bubble([0.9, 0.62], look));
    let receipt = group("bots-set-up", "Chief set itself up").child(
        row()
            .h(14.0)
            .px(3.0)
            .items_center()
            .radius(RADII.pill)
            .fill(look.p.control)
            .child(text("Instructions updated · Undo").font(micro(look)).color(look.p.text2).nowrap()),
    );
    let chat = group("bots-chat", "Chief's first chat")
        .gap(5.0)
        .child(ask)
        .child(answer)
        .child(receipt)
        .child(bar(0.74, look));
    let floating = row()
        .key("onboarding-art-bots-bubble")
        .role("group")
        .label("Chief in a bubble")
        .items_start()
        .child(bot_face(24.0, look))
        .child(
            row()
                .h(11.0)
                .px(3.5)
                .ml(-8.0)
                .items_center()
                .radius(RADII.pill)
                .fill(look.p.fill_accent.rest)
                .child(text("2").font(strong(look)).color(look.p.fill_accent.foreground)),
        );
    let head = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .child(bot_face(13.0, look))
        .child(strong_words("Chief", look))
        .child(el().grow(1.0))
        .child(glyph(&lucide::PANEL_RIGHT_OPEN, look))
        .child(glyph(&lucide::ELLIPSIS, look));
    stage("bots", look)
        .child(
            row()
                .w_full()
                .items_start()
                .gap(6.0)
                .child(
                    window(look)
                        .grow(1.0)
                        .min_w(0.0)
                        .padding(6.0)
                        .gap(5.0)
                        .child(head)
                        .child(el().w_full().h(1.0).fill(look.p.separator))
                        .child(chat),
                )
                .child(floating),
        )
        .child(chip(Some(&lucide::CALENDAR_CLOCK), "Every Sunday at 9:00 AM", look))
        .child(chip(Some(&lucide::MESSAGE_SQUARE), "COS replied", look))
}

/// `BotOpenWorkArt`: task rows (Open, Waiting, Done) with a raised Undo card.
pub fn bot_open_work_art(look: &Look) -> El {
    let task_row = |top: f32, sub: f32, icon_ref: Option<&'static rune::Icon>, badge: &str| {
        row()
            .w_full()
            .items_center()
            .gap(4.0)
            .child(col().grow(1.0).min_w(0.0).gap(2.0).child(ink(top, look)).child(bar(sub, look)))
            .child(chip(icon_ref, badge, look))
    };
    let list_card = window(look)
        .padding(4.0)
        .gap(2.0)
        .child(
            row().items_center().gap(4.0).child(glyph(&lucide::LIST_TODO, look)).child(strong_words("Open work", look)),
        )
        .child(task_row(0.84, 0.60, None, "Open"))
        .child(task_row(0.70, 0.82, Some(&lucide::CLOCK_3), "Waiting"))
        .child(task_row(0.78, 0.54, Some(&lucide::CHECK), "Done"));
    let undo = window(look).padding(4.0).child(
        row()
            .w_full()
            .items_center()
            .gap(4.0)
            .child(col().grow(1.0).min_w(0.0).gap(2.0).child(bar(0.92, look)).child(bar(0.64, look)))
            .child(chip(Some(&lucide::UNDO_2), "Undo", look)),
    );
    stage("botOpenWork", look).gap(3.0).child(list_card).child(undo)
}

/// `BotRoutineModelsArt`: routine model selector (Bot default / chosen model + Thinking · High)
/// with a raised Fallback chosen card.
pub fn bot_routine_models_art(look: &Look) -> El {
    let radio = |checked: bool| {
        el().size(7.0, 7.0).circle().fill(if checked { look.p.fill_accent.rest } else { look.p.control })
    };
    let chooser =
        window(look)
            .padding(4.0)
            .gap(2.0)
            .child(
                row()
                    .items_center()
                    .gap(4.0)
                    .child(glyph(&lucide::BLOCKS, look))
                    .child(strong_words("Routine model", look)),
            )
            .child(
                row().w_full().items_center().gap(4.0).child(radio(false)).child(
                    col().grow(1.0).min_w(0.0).gap(2.0).child(words("Bot default", look)).child(bar(0.76, look)),
                ),
            )
            .child(
                col()
                    .w_full()
                    .padding(3.0)
                    .gap(2.0)
                    .radius(RADII.xs)
                    .fill(look.p.control)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(4.0)
                            .child(radio(true))
                            .child(col().grow(1.0).min_w(0.0).gap(2.0).child(ink(0.80, look)).child(bar(0.56, look)))
                            .child(glyph(&lucide::CHEVRON_DOWN, look)),
                    )
                    .child(chip(None, "Thinking · High", look)),
            );
    let fallback = window(look).padding(4.0).child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(4.0)
            .child(chip(Some(&lucide::CHECK), "Fallback chosen", look))
            .child(chip(None, "Save", look)),
    );
    stage("botRoutineModels", look).gap(3.0).child(chooser).child(fallback)
}

/// `BotPeersArt`: Bot messaging pair approval rows and a raised Exchange card.
pub fn bot_peers_art(look: &Look) -> El {
    let pair_card = window(look)
        .padding(4.0)
        .gap(3.0)
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(glyph(&lucide::ARROW_LEFT_RIGHT, look))
                .child(strong_words("Bot messaging", look)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(col().grow(1.0).min_w(0.0).gap(2.0).child(ink(0.84, look)).child(bar(0.68, look)))
                .child(chip(Some(&lucide::CHECK), "Approved", look)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(glyph(&lucide::SHIELD_CHECK, look))
                .child(col().grow(1.0).min_w(0.0).gap(2.0).child(ink(0.88, look)).child(bar(0.74, look))),
        );
    let exchange = window(look).padding(4.0).child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(4.0)
            .child(chip(Some(&lucide::ARROW_LEFT_RIGHT), "Exchange", look))
            .child(chip(None, "View exchange", look)),
    );
    stage("botPeers", look).gap(3.0).child(pair_card).child(exchange)
}

/// `NativeSubagentsArt`: the helper list beside the selected helper's own chat.
pub fn subagents_art(look: &Look) -> El {
    let helper = |name: &str, state: &str, selected: bool| {
        let mut line = row().w_full().px(3.0).py(2.0).gap(2.0).items_center().radius(RADII.xs);
        if selected {
            line = line.fill(look.p.control);
        }
        line.child(text(name).font(micro(look)).color(look.p.text).min_w(0.0).grow(1.0).truncate())
            .child(text(state).font(micro(look)).color(look.p.text2).nowrap())
    };
    let helpers = window(look)
        .grow(1.15)
        .min_w(0.0)
        .padding(3.0)
        .gap(1.0)
        .child(text("Active · 2").font(micro(look)).color(look.p.text2).nowrap())
        .child(helper("Implementer", "Running", true))
        .child(helper("Scout", "Queued", false))
        .child(text("Done · 3").font(micro(look)).color(look.p.text2).nowrap())
        .child(helper("Reviewer", "Done", false))
        .child(helper("Planner", "Done", false));
    let step = |shape, share| {
        row().role("listitem").w_full().items_center().gap(4.0).child(glyph(shape, look)).child(bar(share, look))
    };
    let chat = group("subagents-chat", "Implementer's chat")
        .gap(5.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(el().size(5.0, 5.0).circle().fill(look.p.status(Tone::Green).ink))
                .child(strong_words("Implementer", look)),
        )
        .child(group("subagents-task", "Task").child(bubble([1.0, 0.58], look)))
        .child(
            list("subagents-steps", "Steps", true)
                .gap(3.0)
                .child(step(&lucide::FILE_TEXT, 0.56))
                .child(step(&lucide::SQUARE_TERMINAL, 0.44)),
        )
        .child(group("subagents-reply", "Reply").child(reply(&[0.92, 0.7], look)));
    stage("subagents", look).child(
        row()
            .w_full()
            .items_start()
            .gap(5.0)
            .child(helpers)
            .child(window(look).grow(1.0).min_w(0.0).padding(6.0).child(chat)),
    )
}

/// `ScheduledAutomationsArt`: a task's result posted in the chat it was made in, over the chat's
/// check-back and next-run chips.
pub fn scheduled_automations_art(look: &Look) -> El {
    let card = group("schedules-card", "Scheduled task card").child(
        row()
            .w_full()
            .padding(6.0)
            .gap(5.0)
            .items_center()
            .radius(RADII.control)
            .fill(look.p.background)
            .child(glyph(&lucide::CALENDAR_CLOCK, look))
            .child(col().child(strong_words("Scheduled task", look)).child(words("Every day at 9:00 AM", look))),
    );
    let chat = group("schedules-chat", "A scheduled task's run in the chat it was made in")
        .gap(6.0)
        .child(bubble([1.0, 0.56], look))
        .child(card)
        .child(reply(&[0.94, 1.0, 0.62], look));
    let chips = list("schedules-chips", "Chat chips", true)
        .gap(3.0)
        .child(row().role("listitem").child(chip(Some(&lucide::ALARM_CLOCK), "Checking back at 3:10 PM", look)))
        .child(row().role("listitem").child(chip(Some(&lucide::CALENDAR_CLOCK), "next 9:00 AM", look)));
    stage("schedules", look)
        .child(window(look).padding(7.0).gap(7.0).child(chat_head(look)).child(chat).child(chips).child(composer(look)))
}

/// `KeepGoingArt`: a round's card in the chat and the goal bar over the composer.
pub fn keep_going_art(look: &Look) -> El {
    let round = group("goal-round", "Round card").child(
        row()
            .w_full()
            .padding(5.0)
            .gap(4.0)
            .items_center()
            .radius(RADII.control)
            .fill(look.p.background)
            .child(glyph(&lucide::REPEAT, look))
            .child(strong_words("Keep going · round 3 of 50", look)),
    );
    let chat = group("goal-chat", "A chat working toward its goal")
        .gap(5.0)
        .child(round)
        .child(reply(&[0.96, 1.0, 0.54], look));
    let bar = group("goal-bar", "Goal bar").child(
        row()
            .w_full()
            .padding(4.0)
            .gap(3.0)
            .items_center()
            .radius(RADII.control)
            .fill(look.p.control)
            .child(glyph(&lucide::REPEAT, look))
            .child(
                text("Working · round 3 of 50")
                    .font(micro_strong(look))
                    .color(look.p.text)
                    .min_w(0.0)
                    .grow(1.0)
                    .truncate(),
            )
            .child(text("Pause").font(micro(look)).color(look.p.text2).nowrap()),
    );
    stage("keepGoing", look).child(window(look).padding(6.0).gap(5.0).child(chat).child(bar).child(composer(look)))
}

/// `ChatsThatRunChatsArt`: a lead chat's "3 chats working" chip and its list of started chats.
pub fn chats_that_run_chats_art(look: &Look) -> El {
    let started = [
        ("Working", 0.78, look.p.fill_accent.rest),
        ("Needs you", 0.64, look.p.status(Tone::Warning).ink),
        ("Done", 0.86, look.p.status(Tone::Green).ink),
    ];
    let chats = started.into_iter().fold(
        list("started-chats", "Started chats", true).gap(5.0),
        |chats, (label, share, dot)| {
            chats.child(
                row()
                    .key(format!("onboarding-art-started-{label}"))
                    .role("listitem")
                    .w_full()
                    .items_center()
                    .gap(5.0)
                    .child(el().size(5.0, 5.0).circle().fill(dot))
                    .child(col().grow(1.0).min_w(0.0).gap(2.0).child(ink(share, look)).child(words(label, look))),
            )
        },
    );
    stage("chatsRunChats", look)
        .child(
            window(look)
                .padding(7.0)
                .gap(6.0)
                .child(chat_head(look))
                .child(bubble([1.0, 0.48], look))
                .child(reply(&[0.9, 0.7], look))
                .child(row().child(chip(Some(&lucide::MESSAGES_SQUARE), "3 chats working", look))),
        )
        .child(
            window(look)
                .padding(7.0)
                .gap(6.0)
                .child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(glyph(&lucide::MESSAGES_SQUARE, look))
                        .child(strong_words("Started chats", look)),
                )
                .child(chats),
        )
}

/// `QuickChatArt`: the floating starter with its hotkey.
pub fn quick_chat_art(platform: Platform, look: &Look) -> El {
    let hotkey = match platform {
        Platform::MacOs => "⌘⇧Space",
        Platform::Linux | Platform::Other => "Ctrl+Shift+Space",
    };
    stage("quickChat", look).child(
        window(look)
            .padding(6.0)
            .gap(5.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .child(chip(Some(&lucide::CLOCK), "Temporary", look))
                    .child(el().grow(1.0))
                    .child(
                        row()
                            .px(4.0)
                            .items_center()
                            .radius(RADII.xs)
                            .fill(look.p.control)
                            .child(text(hotkey).font(tiny(look).mono()).color(look.p.text2).nowrap()),
                    )
                    .child(glyph(&lucide::MAXIMIZE_2, look)),
            )
            .child(reply(&[0.5, 0.36], look))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(chip(Some(&lucide::FOLDER_PLUS), "Attach…", look))
                    .child(el().grow(1.0))
                    .child(send(look)),
            ),
    )
}

/// `AppsUsingAidenArt`: Settings → Connections → Apps using Aiden, with its switch and two apps.
pub fn apps_using_aiden_art(platform: Platform, look: &Look) -> El {
    let here = match platform {
        Platform::MacOs => "This Mac only",
        Platform::Linux | Platform::Other => "This computer only",
    };
    let app = |share: f32, shape, access: &str| {
        row()
            .w_full()
            .items_center()
            .gap(5.0)
            .child(glyph(&lucide::APP_WINDOW, look))
            .child(col().grow(1.0).min_w(0.0).child(ink(share, look)))
            .child(chip(Some(shape), access, look))
    };
    let on =
        row().w(18.0).h(11.0).px(1.5).items_center().justify_end().radius(RADII.pill).fill(look.p.fill_accent.rest);
    stage("otherApps", look).child(
        row()
            .w_full()
            .items_start()
            .gap(6.0)
            .child(col().gap(4.0).child(chip(Some(&lucide::LOCK), here, look)).child(chip(
                Some(&lucide::SHIELD_CHECK),
                "You answer approvals",
                look,
            )))
            .child(
                window(look)
                    .grow(1.0)
                    .min_w(0.0)
                    .padding(6.0)
                    .gap(5.0)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(strong_words("Let apps use Aiden", look))
                            .child(el().grow(1.0))
                            .child(on.child(el().size(8.0, 8.0).circle().fill(look.p.fill_accent.foreground))),
                    )
                    .child(app(0.74, &lucide::SHIELD_CHECK, "Supervised"))
                    .child(app(0.62, &lucide::EYE, "Read only")),
            ),
    )
}

/// `BrowserArt`: a page beside the chat with one component grabbed as a chip.
pub fn browser_art(look: &Look) -> El {
    let card = |selected: bool| {
        let fill = if selected { look.p.accent.alpha(0.16) } else { look.p.background };
        col()
            .grow(1.0)
            .min_w(0.0)
            .padding(5.0)
            .gap(3.0)
            .radius(RADII.xs)
            .fill(fill)
            .child(ink(0.6, look))
            .child(bar(0.8, look))
    };
    let grabbed = row()
        .h(15.0)
        .px(5.0)
        .gap(3.0)
        .items_center()
        .radius(RADII.pill)
        .fill(look.p.fill_accent.rest)
        .child(icon(&lucide::MOUSE_POINTER_2, 9.0).color(look.p.fill_accent.foreground))
        .child(text("<PricingCard />").font(tiny(look).mono()).color(look.p.fill_accent.foreground).nowrap());
    stage("browser", look).child(
        window(look)
            .padding(6.0)
            .gap(5.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .child(glyph(&lucide::GLOBE, look))
                    .child(text("example.com/pricing").font(tiny(look).mono()).color(look.p.text2).nowrap()),
            )
            .child(row().w_full().gap(5.0).child(card(false)).child(card(true)))
            .child(row().w_full().justify_end().child(grabbed)),
    )
}
