//! Annotate's in-page picker (`main/services/browser/service.ts` `pick` and
//! `sanitizeAnnotation`).
//!
//! The picker is TS's own script, run in the page's world (it reads React fibers for source
//! hints, so whatever it reports is page evidence, never the person's comment, edits or drawing).
//! The engine runs one RPC at a time, so the picker's promise is started once and its result
//! parked; [`poll_annotation_picker`] reads it without waiting for the person's click.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::core_helpers::{browser_bounded_number, browser_display_url, browser_url};
use crate::engine::{BrowserEngine, BrowserEngineError};
use crate::types::{BrowserAnnotation, BrowserBounds, BrowserElement};

/// The body of TS `pick`'s `new Promise((resolve,reject)=>{…})`, byte for byte.
const PICKER_BODY: &str = r#"
      globalThis.__aidenPickerCancel?.(); const overlay=document.createElement('div'); Object.assign(overlay.style,{position:'fixed',pointerEvents:'none',zIndex:'2147483647',outline:'2px solid #888',background:'rgba(128,128,128,.12)',borderRadius:'4px'}); document.documentElement.append(overlay);
      let timer; const suppress=e=>{e.preventDefault();e.stopImmediatePropagation();};const pointerEvents=['pointerdown','mousedown','pointerup','mouseup'];const cleanup=()=>{clearTimeout(timer);overlay.remove();document.removeEventListener('pointermove',move,true);document.removeEventListener('click',click,true);document.removeEventListener('keydown',key,true);for(const name of pointerEvents)document.removeEventListener(name,suppress,true);delete globalThis.__aidenPickerCancel;};
      const cancel=()=>{cleanup();resolve(null);}; globalThis.__aidenPickerCancel=cancel;
      const move=e=>{const target=e.composedPath().find(node=>node instanceof Element)||e.target;const r=target.getBoundingClientRect();Object.assign(overlay.style,{left:r.x+'px',top:r.y+'px',width:r.width+'px',height:r.height+'px'});};
      const key=e=>{if(e.key==='Escape'||e.key==='.'&&(e.metaKey||e.ctrlKey)){e.preventDefault();e.stopImmediatePropagation();cancel();}};
      const selectorFor=element=>{const sections=[];let target=element;while(target){const root=target.getRootNode();const pieces=[];for(let current=target;current;current=current.parentElement){if(current.id&&root.querySelectorAll('#'+CSS.escape(current.id)).length===1){pieces.unshift('#'+CSS.escape(current.id));break;}const siblings=current.parentElement?[...current.parentElement.children].filter(sibling=>sibling.localName===current.localName):[current];pieces.unshift(CSS.escape(current.localName)+':nth-of-type('+(siblings.indexOf(current)+1)+')');}sections.unshift(pieces.join(' > '));target=root instanceof ShadowRoot?root.host:null;}return sections.join(' >> ');};
      const click=e=>{e.preventDefault();e.stopImmediatePropagation();const el=e.composedPath().find(node=>node instanceof Element)||e.target,r=el.getBoundingClientRect();const attrs={};for(const a of [...el.attributes].slice(0,20)){if(!/^on/i.test(a.name)&&a.name!=='value')attrs[a.name]=a.value.slice(0,500);} const style=getComputedStyle(el);for(const name of ['font-family','font-size','font-weight','line-height','color','background-color','opacity','border-radius','border-color','border-width','border-style','width','height','padding','margin','gap','display'])attrs['style:'+name]=style.getPropertyValue(name);let source=[];try{let fiber=el[Object.keys(el).find(k=>k.startsWith('__reactFiber$'))];for(let i=0;fiber&&i<8;i++,fiber=fiber.return){const t=fiber.type;const name=typeof t==='function'?(t.displayName||t.name):typeof t==='string'?t:'';const debug=fiber._debugSource||fiber._debugOwner?._debugSource;const stack=fiber._debugStack?.stack;if(name||debug||stack)source.push({component:name,file:debug?.fileName,line:debug?.lineNumber,stack:typeof stack==='string'?stack.slice(0,1500):undefined});}}catch{}const selector=selectorFor(el);const value={url:location.href,selectedText:(window.getSelection()?.toString()||'').slice(0,10000),elements:[{ref:'pick',tag:el.tagName.toLowerCase(),role:el.getAttribute('role')||undefined,text:(el.getAttribute('aria-label')||el.innerText||'').slice(0,2000),selector,bounds:{x:r.x,y:r.y,width:r.width,height:r.height},attributes:attrs,source:JSON.stringify(source)}],regions:[],strokes:[],comment:''};cleanup();resolve(value);};
      document.addEventListener('pointermove',move,true);document.addEventListener('click',click,true);document.addEventListener('keydown',key,true);for(const name of pointerEvents)document.addEventListener(name,suppress,true);timer=setTimeout(cancel,60000);
    "#;

