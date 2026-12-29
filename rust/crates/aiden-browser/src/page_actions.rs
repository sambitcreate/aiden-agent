//! Agent page actions over a live engine tab, 1:1 with `BrowserService` in
//! `main/services/browser/service.ts`: Playwright's injected runtime in Aiden's isolated world
//! resolves selectors and locators (`target`, `elementPoint`), clicks are trusted mouse input at
//! the element's centre guarded by `setupHitTargetInterceptor`, typing focuses an editable target
//! and inserts text, and waits poll their conditions in the isolated world.
//!
//! Every function blocks on engine round trips; callers run them inside the tab's
//! [`crate::core_helpers::BrowserActionQueue`] off the async thread and pass its `check`.

use serde_json::{Value, json};

use crate::core_helpers::{BrowserActionCheck, browser_bounded_number};
use crate::credential_boundary::{
    BROWSER_BOUNDARY_ACTION_REFUSED, BROWSER_COVERED_OR_MOVED_TARGET, BROWSER_COVERED_TARGET,
    BROWSER_SENSITIVE_FIELD_SOURCE, BROWSER_SENSITIVE_TYPING_REFUSED, boundary_refusal_of,
    browser_boundary_locator_expression, browser_key_inserts_text, browser_typing_guard_source,
};
use crate::engine::BrowserEngine;
use crate::playwright_source::PLAYWRIGHT_INJECTED_SOURCE;

/// What a page action asks while it runs.
#[derive(Clone)]
pub struct PageActionChecks {
    going: BrowserActionCheck,
    before_effect: Option<BrowserActionCheck>,
}

impl PageActionChecks {
    /// `check()`: the call was not aborted, and nobody took the tab.
    pub fn going(&self) -> Result<(), String> {
        (self.going)()
    }

    /// `check(); context.beforeEffect?.()`: also, the page is still the one the action was allowed
    /// for. Asked right before what changes the page, never after: a click may open another page.
    pub fn before_effect(&self) -> Result<(), String> {
        self.going()?;
        self.before_effect.as_ref().map_or(Ok(()), |check| check())
    }

    /// With the approval of the call, asked again right before each effect.
    pub fn with_before_effect(going: BrowserActionCheck, before_effect: BrowserActionCheck) -> Self {
        Self { going, before_effect: Some(before_effect) }
    }
}

impl From<&BrowserActionCheck> for PageActionChecks {
    fn from(going: &BrowserActionCheck) -> Self {
        Self { going: BrowserActionCheck::clone(going), before_effect: None }
    }
}

/// Aiden's isolated world (`worldName: "aiden-browser"`).
pub const BROWSER_ISOLATED_WORLD: &str = "aiden-browser";

/// `PLAYWRIGHT_OPTIONS`.
const PLAYWRIGHT_OPTIONS: &str = r#"{"isUnderTest":false,"sdkLanguage":"javascript","testIdAttributeName":"data-testid","stableRafCount":1,"browserName":"chromium","shouldPrependErrorPrefix":false,"isUtilityWorld":true,"customEngines":[]}"#;

fn engine_err(e: crate::engine::BrowserEngineError) -> String {
    match e {
        crate::engine::BrowserEngineError::CommandFailed(message) => message,
        other => other.to_string(),
    }
}

