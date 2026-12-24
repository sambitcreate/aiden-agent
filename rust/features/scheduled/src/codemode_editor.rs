//! Editor controls for zero-token JS checks (codemode watch + cron pre-check),
//! MCP push event triggers, one-shot `runAt`, and auto-stop `expiresAt` (`UI-21`, PR #1084).

use aiden_schedule::mcp_push::McpPushEventDescriptor;
use aiden_schedule::trigger::{
    SCHEDULED_TASK_CODEMODE_MAX_CODE_CHARS, SCHEDULED_TASK_MAX_HORIZON_MS, ScheduledTaskCodemodeTestResult,
    ScheduledTaskTrigger, ScheduledTaskWatchSource, format_watch_interval,
};
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, input, textarea};
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, row, text};

use crate::host::{ScheduledLook, ScheduledViewHost};

/// Sub-minute check intervals unlocked when `Stop automatically` (`expiresAt`) is set.
pub const CODEMODE_SUBMINUTE_SECONDS: [u32; 2] = [15, 30];
/// Minute intervals offered for JS codemode checks.
pub const CODEMODE_MINUTE_INTERVALS: [u32; 6] = [1, 2, 5, 15, 30, 60];

fn civil_to_days(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from(m) + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Parse an ISO-8601 (`YYYY-MM-DDTHH:MM[:SS][Z]`) or `YYYY-MM-DD HH:MM` or epoch-ms string into epoch milliseconds.
pub fn parse_editor_timestamp_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ms) = trimmed.parse::<i64>() {
        return (ms > 0).then_some(ms);
    }
    let stripped = trimmed.strip_suffix('Z').or_else(|| trimmed.strip_suffix('z')).unwrap_or(trimmed);
    let (date_part, time_part) = stripped.split_once('T').or_else(|| stripped.split_once(' '))?;
    let mut d_iter = date_part.split('-');
    let year: i64 = d_iter.next()?.parse().ok()?;
    let month: u32 = d_iter.next()?.parse().ok()?;
    let day: u32 = d_iter.next()?.parse().ok()?;
    if d_iter.next().is_some() {
        return None;
    }
    let mut t_iter = time_part.split(':');
    let hour: i64 = t_iter.next()?.parse().ok()?;
    let minute: i64 = t_iter.next()?.parse().ok()?;
    let second: i64 = match t_iter.next() {
        Some(sec) => sec.split('.').next()?.parse().ok()?,
        None => 0,
    };
    if t_iter.next().is_some() || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return None;
    }
    let days = civil_to_days(year, month, day)?;
    let secs = days.checked_mul(86_400)? + hour * 3_600 + minute * 60 + second;
    secs.checked_mul(1_000)
}

/// Format an epoch-ms timestamp for the editor's date/time input (`YYYY-MM-DDTHH:MMZ`).
pub fn format_editor_timestamp_input(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1_000);
    if let Some(dt) = aiden_schedule::tz::to_local_datetime("UTC", secs) {
        return format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}Z",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        );
    }
    epoch_ms.to_string()
}

/// Parse optional JSON arguments text for a codemode check or pre-check.
pub fn parse_optional_json_args(raw: &str) -> Result<Option<serde_json::Value>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<serde_json::Value>(trimmed).map(Some).map_err(|_| "Arguments must be valid JSON.".to_owned())
}

/// Whether `ts_ms` falls within `(now_ms, now_ms + SCHEDULED_TASK_MAX_HORIZON_MS]`.
pub fn timestamp_in_horizon(ts_ms: i64, now_ms: i64) -> bool {
    ts_ms > now_ms && ts_ms <= now_ms.saturating_add(SCHEDULED_TASK_MAX_HORIZON_MS)
}