/// `executeJavaScript("globalThis.__aidenPickerCancel?.()")`.
pub const ANNOTATION_PICKER_CANCEL_SCRIPT: &str = "globalThis.__aidenPickerCancel?.()";

/// Starts TS's picker promise and parks what it resolves to.
pub fn annotation_picker_start_script() -> String {
    format!(
        "(() => {{ const box = {{ done: false, value: null }}; globalThis.__aidenPickerBox = box; \
         new Promise((resolve,reject)=>{{{PICKER_BODY}}}).then((value) => {{ box.done = true; box.value = value; }}, \
         () => {{ box.done = true; box.value = null; }}); return true; }})()"
    )
}

const POLL_SCRIPT: &str = r#"(() => {
  const box = globalThis.__aidenPickerBox;
  if (!box) return { state: "gone" };
  if (!box.done) return { state: "waiting" };
  delete globalThis.__aidenPickerBox;
  return { state: "done", value: box.value };
})()"#;

/// What one [`poll_annotation_picker`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationPick {
    /// No click yet.
    Waiting,
    /// The picker resolved: the raw page value, `None` when it was cancelled (Escape, ⌘., or
    /// the 60s timeout).
    Done(Option<Value>),
    /// The document went away (navigation): the picker is gone.
    Gone,
}

fn evaluate(engine: &dyn BrowserEngine, tab_id: &str, expression: &str) -> Result<Value, BrowserEngineError> {
    let reply = engine.interact(tab_id, "evaluate", serde_json::json!({ "expression": expression }))?;
    Ok(reply.get("value").cloned().unwrap_or(Value::Null))
}

/// `pick`, first half: installs the picker in the page.
pub fn start_annotation_picker(engine: &dyn BrowserEngine, tab_id: &str) -> Result<(), BrowserEngineError> {
    match evaluate(engine, tab_id, &annotation_picker_start_script())? {
        Value::Bool(true) => Ok(()),
        _ => Err(BrowserEngineError::CommandFailed("The annotation picker could not start on this page.".to_owned())),
    }
}

/// Reads the parked picker result without waiting.
pub fn poll_annotation_picker(engine: &dyn BrowserEngine, tab_id: &str) -> Result<AnnotationPick, BrowserEngineError> {
    let reply = evaluate(engine, tab_id, POLL_SCRIPT)?;
    Ok(match reply.get("state").and_then(Value::as_str) {
        Some("waiting") => AnnotationPick::Waiting,
        Some("done") => AnnotationPick::Done(reply.get("value").filter(|v| v.is_object()).cloned()),
        _ => AnnotationPick::Gone,
    })
}

/// `executeJavaScript("globalThis.__aidenPickerCancel?.()")`.
pub fn cancel_annotation_picker(engine: &dyn BrowserEngine, tab_id: &str) -> Result<(), BrowserEngineError> {
    evaluate(engine, tab_id, ANNOTATION_PICKER_CANCEL_SCRIPT).map(drop)
}

/// TS `text(value, label, max)`.
fn text(value: Option<&Value>, label: &str, max: usize) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(s) if s.encode_utf16().count() <= max => Ok(s.to_owned()),
        _ => Err(format!("Invalid {label}.")),
    }
}