/// `evaluate(tab, expression, signal, isolated = true)`: installs Playwright's injected runtime in
/// the isolated world of the current document once, then evaluates `expression` there.
pub fn isolated_evaluate(engine: &dyn BrowserEngine, tab_id: &str, expression: &str) -> Result<Value, String> {
    let installed = engine
        .interact(
            tab_id,
            "evaluate",
            json!({ "expression": "Boolean(globalThis.__aidenPlaywright)", "world": BROWSER_ISOLATED_WORLD }),
        )
        .map_err(engine_err)?;
    if installed.get("value").and_then(Value::as_bool) != Some(true) {
        let install = format!(
            "(() => {{ const module = {{exports:{{}}}}; {PLAYWRIGHT_INJECTED_SOURCE}\n globalThis.__aidenPlaywright = new (module.exports.InjectedScript())(globalThis, {PLAYWRIGHT_OPTIONS}); }})()"
        );
        engine
            .interact(tab_id, "evaluate", json!({ "expression": install, "world": BROWSER_ISOLATED_WORLD }))
            .map_err(engine_err)?;
    }
    let value = engine
        .interact(tab_id, "evaluate", json!({ "expression": expression, "world": BROWSER_ISOLATED_WORLD }))
        .map_err(engine_err)?;
    Ok(value.get("value").cloned().unwrap_or(Value::Null))
}

fn text_field<'a>(command: &'a Value, key: &str, label: &str, max: usize) -> Result<Option<&'a str>, String> {
    match command.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.chars().count() <= max => Ok(Some(s)),
        Some(_) => Err(format!("Invalid {label}.")),
    }
}

/// `target(tab, command)`: the page expression for the command's element.
pub fn target_expression(command: &Value) -> Result<String, String> {
    target_expression_with_boundary(command, false)
}

/// The page expression for a Bot's locator: Playwright resolves it in Aiden's isolated world
/// through `browserBoundaryLocatorExpression`, so a locator cannot read a secret field's value
/// or state.
pub fn boundary_target_expression(command: &Value) -> Result<String, String> {
    target_expression_with_boundary(command, true)
}

fn target_expression_with_boundary(command: &Value, boundary: bool) -> Result<String, String> {
    let given =
        ["ref", "selector", "locator"].iter().filter(|k| command.get(**k).is_some_and(|v| !v.is_null())).count();
    if given > 1 {
        return Err("Provide exactly one element reference, selector, or locator.".to_owned());
    }
    if command.get("ref").is_some_and(|v| !v.is_null()) {
        // Element references belong to the engine's own snapshot of this document.
        return Err("This element reference is stale. Take a new snapshot.".to_owned());
    }
    let locator = match text_field(command, "locator", "selector", 4_000)? {
        Some(locator) => Some(locator),
        None => text_field(command, "selector", "selector", 4_000)?,
    };
    Ok(match locator {
        Some(locator) if boundary => browser_boundary_locator_expression(locator),
        Some(locator) => format!(
            "globalThis.__aidenPlaywright.querySelector(globalThis.__aidenPlaywright.parseSelector({}),document,true)",
            serde_json::to_string(locator).unwrap_or_default()
        ),
        None => "document.activeElement".to_owned(),
    })
}

fn has_target(command: &Value) -> bool {
    ["ref", "selector", "locator"].iter().any(|k| command.get(*k).is_some_and(|v| !v.is_null()))
}

fn sleep_ms(ms: u64) {
    // Polling pause between page reads; a spurious early wake only polls once more.
    std::thread::park_timeout(std::time::Duration::from_millis(ms));
}

/// Monotonic time for action timeouts, through the shared `aiden_core::Clock` seam.
fn monotonic() -> std::time::Duration {
    use aiden_core::Clock as _;
    static CLOCK: std::sync::OnceLock<aiden_core::SystemClock> = std::sync::OnceLock::new();
    CLOCK.get_or_init(aiden_core::SystemClock::new).monotonic()
}

/// `elementPoint(tab, command, signal, pinClickTarget)`: retries until the element is visible,
/// enabled and the topmost hit at its centre, or the action timeout passes.
pub fn element_point(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &BrowserActionCheck,
    pin_click_target: bool,
) -> Result<(f64, f64), String> {
    element_point_with_boundary(engine, tab_id, command, &check.into(), pin_click_target, false)
}