/// Format codemode interval options `(value, label, disabled)` for the Check every select.
pub fn codemode_interval_options(
    has_expires_at: bool,
    every_minutes: u32,
    every_seconds: Option<u32>,
) -> Vec<(String, String, bool)> {
    let mut seconds: Vec<u32> = CODEMODE_SUBMINUTE_SECONDS.to_vec();
    if let Some(sec) = every_seconds.filter(|s| *s < 60 && !seconds.contains(s)) {
        seconds.push(sec);
    }
    seconds.sort_unstable();
    let mut minutes: Vec<u32> = CODEMODE_MINUTE_INTERVALS.to_vec();
    let cur_min = every_minutes.max(1);
    if !minutes.contains(&cur_min) {
        minutes.push(cur_min);
    }
    minutes.sort_unstable();
    let mut out = Vec::with_capacity(seconds.len() + minutes.len());
    for s in seconds {
        let label =
            if has_expires_at { format!("{s} seconds") } else { format!("{s} seconds (requires Stop automatically)") };
        out.push((format!("s:{s}"), label, !has_expires_at));
    }
    for m in minutes {
        out.push((format!("m:{m}"), format_watch_interval(m), false));
    }
    out
}

/// Render the result card returned by **Test check** / **Test filter** (`schedule:testCodemode`).
pub fn render_codemode_test_result(
    result: Option<&ScheduledTaskCodemodeTestResult>,
    error: Option<&str>,
    look: &ScheduledLook,
) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    if let Some(err) = error {
        let ink = p.status(Tone::Red);
        return Some(
            col()
                .key("sched-editor-codemode-test-error")
                .role("alert")
                .w_full()
                .radius(RADII.card)
                .fill(ink.surface)
                .padding(10.0)
                .child(text(err.to_owned()).font(t.small).color(ink.ink).wrap()),
        );
    }
    let res = result?;
    if !res.ok || res.error.is_some() {
        let ink = p.status(Tone::Red);
        let mut card = col()
            .key("sched-editor-codemode-test-result")
            .role("alert")
            .w_full()
            .gap(6.0)
            .radius(RADII.card)
            .fill(ink.surface)
            .padding(10.0)
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .child(badge("Check failed", BadgeColor::Red, false, p, t))
                    .child(text(format!("{} ms", res.duration_ms)).font(t.small).color(p.text3)),
            )
            .child(
                text(res.error.clone().unwrap_or_else(|| "Dry-run check failed.".to_owned()))
                    .font(t.small)
                    .color(ink.ink)
                    .wrap(),
            );
        if !res.approved_tools.is_empty() {
            card = card.child(
                text(format!("Approved tools: {}", res.approved_tools.join(", "))).font(t.small).color(p.text3).wrap(),
            );
        }
        if !res.logs.is_empty() {
            card = card.child(text(res.logs.join("\n")).font(t.code).color(p.text2).wrap());
        }
        return Some(card);
    }

    let (label, color) = if res.would_wake {
        ("Would wake Aiden", BadgeColor::Green)
    } else {
        ("Would stay silent (0 tokens)", BadgeColor::Gray)
    };
    let mut card = col()
        .key("sched-editor-codemode-test-result")
        .role("status")
        .w_full()
        .gap(6.0)
        .radius(RADII.control)
        .fill(p.background)
        .padding(10.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(badge(label, color, false, p, t))
                .child(text(format!("{} ms", res.duration_ms)).font(t.small).color(p.text3)),
        );
    if let Some(summary) = &res.wake_summary {
        card = card.child(text(summary.clone()).font(t.small_strong).color(p.text).wrap());
    }
    if let Some(prompt) = &res.wake_prompt {
        card = card.child(text(prompt.clone()).font(t.small).color(p.text2).wrap());
    }
    if !res.approved_tools.is_empty() {
        card = card.child(
            text(format!("Approved tools: {}", res.approved_tools.join(", "))).font(t.small).color(p.text3).wrap(),
        );
    }
    if !res.tool_calls.is_empty() {
        card = card
            .child(text(format!("Tools called: {}", res.tool_calls.join(", "))).font(t.small).color(p.text3).wrap());
    }
    if let Some(next_state) = &res.next_state {
        let rendered = serde_json::to_string_pretty(next_state).unwrap_or_else(|_| next_state.to_string());
        card = card.child(text(rendered).font(t.code).color(p.text2).wrap());
    }
    if !res.logs.is_empty() {
        card = card.child(text(res.logs.join("\n")).font(t.code).color(p.text2).wrap());
    }
    Some(card)
}