/// `String.prototype.slice(0, max)` over UTF-16 units.
fn slice_utf16(value: &str, max: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// TS `boundedBounds`.
pub fn bounded_bounds(value: Option<&Value>) -> Result<BrowserBounds, String> {
    let field = |name: &str| number(value.and_then(|v| v.get(name)));
    Ok(BrowserBounds {
        x: js_round(browser_bounded_number(field("x"), -20_000.0, 20_000.0, "X")?),
        y: js_round(browser_bounded_number(field("y"), -20_000.0, 20_000.0, "Y")?),
        width: js_round(browser_bounded_number(field("width"), 1.0, 8_192.0, "Width")?),
        height: js_round(browser_bounded_number(field("height"), 1.0, 8_192.0, "Height")?),
    })
}

/// `Math.round`.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// A picked annotation after `sanitizeAnnotation`, with its `selectedText`.
#[derive(Debug, Clone, PartialEq)]
pub struct PickedAnnotation {
    /// The sanitized annotation (no comment, regions or strokes: those are the person's).
    pub annotation: BrowserAnnotation,
    /// The page's selected text when the pick was made.
    pub selected_text: Option<String>,
}

/// `pick`'s `sanitizeAnnotation({ url: browserDisplayUrl(wc.getURL()), elements, selectedText,
/// comment: "", regions: [], strokes: [] })`.
pub fn sanitize_picked_annotation(page_url: &str, picked: &Value) -> Result<PickedAnnotation, String> {
    let raw = serde_json::to_string(picked).map_err(|e| e.to_string())?;
    if raw.len() > 12_000_000 {
        return Err("Browser annotation is too large.".to_owned());
    }
    let mut elements = Vec::new();
    for element in picked.get("elements").and_then(Value::as_array).into_iter().flatten().take(50) {
        let mut attributes = BTreeMap::new();
        if let Some(map) = element.get("attributes").and_then(Value::as_object) {
            for (key, val) in map.iter().take(40) {
                attributes.insert(slice_utf16(key, 100), text(Some(val), "element attribute", 2_000)?);
            }
        }
        elements.push(BrowserElement {
            ref_id: text(element.get("ref"), "element ref", 100)?,
            tag: text(element.get("tag"), "element tag", 100)?,
            text: text(element.get("text"), "element text", 10_000)?,
            selector: text(element.get("selector"), "element selector", 4_000)?,
            bounds: bounded_bounds(element.get("bounds"))?,
            role: element.get("role").and_then(Value::as_str).map(|r| slice_utf16(r, 100)),
            source: element.get("source").and_then(Value::as_str).map(|s| slice_utf16(s, 8_000)),
            attributes: Some(attributes),
        });
    }
    let url = browser_display_url(&browser_url(&browser_display_url(page_url))?);
    let selected_text = picked.get("selectedText").and_then(Value::as_str).map(|s| slice_utf16(s, 10_000));
    Ok(PickedAnnotation {
        annotation: BrowserAnnotation {
            url,
            comment: String::new(),
            image: None,
            image_bounds: None,
            elements,
            regions: Vec::new(),
            strokes: Vec::new(),
        },
        selected_text,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn picked(bounds: Value) -> Value {
        json!({
            "url": "http://127.0.0.1:5000/page",
            "selectedText": "Save settings",
            "elements": [{
                "ref": "pick", "tag": "button", "role": "button", "text": "Save settings", "selector": "#save",
                "bounds": bounds,
                "attributes": { "id": "save", "style:color": "rgb(0, 0, 0)" },
                "source": "[]",
            }],
            "regions": [], "strokes": [], "comment": "",
        })
    }

    #[test]
    fn a_pick_is_sanitized_with_rounded_bounds_its_selected_text_and_the_tab_url() {
        let out = sanitize_picked_annotation(
            "http://127.0.0.1:5000/page",
            &picked(json!({ "x": 10.4, "y": 20.6, "width": 99.5, "height": 40.2 })),
        )
        .expect("sanitized");
        let element = &out.annotation.elements[0];
        assert_eq!(element.ref_id, "pick");
        assert_eq!(element.selector, "#save");
        assert_eq!(element.role.as_deref(), Some("button"));
        assert_eq!(element.bounds, BrowserBounds { x: 10.0, y: 21.0, width: 100.0, height: 40.0 });
        assert_eq!(
            element.attributes.as_ref().and_then(|a| a.get("style:color")).map(String::as_str),
            Some("rgb(0, 0, 0)")
        );
        assert_eq!(out.selected_text.as_deref(), Some("Save settings"));
        assert_eq!(out.annotation.url, "http://127.0.0.1:5000/page");
        assert!(
            out.annotation.comment.is_empty() && out.annotation.regions.is_empty() && out.annotation.strokes.is_empty()
        );
    }

    #[test]
    fn a_pick_out_of_bounds_or_with_a_missing_field_is_refused_with_the_service_message() {
        let far = picked(json!({ "x": 30000, "y": 0, "width": 10, "height": 10 }));
        assert_eq!(
            sanitize_picked_annotation("http://a.test/", &far).unwrap_err(),
            "X must be between -20000 and 20000."
        );
        let mut nameless = picked(json!({ "x": 0, "y": 0, "width": 10, "height": 10 }));
        nameless["elements"][0]["selector"] = json!(7);
        assert_eq!(sanitize_picked_annotation("http://a.test/", &nameless).unwrap_err(), "Invalid element selector.");
    }

    #[test]
    fn the_start_script_parks_the_picker_promise_and_keeps_the_cancel_hook() {
        let script = annotation_picker_start_script();
        assert!(script.contains("globalThis.__aidenPickerBox = box"));
        assert!(script.contains("globalThis.__aidenPickerCancel=cancel"));
        assert!(script.starts_with("(() => {") && script.ends_with("})()"));
    }
}