/// [`element_point`] with a Bot's locator boundary: the locator runs through
/// `boundary_target_expression`, a covered target uses the Bot's refusal sentence, and boundary
/// refusals reach the caller as their clean sentence.
pub fn element_point_with_boundary(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &PageActionChecks,
    pin_click_target: bool,
    boundary: bool,
) -> Result<(f64, f64), String> {
    let target = target_expression_with_boundary(command, boundary)?;
    let timeout = browser_bounded_number(
        Some(command.get("timeoutMs").and_then(Value::as_f64).unwrap_or(15_000.0)),
        1.0,
        60_000.0,
        "Action timeout",
    )?;
    let covered = if boundary {
        format!("throw new Error({})", serde_json::to_string(BROWSER_COVERED_TARGET).unwrap_or_default())
    } else {
        "throw new Error('Another element covers the target: '+(hit.hitTargetDescription||''))".to_owned()
    };
    let expression = format!(
        "(() => {{ const e={target}; if(!e||!e.isConnected) throw new Error('Element no longer exists; take a new snapshot.'); const injected=globalThis.__aidenPlaywright; if(!injected.elementState(e,'visible').matches||!injected.elementState(e,'enabled').matches) throw new Error('Element is hidden or disabled.'); e.scrollIntoView({{block:'center',inline:'center'}}); const r=e.getBoundingClientRect(); const x=r.x+r.width/2,y=r.y+r.height/2; const hit=injected.expectHitTarget({{x,y}},e); if(hit!=='done') {{ {covered} }} {} return {{x,y}}; }})()",
        if pin_click_target { "globalThis.__aidenClickTarget=e;" } else { "" }
    );
    let end = monotonic() + std::time::Duration::from_millis(timeout as u64);
    let mut failure: Option<String> = None;
    while monotonic() < end {
        check.before_effect()?;
        match isolated_evaluate(engine, tab_id, &expression) {
            Ok(point) => {
                let x = point.get("x").and_then(Value::as_f64);
                let y = point.get("y").and_then(Value::as_f64);
                if let (Some(x), Some(y)) = (x, y) {
                    return Ok((x, y));
                }
                failure = Some("Browser target did not become actionable before timeout.".to_owned());
            }
            Err(error) => {
                check.going()?;
                let refused = boundary_refusal_of(&error);
                if refused != error {
                    return Err(refused);
                }
                let lower = error.to_lowercase();
                if ["strict mode violation", "parsing selector", "unknown engine", "invalid selector"]
                    .iter()
                    .any(|needle| lower.contains(needle))
                {
                    return Err(error);
                }
                failure = Some(error);
            }
        }
        sleep_ms(100);
    }
    Err(failure.unwrap_or_else(|| "Browser target did not become actionable before timeout.".to_owned()))
}

/// `send(tab, "Input.dispatch*Event", { type: down }, signal)`: an agent's down event runs on its
/// own thread so the action settles as soon as it is interrupted or aborted while the engine has
/// not answered yet (`browserDeadline(sendCommand, 15_000, signal)`). The event itself is already
/// on its way to the page; the caller's `finally` still sends the matching up event.
fn dispatch_down(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    check: &PageActionChecks,
    send: impl FnOnce(&dyn BrowserEngine) -> Result<(), crate::engine::BrowserEngineError> + Send + 'static,
) -> Result<(), String> {
    check.going()?;
    let engine = std::sync::Arc::clone(engine);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(tx.send(send(engine.as_ref()).map_err(engine_err))));
    let end = monotonic() + std::time::Duration::from_millis(15_000);
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(10)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("Browser action failed.".to_owned()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                check.going()?;
                if monotonic() >= end {
                    return Err("Browser action timed out.".to_owned());
                }
            }
        }
    }
}

/// `tab.lastCursor`: where the agent cursor last stood on each tab.
static LAST_CURSOR: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (f64, f64)>>> =
    std::sync::LazyLock::new(Default::default);