/// Inputs for validating `UI-21` timing, codemode watch, MCP event, and pre-check fields.
pub struct Ui21ValidationInput<'a> {
    pub one_shot: bool,
    pub run_at_raw: &'a str,
    pub expires_at_raw: &'a str,
    pub codemode_args_raw: &'a str,
    pub precheck_enabled: bool,
    pub precheck_args_raw: &'a str,
    pub now_ms: i64,
}

/// Pure validation helper for `UI-21` timing, codemode watch, MCP event, and pre-check fields.
pub fn validate_ui21_fields(d: &ScheduledTaskInput, v: &Ui21ValidationInput<'_>) -> bool {
    let llm = d.mode != Some(ScheduledTaskMode::Script);
    let trigger = d.trigger.clone().flatten();

    let has_expires_text = !v.expires_at_raw.trim().is_empty();
    let parsed_expires = parse_editor_timestamp_ms(v.expires_at_raw);
    if has_expires_text && !parsed_expires.is_some_and(|ts| timestamp_in_horizon(ts, v.now_ms)) {
        return false;
    }
    let has_valid_expires = parsed_expires.is_some_and(|ts| timestamp_in_horizon(ts, v.now_ms));

    match &trigger {
        Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code, .. },
            every_seconds,
            ..
        }) => {
            if !llm
                || code.trim().is_empty()
                || code.len() > SCHEDULED_TASK_CODEMODE_MAX_CODE_CHARS
                || parse_optional_json_args(v.codemode_args_raw).is_err()
            {
                return false;
            }
            if every_seconds.is_some_and(|s| s < 60) {
                let within_24h = parsed_expires.is_some_and(|exp| exp > v.now_ms && exp <= v.now_ms + 86_400_000);
                if !has_valid_expires || !within_24h {
                    return false;
                }
            }
            true
        }
        Some(ScheduledTaskTrigger::McpEvent { server_id, event, code, .. }) => {
            if !llm || server_id.trim().is_empty() || event.trim().is_empty() {
                return false;
            }
            if let Some(filter_code) = code
                && (filter_code.trim().is_empty() || filter_code.len() > SCHEDULED_TASK_CODEMODE_MAX_CODE_CHARS)
            {
                return false;
            }
            true
        }
        Some(_) => true,
        None => {
            if v.one_shot {
                let run_ok =
                    parse_editor_timestamp_ms(v.run_at_raw).is_some_and(|ts| timestamp_in_horizon(ts, v.now_ms));
                return run_ok && d.timezone.as_deref().is_some_and(|tz| !tz.trim().is_empty());
            }
            if v.precheck_enabled && llm {
                let code_ok = d.precheck.as_ref().and_then(|o| o.as_ref()).is_some_and(|pc| {
                    !pc.code.trim().is_empty() && pc.code.len() <= SCHEDULED_TASK_CODEMODE_MAX_CODE_CHARS
                });
                if !code_ok || parse_optional_json_args(v.precheck_args_raw).is_err() {
                    return false;
                }
            }
            true
        }
    }
}

/// Binding for one timestamp text input row (`runAt` or `expiresAt`).
pub struct TimestampFieldProps<'a, H> {
    pub edit: &'a TextEdit,
    pub access: fn(&mut H) -> &mut TextEdit,
    pub focused: bool,
    pub set_focus: fn(&mut H, bool),
    pub now_ms: i64,
}

