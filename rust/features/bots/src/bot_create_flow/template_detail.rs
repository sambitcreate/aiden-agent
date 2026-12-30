//! What one template makes: a sample, what it adds and the apps it works with (`TemplateDetail` in
//! `renderer/main/bots/bot-templates-dialog.tsx`).

use super::*;
use crate::connect_card::connection_icon_tile;

/// `Sample`: what the Bot writes, fading out toward its end into `under`, the surface below it.
pub(super) fn template_sample(preset: &BotPreset, fill: rune::Color, under: rune::Color, p: &Pal, t: &Type) -> El {
    let mut sample = col()
        .role("group")
        .label(format!("What {} writes", preset.name))
        .w_full()
        .radius(RADII.card)
        .fill(fill)
        .padding(12.0);
    for line in &preset.sample {
        sample = sample.child(text(line.clone()).font(t.small).color(p.text2).wrap());
    }
    // `[mask-image:linear-gradient(to_bottom,black_45%,transparent)]`.
    let fade = el().w_full().h_frac(0.55).gradient(under.alpha(0.0), under);
    sample.child(col().a11y_hidden().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).justify_end().child(fade))
}

fn adds_row<H: BotCreateHost + 'static>(
    host: &H,
    preset_id: &str,
    row_id: &str,
    title: &str,
    body: Option<String>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let row_key = format!("{preset_id}:{row_id}");
    let open = host.create_ui().template_open_rows.contains(&row_key);
    let button_key = format!("template-adds-{preset_id}-{row_id}");
    let Some(body) = body else {
        return col()
            .key(format!("template-adds-row-{preset_id}-{row_id}"))
            .px(12.0)
            .py(10.0)
            .child(text(title.to_owned()).font(t.small).color(p.text));
    };
    let mut row_el = col().key(format!("template-adds-row-{preset_id}-{row_id}")).w_full();
    let toggle_key = row_key.clone();
    let chevron =
        icon(&lucide::CHEVRON_DOWN, 16.0).color(p.text3).rotate(if open { std::f32::consts::PI } else { 0.0 });
    row_el = row_el.child(
        row()
            .key(button_key)
            .role("button")
            .label(title.to_owned())
            .expanded(open)
            .focusable(true)
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .px(12.0)
            .py(10.0)
            .radius(RADII.control)
            .hover_fill(p.list_hover)
            .focus_default(p)
            .on_press(move |host: &mut H| toggle_template_row(host, toggle_key.clone()))
            .child(text(title.to_owned()).font(t.small).color(p.text).min_w(0.0).wrap())
            .child(chevron.a11y_hidden()),
    );
    if open {
        row_el = row_el.child(
            col()
                .key(format!("template-adds-{preset_id}-{row_id}-body"))
                .px(12.0)
                .pb(12.0)
                .child(text(body).font(t.small).color(p.text2).wrap()),
        );
    }
    row_el
}

pub(super) fn template_detail<H: BotCreateHost + 'static>(
    host: &H,
    preset: &BotPreset,
    existing: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let routine = template_routine_line(preset, Some(current_year()));
    let apps: Vec<BotConnectionSuggestion> =
        preset.suggested_connections.iter().filter_map(|id| connection_suggestion_for(id)).collect();
    let mut root = col().key("template-detail").data(TemplateDetailMarker(preset.id.clone())).w_full().gap(16.0);

    let avatar_recipe = BotAvatarRecipe { version: 1, shape: preset.avatar.shape, color: preset.avatar.color };
    let mut head = row().items_center().gap(12.0);
    head =
        head.child(bot_avatar(&BotAvatarProps::new(avatar_recipe, preset.name.clone()).size(BotAvatarSize::Large), p));
    head = head.child(
        col().min_w(0.0).gap(2.0).child(text(preset.name.clone()).font(t.strong).color(p.text)).child(
            text(if existing { "You already have this Bot.".to_owned() } else { preset.subtitle.clone() })
                .font(t.small)
                .color(p.text2),
        ),
    );
    root = root.child(head);
    root = root.child(template_sample(preset, p.well, p.popover, p, t));

    let mut adds = col().key("template-adds").role("region").label("Adds").w_full().gap(4.0);
    adds = adds.child(text("Adds").font(t.small_strong).color(p.text2).role("heading").level(4));
    let mut adds_list = col().key("template-adds-list").role("list").w_full().radius(RADII.card).fill(p.well);
    adds_list = adds_list.child(adds_row::<H>(
        host,
        &preset.id,
        "instructions",
        "Instructions",
        Some(preset.instructions.clone()),
        look,
    ));
    if let (Some(routine_line), Some(suggested)) = (routine, preset.suggested_routine.as_ref()) {
        adds_list = adds_list.child(adds_row::<H>(
            host,
            &preset.id,
            "routine",
            &routine_line,
            Some(format!("{}: {}", suggested.name, suggested.prompt)),
            look,
        ));
    }
    adds = adds.child(adds_list);
    root = root.child(adds);

    if !apps.is_empty() {
        let mut section = col().key("template-works-with").role("region").label("Works with").w_full().gap(4.0);
        section = section.child(text("Works with").font(t.small_strong).color(p.text2).role("heading").level(4));
        let mut app_list = col().key("template-works-with-list").role("list").w_full().gap(4.0);
        for app in &apps {
            let connected = host.connection_connected(&app.plugin_id);
            let mut app_row = row()
                .key(format!("template-app-{}", app.plugin_id))
                .data(TemplateAppMarker(app.plugin_id.clone()))
                .w_full()
                .items_center()
                .gap(8.0)
                .py(4.0);
            app_row = app_row.child(connection_icon_tile(&app.icon_id, &app.name, true, p, t));
            app_row = app_row.child(text(app.name.clone()).font(t.small).color(p.text).grow(1.0));
            if connected {
                app_row = app_row.child(
                    row()
                        .items_center()
                        .gap(4.0)
                        .child(icon(&lucide::CHECK, 14.0).color(p.status(Tone::Green).ink))
                        .child(text("Connected").font(t.small).color(p.text2)),
                );
            } else {
                app_row = app_row.child(text("Not connected").font(t.small).color(p.text3));
            }
            app_list = app_list.child(app_row);
        }
        section = section.child(app_list);
        section = section.child(
            text("Nothing connects on its own. Connect apps in Settings when you’re ready.")
                .font(t.small)
                .color(p.text3)
                .wrap(),
        );
        root = root.child(section);
    }
    if !existing {
        let decided = host.capability_catalog().and_then(|catalog| catalog.notice.accepted_decision);
        let starts = if decided.as_deref() == Some("customize_first") {
            "You chose to review a Bot’s access first, so it starts with only its model: it can talk, nothing more. Give it more in its Settings tab."
        } else {
            "Starts with Full access. You can narrow what it may reach any time in its Settings tab."
        };
        root = root.child(text(starts).key("template-access").font(t.small).color(p.text3).wrap());
    }
    root
}

/// Marker on one "Works with" app row (`data-works-with`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateAppMarker(pub String);