/// `showAgentCursor(tab, point)`: while an agent action controls the tab, a fixed, inert pointer
/// (`[data-aiden-browser-cursor]`, aria-hidden) glides from the last point to `point` in Aiden's
/// isolated world, over 120 ms unless the page prefers reduced motion.
pub fn show_agent_cursor(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    point: (f64, f64),
    check: &PageActionChecks,
) -> Result<(), String> {
    let x = browser_bounded_number(Some(point.0), 0.0, 8192.0, "Cursor X")?;
    let y = browser_bounded_number(Some(point.1), 0.0, 8192.0, "Cursor Y")?;
    let previous = {
        let mut cursors = LAST_CURSOR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cursors.insert(tab_id.to_owned(), (x, y)).unwrap_or((x, y))
    };
    let animate = isolated_evaluate(
        engine,
        tab_id,
        &format!(
            "(()=>{{globalThis.__aidenCursorElement?.remove();const cursor=document.createElement('div');cursor.setAttribute('aria-hidden','true');cursor.setAttribute('data-aiden-browser-cursor','');Object.assign(cursor.style,{{position:'fixed',left:'0',top:'0',width:'22px',height:'28px',pointerEvents:'none',zIndex:'2147483647',transform:'translate({px}px,{py}px)',filter:'drop-shadow(0 1px 2px rgba(0,0,0,.25))'}});const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');svg.setAttribute('viewBox','0 0 22 28');svg.setAttribute('width','22');svg.setAttribute('height','28');const shape=document.createElementNS('http://www.w3.org/2000/svg','path');shape.setAttribute('d','M2 1 L2 21 L7 16 L11 25 L15 23 L11 14 L19 14 Z');shape.setAttribute('fill','white');shape.setAttribute('stroke','#222');shape.setAttribute('stroke-width','1.5');svg.append(shape);cursor.append(svg);document.documentElement.append(cursor);globalThis.__aidenCursorElement=cursor;const animate=!matchMedia('(prefers-reduced-motion: reduce)').matches;cursor.style.transition=animate?'transform 120ms ease-out':'none';requestAnimationFrame(()=>{{cursor.style.transform='translate({x}px,{y}px)';}});return animate;}})()",
            px = previous.0,
            py = previous.1,
        ),
    )?;
    if animate.as_bool() == Some(true) {
        let end = monotonic() + std::time::Duration::from_millis(120);
        while monotonic() < end {
            check.going()?;
            sleep_ms(10);
        }
    }
    Ok(())
}

/// `removeAgentCursor(tab)`: cleanup bypasses an interrupted action's signal so a person's takeover
/// never leaves the agent cursor behind. Failures are ignored.
pub fn remove_agent_cursor(engine: &dyn BrowserEngine, tab_id: &str) {
    drop(engine.interact(
        tab_id,
        "evaluate",
        json!({ "expression": "globalThis.__aidenCursorElement?.remove();delete globalThis.__aidenCursorElement;", "world": BROWSER_ISOLATED_WORLD }),
    ));
}

/// The `click` command: trusted mouse input at the target's centre (or at `x`/`y`). An agent's
/// click (`agent`) shows the agent cursor first.
pub fn click(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    command: &Value,
    check: &BrowserActionCheck,
    agent: bool,
) -> Result<(), String> {
    click_with_boundary(engine, tab_id, command, &check.into(), agent, false)
}