/// Build the `Stop automatically` (`expiresAt`) row shared by recurring schedules, watches, and MCP events.
pub fn expires_at_row<H: ScheduledViewHost>(props: TimestampFieldProps<'_, H>, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let raw = props.edit.text.trim();
    let invalid =
        !raw.is_empty() && !parse_editor_timestamp_ms(raw).is_some_and(|ts| timestamp_in_horizon(ts, props.now_ms));
    let mut body = col().w_full().gap(4.0).child(input::<H>(
        "sched-editor-expires-at",
        "Stop automatically date and time",
        props.edit,
        props.access,
        "2026-12-31T23:59Z",
        (invalid, false),
        Focus { focused: props.focused, set: props.set_focus },
        p,
        t,
    ));
    if invalid {
        body = body.child(
            text("Enter a future date and time within 1 year (YYYY-MM-DDTHH:MMZ).")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }
    field(
        "sched-editor-expires-at-field",
        "Stop automatically",
        Some("Optional. Disables this task automatically after this time (up to 1 year out)."),
        body,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    )
}

/// Build the one-shot `Run at` row (`cadence == Once`).
pub fn run_at_row<H: ScheduledViewHost>(props: TimestampFieldProps<'_, H>, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let raw = props.edit.text.trim();
    let invalid = !parse_editor_timestamp_ms(raw).is_some_and(|ts| timestamp_in_horizon(ts, props.now_ms));
    let mut body = col().w_full().gap(4.0).child(input::<H>(
        "sched-editor-run-at",
        "Run once date and time",
        props.edit,
        props.access,
        "2026-12-25T09:00Z",
        (invalid && !raw.is_empty(), false),
        Focus { focused: props.focused, set: props.set_focus },
        p,
        t,
    ));
    if invalid && !raw.is_empty() {
        body = body.child(
            text("Enter a future date and time within 1 year (YYYY-MM-DDTHH:MMZ).")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }
    field(
        "sched-editor-run-at-field",
        "Run at",
        Some("Runs once at this time, then marks itself Completed."),
        body,
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    )
}

/// Props for a JS codemode check or pre-check editor section (code + JSON args + Dry run button).
pub struct CodemodeScriptSection<'a, H> {
    pub prefix: &'static str,
    pub code_label: &'static str,
    pub code_desc: &'static str,
    pub code_edit: &'a TextEdit,
    pub code_access: fn(&mut H) -> &mut TextEdit,
    pub code_focused: bool,
    pub code_focus: fn(&mut H, bool),
    pub args_edit: &'a TextEdit,
    pub args_access: fn(&mut H) -> &mut TextEdit,
    pub args_focused: bool,
    pub args_focus: fn(&mut H, bool),
    pub testing: bool,
    pub test_result: Option<&'a ScheduledTaskCodemodeTestResult>,
    pub test_error: Option<&'a str>,
    pub on_test: fn(&mut H),
}

/// Build the JS code + JSON args + Dry-run `Test check` rows (shared by Codemode watch & Cron pre-check).
pub fn codemode_script_rows<H: ScheduledViewHost>(sec: CodemodeScriptSection<'_, H>, look: &ScheduledLook) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let args_err = parse_optional_json_args(&sec.args_edit.text).err();
    let can_test = !sec.testing && !sec.code_edit.text.trim().is_empty() && args_err.is_none();

    let mut args_col = col().w_full().gap(4.0).child(
        textarea::<H>(
            &format!("{}-args", sec.prefix),
            "JS check JSON arguments",
            sec.args_edit,
            sec.args_access,
            r#"{"threshold": 5}"#,
            (args_err.is_some(), false),
            Density::Default,
            Focus { focused: sec.args_focused, set: sec.args_focus },
            p,
            t,
        )
        .min_h(56.0)
        .w_full(),
    );
    if let Some(err) = &args_err {
        args_col = args_col.child(text(err.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }

    let on_test = sec.on_test;
    let mut dry_run = col().w_full().gap(8.0).child(
        row().items_center().gap(8.0).child(
            Button::<H>::new(format!("{}-test", sec.prefix), if sec.testing { "Testing…" } else { "Test check" })
                .size(Size::Small)
                .variant(Variant::Filled)
                .disabled(!can_test)
                .on_press(move |h, _| on_test(h))
                .build(p, t),
        ),
    );
    if let Some(panel) = render_codemode_test_result(sec.test_result, sec.test_error, look) {
        dry_run = dry_run.child(panel);
    }

    vec![
        field(
            &format!("{}-code-field", sec.prefix),
            sec.code_label,
            Some(sec.code_desc),
            textarea::<H>(
                &format!("{}-code", sec.prefix),
                sec.code_label,
                sec.code_edit,
                sec.code_access,
                "return null;",
                (false, false),
                Density::Default,
                Focus { focused: sec.code_focused, set: sec.code_focus },
                p,
                t,
            )
            .min_h(96.0)
            .w_full(),
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ),
        field(
            &format!("{}-args-field", sec.prefix),
            "Arguments (JSON)",
            Some("Optional JSON passed as input.args on every check."),
            args_col,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ),
        field(
            &format!("{}-dry-run-field", sec.prefix),
            "Dry run",
            Some("Test this JS check without advancing state or waking a model."),
            dry_run,
            FieldLayout::Vertical,
            Chrome::Default,
            p,
            t,
        ),
    ]
}

/// Props for the MCP push event trigger fields (excluding server select, rendered by `editor.rs`).
pub struct McpEventFieldsProps<'a, H> {
    pub server_id: &'a str,
    pub events: &'a [McpPushEventDescriptor],
    pub loading_events: bool,
    pub load_error: Option<&'a str>,
    pub event_edit: &'a TextEdit,
    pub event_access: fn(&mut H) -> &mut TextEdit,
    pub event_focused: bool,
    pub event_focus: fn(&mut H, bool),
    pub uri_edit: &'a TextEdit,
    pub uri_access: fn(&mut H) -> &mut TextEdit,
    pub uri_focused: bool,
    pub uri_focus: fn(&mut H, bool),
    pub filter_edit: &'a TextEdit,
    pub filter_access: fn(&mut H) -> &mut TextEdit,
    pub filter_focused: bool,
    pub filter_focus: fn(&mut H, bool),
    pub testing: bool,
    pub test_result: Option<&'a ScheduledTaskCodemodeTestResult>,
    pub test_error: Option<&'a str>,
    pub on_load_events: fn(&mut H),
    pub on_pick_event: fn(&mut H, String, Option<String>),
    pub on_test_filter: fn(&mut H),
}

/// Build the MCP push event discovery, event name, resource URI, and optional JS filter rows.
pub fn mcp_event_rows<H: ScheduledViewHost>(props: McpEventFieldsProps<'_, H>, look: &ScheduledLook) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let mut rows = Vec::new();
    let on_load = props.on_load_events;
    let mut discover_body = col().w_full().gap(6.0).child(
        row().items_center().gap(8.0).child(
            Button::<H>::new(
                "sched-editor-mcp-load-events",
                if props.loading_events { "Loading…" } else { "Load advertised events" },
            )
            .size(Size::Small)
            .variant(Variant::Filled)
            .disabled(props.loading_events || props.server_id.trim().is_empty())
            .on_press(move |h, _| on_load(h))
            .build(p, t),
        ),
    );
    if let Some(err) = props.load_error {
        discover_body =
            discover_body.child(text(err.to_owned()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }
    if !props.events.is_empty() {
        let mut chips = row().w_full().flex_wrap().gap(6.0);
        let on_pick = props.on_pick_event;
        for (i, ev) in props.events.iter().enumerate() {
            let ev_name = ev.event.clone();
            let ev_uri = ev.resource_uri.clone();
            let label = match &ev.resource_uri {
                Some(uri) => format!("{} ({uri})", ev.event),
                None => ev.event.clone(),
            };
            chips = chips.child(
                Button::<H>::new(format!("sched-editor-mcp-event-opt-{i}"), label)
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |h, _| on_pick(h, ev_name.clone(), ev_uri.clone()))
                    .build(p, t),
            );
        }
        discover_body = discover_body.child(chips);
    }
    rows.push(field(
        "sched-editor-mcp-events-discover",
        "Advertised events",
        Some("Inspect events offered by the selected connected MCP server."),
        discover_body,
        FieldLayout::Vertical,
        Chrome::Default,
        p,
        t,
    ));
    rows.push(field(
        "sched-editor-mcp-event-name-field",
        "Event name",
        Some("For example notifications/resources/updated or a custom server event."),
        input::<H>(
            "sched-editor-mcp-event-name",
            "MCP event name",
            props.event_edit,
            props.event_access,
            "notifications/resources/updated",
            (false, false),
            Focus { focused: props.event_focused, set: props.event_focus },
            p,
            t,
        ),
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));
    rows.push(field(
        "sched-editor-mcp-uri-field",
        "Resource URI (optional)",
        Some("Required when subscribing to notifications/resources/updated."),
        input::<H>(
            "sched-editor-mcp-uri",
            "MCP resource URI",
            props.uri_edit,
            props.uri_access,
            "file:///path/to/resource",
            (false, false),
            Focus { focused: props.uri_focused, set: props.uri_focus },
            p,
            t,
        ),
        FieldLayout::Split,
        Chrome::Default,
        p,
        t,
    ));
    let on_test = props.on_test_filter;
    let can_test = !props.testing && !props.filter_edit.text.trim().is_empty();
    let mut filter_body = col()
        .w_full()
        .gap(8.0)
        .child(
            textarea::<H>(
                "sched-editor-mcp-filter",
                "MCP event JS filter code",
                props.filter_edit,
                props.filter_access,
                "return { wake: Boolean(input.event) };",
                (false, false),
                Density::Default,
                Focus { focused: props.filter_focused, set: props.filter_focus },
                p,
                t,
            )
            .min_h(72.0)
            .w_full(),
        )
        .child(
            row().items_center().gap(8.0).child(
                Button::<H>::new(
                    "sched-editor-mcp-test-filter",
                    if props.testing { "Testing…" } else { "Test filter" },
                )
                .size(Size::Small)
                .variant(Variant::Filled)
                .disabled(!can_test)
                .on_press(move |h, _| on_test(h))
                .build(p, t),
            ),
        );
    if let Some(panel) = render_codemode_test_result(props.test_result, props.test_error, look) {
        filter_body = filter_body.child(panel);
    }
    rows.push(field(
        "sched-editor-mcp-filter-field",
        "JS filter (optional)",
        Some("Optional zero-token QuickJS filter receiving input.event. Return null to ignore an event."),
        filter_body,
        FieldLayout::Vertical,
        Chrome::Default,
        p,
        t,
    ));
    rows
}

/// Build the zero-token JS pre-check toggle row for recurring Ask Aiden schedules.
pub fn precheck_toggle_row<H: ScheduledViewHost>(
    enabled: bool,
    on_toggle: fn(&mut H, bool),
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    field(
        "sched-editor-precheck-toggle-field",
        "Zero-token JS pre-check",
        Some("Run a QuickJS check first; skip the model turn when it returns null."),
        switch::<H>(
            "sched-editor-precheck-switch",
            "Enable zero-token JS pre-check",
            enabled,
            move |h| on_toggle(h, !enabled),
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Default,
        p,
        t,
    )
}

/// Invoke `host.scheduled_test_codemode` using the current draft scope and store result/error.
pub fn run_codemode_dry_test<H: ScheduledViewHost>(
    host: &mut H,
    code: &str,
    args_raw: &str,
    permission: ScheduledTaskPermission,
    workspace_id: Option<&str>,
    mcp_server_ids: Option<&[String]>,
) -> (Option<ScheduledTaskCodemodeTestResult>, Option<String>) {
    let args = match parse_optional_json_args(args_raw) {
        Ok(val) => val,
        Err(err) => return (None, Some(err)),
    };
    match host.scheduled_test_codemode(code, args.as_ref(), permission, workspace_id, mcp_server_ids) {
        Ok(res) => (Some(res), None),
        Err(err) => (None, Some(err)),
    }
}