#[allow(clippy::too_many_arguments)]
fn click_with_boundary(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    command: &Value,
    check: &PageActionChecks,
    agent: bool,
    boundary: bool,
) -> Result<(), String> {
    let targeted = has_target(command);
    if targeted && (command.get("x").is_some() || command.get("y").is_some()) {
        return Err("Provide one click target.".to_owned());
    }
    let (x, y) = if targeted {
        element_point_with_boundary(engine.as_ref(), tab_id, command, check, true, boundary)?
    } else {
        (
            browser_bounded_number(command.get("x").and_then(Value::as_f64), 0.0, 8192.0, "Click X")?,
            browser_bounded_number(command.get("y").and_then(Value::as_f64), 0.0, 8192.0, "Click Y")?,
        )
    };
    check.going()?;
    let button = command.get("button").and_then(Value::as_str).unwrap_or("left").to_owned();
    if !["left", "right", "middle"].contains(&button.as_str()) {
        return Err("Invalid mouse button.".to_owned());
    }
    let click_count = browser_bounded_number(
        Some(command.get("clickCount").and_then(Value::as_f64).unwrap_or(1.0)),
        1.0,
        3.0,
        "Click count",
    )? as i32;
    let point = json!({ "x": x, "y": y });
    let result = (|| {
        if agent {
            show_agent_cursor(engine.as_ref(), tab_id, (x, y), check)?;
        }
        check.before_effect()?;
        engine.send_mouse(tab_id, "move", x as f32, y as f32, &button, 0, 0).map_err(engine_err)?;
        check.going()?;
        if targeted {
            // Hover can move the target or open an overlay. Recheck the pinned element after the
            // move, then guard the actual trusted input events.
            let covered = if boundary {
                format!(
                    "throw new Error({})",
                    serde_json::to_string(BROWSER_COVERED_OR_MOVED_TARGET).unwrap_or_default()
                )
            } else {
                "throw new Error('Another element covers the target or it moved: '+guard)".to_owned()
            };
            let moved = isolated_evaluate(
                engine.as_ref(),
                tab_id,
                &format!(
                    "(() => {{ const node=globalThis.__aidenClickTarget; globalThis.__aidenClickGuard?.stop(); const guard=globalThis.__aidenPlaywright.setupHitTargetInterceptor(node,'mouse',{point},false); if(typeof guard==='string'){{ {covered} }} globalThis.__aidenClickGuard=guard; }})()"
                ),
            );
            if let Err(error) = moved {
                let refused = boundary_refusal_of(&error);
                return Err(if refused != error { refused } else { error });
            }
        }
        check.before_effect()?;
        let (down_tab, down_button) = (tab_id.to_owned(), button.clone());
        let pressed = dispatch_down(engine, check, move |engine| {
            engine.send_mouse(&down_tab, "down", x as f32, y as f32, &down_button, 0, click_count)
        })
        .and_then(|()| check.going());
        // `finally`: the release is cleanup and is sent even after an interruption.
        let released = engine.send_mouse(tab_id, "up", x as f32, y as f32, &button, 0, click_count).map_err(engine_err);
        pressed?;
        released
    })();
    // A cancelled click never leaves an interceptor blocking the person's next input.
    let hit = if targeted {
        isolated_evaluate(
            engine.as_ref(),
            tab_id,
            "(() => { const guard=globalThis.__aidenClickGuard;delete globalThis.__aidenClickGuard;delete globalThis.__aidenClickTarget;return guard?.stop()??'done'; })()",
        )
        .ok()
    } else {
        None
    };
    result?;
    if let Some(hit) = hit
        && !hit.is_null()
        && hit != Value::String("done".to_owned())
    {
        return Err("Another element covered the target during the click. Take a fresh snapshot.".to_owned());
    }
    Ok(())
}

/// `press(tab, key, modifiers)`: `Control+Shift+K`-style chords and the `modifiers` list become
/// one trusted keyDown (with its text for an unmodified printable key, `\r` for Enter) and, in
/// `finally`, the matching keyUp, so an interrupted press never leaves its key held.
pub fn press(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    command: &Value,
    check: &BrowserActionCheck,
) -> Result<(), String> {
    press_with_boundary(engine, tab_id, command, &check.into(), false)
}

fn press_with_boundary(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    command: &Value,
    check: &PageActionChecks,
    boundary: bool,
) -> Result<(), String> {
    if boundary {
        let key_input = command.get("key").and_then(Value::as_str).unwrap_or_default();
        let listed: Vec<String> = command
            .get("modifiers")
            .and_then(Value::as_array)
            .map(|names| names.iter().map(|n| n.as_str().unwrap_or_default().to_owned()).collect())
            .unwrap_or_default();
        let names: Vec<&str> = listed.iter().map(String::as_str).collect();
        if browser_key_inserts_text(key_input, &names) {
            let guard = format!(
                "(()=>{{{BROWSER_SENSITIVE_FIELD_SOURCE}{}return true;}})()",
                browser_typing_guard_source("null")
            );
            if let Err(error) = isolated_evaluate(engine.as_ref(), tab_id, &guard) {
                return Err(boundary_refusal_of(&error));
            }
        }
    }
    let input = match command.get("key") {
        Some(Value::String(s)) if !s.is_empty() && s.chars().count() <= 100 => s.clone(),
        _ => return Err("Invalid keyboard key.".to_owned()),
    };
    let mut parts: Vec<&str> = input.split('+').collect();
    let key = parts.pop().unwrap_or_default().to_owned();
    let listed: Vec<String> = command
        .get("modifiers")
        .and_then(Value::as_array)
        .map(|names| names.iter().map(|n| n.as_str().unwrap_or_default().to_owned()).collect())
        .unwrap_or_default();
    // CDP bits (Alt 1, Control 2, Meta 4, Shift 8) mapped onto the engine's input bits.
    let mut modifiers = 0u32;
    for name in parts.iter().map(|p| (*p).to_owned()).chain(listed) {
        modifiers |= match name.as_str() {
            "Alt" => 1 << 2,
            "Control" | "Ctrl" => 1 << 1,
            "Meta" | "Command" => 1 << 3,
            "Shift" => 1 << 0,
            _ => return Err("Unsupported keyboard modifier.".to_owned()),
        };
    }
    const NAMED: [&str; 14] = [
        "Enter",
        "Tab",
        "Escape",
        "Backspace",
        "Delete",
        "ArrowLeft",
        "ArrowUp",
        "ArrowRight",
        "ArrowDown",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Space",
    ];
    if !NAMED.contains(&key.as_str()) && key.chars().count() != 1 {
        return Err("Unsupported keyboard key.".to_owned());
    }
    let key = if key == "Space" { " ".to_owned() } else { key };
    let text = if key.chars().count() == 1 && modifiers == 0 {
        Some(key.clone())
    } else if key == "Enter" {
        Some("\r".to_owned())
    } else {
        None
    };
    check.before_effect()?;
    let (down_tab, down_key) = (tab_id.to_owned(), key.clone());
    let pressed = dispatch_down(engine, check, move |engine| {
        engine.send_key(&down_tab, "down", &down_key, text.as_deref(), modifiers)
    })
    .and_then(|()| check.going());
    let released = engine.send_key(tab_id, "up", &key, None, modifiers).map_err(engine_err);
    pressed?;
    released
}

/// One page action of `runCommand` (`click`, `type`, `press`, `scroll`, `wait`, or `evaluate` in
/// the page's main world), run inside the tab's action queue. An agent's action (`agent`) shows
/// the agent cursor while it runs and always removes it when it settles (`removeAgentCursor` in
/// `finally`).
pub fn run_page_action(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    action: &str,
    params: Value,
    check: &PageActionChecks,
    agent: bool,
) -> Result<Value, String> {
    run_page_action_with_boundary(engine, tab_id, action, params, check, agent, false)
}

/// [`run_page_action`] with the Bot credential boundary active: locators run through
/// `boundary_target_expression`, typing and text-inserting key presses are refused in password,
/// one-time code and card fields, and covered-target refusals keep the Bot's sentence.
pub fn run_page_action_with_boundary(
    engine: &std::sync::Arc<dyn BrowserEngine>,
    tab_id: &str,
    action: &str,
    params: Value,
    check: &PageActionChecks,
    agent: bool,
    boundary: bool,
) -> Result<Value, String> {
    if boundary && matches!(action, "evaluate" | "grab" | "annotate" | "record_start" | "record_stop") {
        return Err(BROWSER_BOUNDARY_ACTION_REFUSED.to_owned());
    }
    let result = match action {
        "click" => click_with_boundary(engine, tab_id, &params, check, agent, boundary).map(|()| Value::Null),
        "type" => {
            type_text_with_boundary(engine.as_ref(), tab_id, &params, check, agent, boundary).map(|()| Value::Null)
        }
        "press" => press_with_boundary(engine, tab_id, &params, check, boundary).map(|()| Value::Null),
        "wait" => wait_with_boundary(engine.as_ref(), tab_id, &params, check, boundary).map(|()| Value::Null),
        "scroll" => {
            scroll_with_boundary(engine.as_ref(), tab_id, &params, check, agent, boundary).map(|()| Value::Null)
        }
        other => engine.interact(tab_id, other, params).map_err(engine_err),
    };
    if agent {
        remove_agent_cursor(engine.as_ref(), tab_id);
    }
    result
}

/// The `type` command: focus an editable target (selecting its content with `clear`) and insert
/// the text (`Input.insertText`), or press Backspace to clear it.
pub fn type_text(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &BrowserActionCheck,
    agent: bool,
) -> Result<(), String> {
    type_text_with_boundary(engine, tab_id, command, &check.into(), agent, false)
}

fn type_text_with_boundary(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &PageActionChecks,
    agent: bool,
    boundary: bool,
) -> Result<(), String> {
    let text = match command.get("text") {
        Some(Value::String(s)) => s.clone(),
        _ => return Err("Invalid browser input.".to_owned()),
    };
    if has_target(command) {
        let point = element_point_with_boundary(engine, tab_id, command, check, false, boundary)?;
        if agent {
            show_agent_cursor(engine, tab_id, point, check)?;
        }
    }
    check.going()?;
    let target = target_expression_with_boundary(command, boundary)?;
    let clear = command.get("clear").and_then(Value::as_bool) == Some(true);
    let guard = if boundary {
        format!(
            "{}if(__aidenSensitive(e))throw new Error({});",
            BROWSER_SENSITIVE_FIELD_SOURCE,
            serde_json::to_string(BROWSER_SENSITIVE_TYPING_REFUSED).unwrap_or_default()
        )
    } else {
        String::new()
    };
    let focused_guard = if boundary { browser_typing_guard_source("e") } else { String::new() };
    let expression = format!(
        "(()=>{{const e={target};if(!e)throw new Error('Input not found');{guard}if(!globalThis.__aidenPlaywright.elementState(e,'editable').matches)throw new Error('Target is not editable or is read-only');e.focus();{focused_guard}{}}})()",
        if clear {
            "if('select' in e)e.select();else {const range=document.createRange();range.selectNodeContents(e);const selection=getSelection();selection.removeAllRanges();selection.addRange(range);}"
        } else {
            ""
        }
    );
    check.before_effect()?;
    if let Err(error) = isolated_evaluate(engine, tab_id, &expression) {
        return Err(if boundary { boundary_refusal_of(&error) } else { error });
    }
    check.before_effect()?;
    if clear && text.is_empty() {
        engine.interact(tab_id, "press", json!({ "key": "Backspace" })).map_err(engine_err)?;
    } else {
        // `Input.insertText`: the focused editable gets the text as one trusted insertion. The world is
        // there since the step above, so this is one message: nothing comes between it and the check.
        let insert =
            format!("document.execCommand('insertText', false, {})", serde_json::to_string(&text).unwrap_or_default());
        engine
            .interact(tab_id, "evaluate", json!({ "expression": insert, "world": BROWSER_ISOLATED_WORLD }))
            .map_err(engine_err)?;
    }
    Ok(())
}

/// `wait(tab, input)`: poll every 100 ms until every given condition holds.
pub fn wait(engine: &dyn BrowserEngine, tab_id: &str, input: &Value, check: &BrowserActionCheck) -> Result<(), String> {
    wait_with_boundary(engine, tab_id, input, &check.into(), false)
}

fn wait_with_boundary(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    input: &Value,
    check: &PageActionChecks,
    boundary: bool,
) -> Result<(), String> {
    let timeout = browser_bounded_number(
        Some(input.get("timeoutMs").and_then(Value::as_f64).unwrap_or(15_000.0)),
        1.0,
        60_000.0,
        "Wait timeout",
    )?;
    let present = |k: &str| input.get(k).is_some_and(|v| !v.is_null() && v != &Value::Bool(false) && v != "");
    if !present("selector")
        && !present("locator")
        && input.get("text").is_none_or(Value::is_null)
        && !present("urlIncludes")
        && !present("readiness")
    {
        return Err("Provide at least one browser wait condition.".to_owned());
    }
    let target = if present("selector") || present("locator") {
        Some(target_expression_with_boundary(input, boundary)?)
    } else {
        None
    };
    let text = text_field(input, "text", "wait text", 4_000)?;
    let url = text_field(input, "urlIncludes", "wait URL", 4_000)?;
    let expression = format!(
        "(()=>{{return {} && {} && {} && {};}})()",
        target.map_or_else(|| "true".to_owned(), |t| format!("Boolean({t})")),
        text.map_or_else(
            || "true".to_owned(),
            |t| format!("(document.body?.innerText||'').includes({})", serde_json::to_string(t).unwrap_or_default())
        ),
        url.map_or_else(
            || "true".to_owned(),
            |u| format!("location.href.includes({})", serde_json::to_string(u).unwrap_or_default())
        ),
        if present("readiness") { "document.readyState!=='loading'" } else { "true" },
    );
    let end = monotonic() + std::time::Duration::from_millis(timeout as u64);
    while monotonic() < end {
        check.going()?;
        match isolated_evaluate(engine, tab_id, &expression) {
            Ok(ready) if ready.as_bool() == Some(true) => return Ok(()),
            Ok(_) => {}
            Err(error) => {
                check.going()?;
                if boundary {
                    let refused = boundary_refusal_of(&error);
                    if refused != error {
                        return Err(refused);
                    }
                }
                if error.to_lowercase().contains("selector") {
                    return Err(error);
                }
            }
        }
        sleep_ms(100);
    }
    Err("Browser wait timed out before all conditions matched.".to_owned())
}

/// The `scroll` command: a trusted wheel event at the target's centre (or `x`/`y`, default 200).
pub fn scroll(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &BrowserActionCheck,
    agent: bool,
) -> Result<(), String> {
    scroll_with_boundary(engine, tab_id, command, &check.into(), agent, false)
}

fn scroll_with_boundary(
    engine: &dyn BrowserEngine,
    tab_id: &str,
    command: &Value,
    check: &PageActionChecks,
    agent: bool,
    boundary: bool,
) -> Result<(), String> {
    let (x, y) = if command.get("selector").is_some() || command.get("locator").is_some() {
        element_point_with_boundary(engine, tab_id, command, check, false, boundary)?
    } else {
        (
            command.get("x").and_then(Value::as_f64).unwrap_or(200.0),
            command.get("y").and_then(Value::as_f64).unwrap_or(200.0),
        )
    };
    check.going()?;
    let x = browser_bounded_number(Some(x), 0.0, 8192.0, "Scroll X")?;
    let y = browser_bounded_number(Some(y), 0.0, 8192.0, "Scroll Y")?;
    let dx = browser_bounded_number(
        command.get("deltaX").and_then(Value::as_f64),
        -100_000.0,
        100_000.0,
        "Horizontal scroll",
    )?;
    let dy = browser_bounded_number(
        command.get("deltaY").and_then(Value::as_f64),
        -100_000.0,
        100_000.0,
        "Vertical scroll",
    )?;
    if agent {
        show_agent_cursor(engine, tab_id, (x, y), check)?;
    }
    check.before_effect()?;
    engine.send_wheel(tab_id, x as f32, y as f32, dx as i32, dy as i32, 0).map_err(engine_err)
}
