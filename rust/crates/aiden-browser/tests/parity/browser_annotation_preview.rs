//! port-of: main/services/browser/annotation-preview.test.ts
//!
//! The TS test runs the emitted page expression in a `node:vm` context against a small CSSOM
//! boundary (`InlineStyle`, where shorthands expand and replace longhands). Here the same
//! expression runs in QuickJS against the same boundary, written in JS line for line, with the
//! same targets, computed values and Playwright selector shim. node:vm's `{ timeout: 20 }`
//! becomes a QuickJS interrupt budget: both stop the evaluation from outside mid-statement.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use aiden_browser::annotation_preview::{
    AnnotationPreviewExecutor, BrowserAnnotationPreview, BrowserAnnotationPreviewChange, BrowserAnnotationPreviewInput,
    StylePreviewDiff, build_browser_annotation_preview_apply_expression,
    build_browser_annotation_preview_reset_expression,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// `InlineStyle`, `element()` and `fixture()` from the TS test. The page sees `document`, `CSS`,
/// `getComputedStyle` and `__aidenPlaywright`; the test's own handles (`f.first`, `f.second`,
/// `f.targets`, `f.parsed`) live under `__fixture`.
const FIXTURE: &str = r###"
class InlineStyle {
  constructor() { this.values = new Map(); }
  get length() { return this.values.size; }
  item(index) { return [...this.values.keys()][index] ?? ""; }
  getPropertyValue(property) {
    if (property === "margin")
      return ["top", "right", "bottom", "left"]
        .map((side) => this.getPropertyValue(`margin-${side}`))
        .join(" ")
        .trim();
    return this.values.get(property)?.value ?? "";
  }
  getPropertyPriority(property) { return this.values.get(property)?.priority ?? ""; }
  setProperty(property, value, priority = "") {
    if (!value) {
      this.values.delete(property);
      return;
    }
    if (property === "margin") {
      for (const side of ["top", "right", "bottom", "left"])
        this.setProperty(`margin-${side}`, value, priority);
    } else this.values.set(property, { value, priority });
  }
  get cssText() {
    return [...this.values]
      .map(([property, item]) => `${property}: ${item.value}${item.priority ? " !important" : ""};`)
      .join(" ");
  }
  set cssText(value) {
    this.values.clear();
    for (const declaration of value.split(";")) {
      const colon = declaration.indexOf(":");
      if (colon < 0) continue;
      const property = declaration.slice(0, colon).trim();
      const input = declaration.slice(colon + 1).trim();
      this.setProperty(
        property,
        input.replace(/\s*!important$/, ""),
        input.endsWith("!important") ? "important" : "",
      );
    }
  }
}
function element(cssText = "", computed = {}) {
  const style = new InlineStyle();
  style.cssText = cssText;
  return { style, computed, isConnected: true };
}
const first = element("color: blue !important; margin-left: 6px;", { width: "120px", "font-size": "16px" });
const second = element("color: green;", { width: "220px" });
const targets = new Map([
  ["#first", [first]],
  ["#second", [second]],
  [".many", [first, second]],
]);
const parsed = [];
globalThis.document = { querySelectorAll: (selector) => targets.get(selector) ?? [] };
globalThis.CSS = {
  supports: (property, value) => !property.includes("unsupported") && value !== "not-valid-css",
};
globalThis.getComputedStyle = (target) => ({
  getPropertyValue: (property) =>
    target.style.getPropertyValue(property) || target.computed[property] || "",
});
globalThis.__aidenPlaywright = {
  parseSelector(selector) {
    parsed.push(selector);
    return selector;
  },
  querySelectorAll: (selector) => targets.get(selector) ?? [],
};
globalThis.__fixture = { first, second, targets, parsed };
"###;

enum Job {
    /// Evaluate; with `Some(budget)` the evaluation is interrupted after `budget` interrupt
    /// checks (node:vm `{ timeout }`).
    Eval(String, Option<u32>, mpsc::Sender<Result<Value, String>>),
}

/// The fixture's page context (`f.context`) on its own thread (QuickJS contexts are not `Send`).
struct Page {
    jobs: Mutex<mpsc::Sender<Job>>,
}

impl Page {
    fn fixture() -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            let runtime = rquickjs::Runtime::new().expect("runtime");
            let armed = Arc::new(AtomicBool::new(false));
            let checks = Arc::new(AtomicU32::new(0));
            let budget = Arc::new(AtomicU32::new(0));
            {
                let (armed, checks, budget) = (armed.clone(), checks.clone(), budget.clone());
                runtime.set_interrupt_handler(Some(Box::new(move || {
                    armed.load(Ordering::SeqCst)
                        && checks.fetch_add(1, Ordering::SeqCst) + 1 >= budget.load(Ordering::SeqCst)
                })));
            }
            let ctx = rquickjs::Context::full(&runtime).expect("context");
            ctx.with(|ctx| ctx.eval::<(), _>(FIXTURE).expect("fixture"));
            while let Ok(Job::Eval(code, limit, reply)) = rx.recv() {
                checks.store(0, Ordering::SeqCst);
                budget.store(limit.unwrap_or(0), Ordering::SeqCst);
                armed.store(limit.is_some(), Ordering::SeqCst);
                let result = ctx.with(|ctx| {
                    let wrapped = format!("JSON.stringify((() => {{ return ({code}); }})() ?? null)");
                    match ctx.eval::<String, _>(wrapped) {
                        Ok(s) => serde_json::from_str(&s).map_err(|e| e.to_string()),
                        Err(e) => {
                            let caught = ctx.catch();
                            Err(caught
                                .as_exception()
                                .and_then(|ex| ex.message())
                                .or_else(|| caught.as_string().and_then(|s| s.to_string().ok()))
                                .unwrap_or_else(|| e.to_string()))
                        }
                    }
                });
                armed.store(false, Ordering::SeqCst);
                drop(reply.send(result));
            }
        });
        Arc::new(Self { jobs: Mutex::new(tx) })
    }

    fn run(&self, code: &str, limit: Option<u32>) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.jobs.lock().expect("jobs").send(Job::Eval(code.to_owned(), limit, tx)).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    /// `runInContext(code, f.context)`.
    fn js(&self, code: &str) -> Value {
        self.run(code, None).unwrap_or_else(|e| panic!("{code}: {e}"))
    }

    /// A string-valued probe such as `f.first.style.getPropertyValue("color")`.
    fn text(&self, code: &str) -> String {
        match self.js(code) {
            Value::String(s) => s,
            other => panic!("{code}: {other}"),
        }
    }

    fn style(&self, target: &str, method: &str, property: &str) -> String {
        self.text(&format!("__fixture.{target}.style.{method}({})", json!(property)))
    }
}

struct PageExecutor(Arc<Page>);

#[async_trait::async_trait]
impl AnnotationPreviewExecutor for PageExecutor {
    async fn execute(&self, expression: &str) -> Result<Value, String> {
        self.0.run(expression, None)
    }
}

/// `{ f, service }` from `fixture()`.
fn fixture() -> (Arc<Page>, BrowserAnnotationPreview<PageExecutor>) {
    let page = Page::fixture();
    (page.clone(), BrowserAnnotationPreview::new(PageExecutor(page)))
}

fn input(r: &str, selector: &str, styles: &[(&str, &str)]) -> BrowserAnnotationPreviewInput {
    BrowserAnnotationPreviewInput {
        ref_id: r.to_owned(),
        selector: selector.to_owned(),
        styles: styles.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

fn change(previous: &str, current: &str) -> StylePreviewDiff {
    StylePreviewDiff { previous: previous.to_owned(), current: current.to_owned() }
}

fn rejects(result: Result<Vec<BrowserAnnotationPreviewChange>, String>, pattern: &str) {
    match result {
        Ok(value) => panic!("expected a rejection matching /{pattern}/, got {value:?}"),
        Err(message) => assert!(message.contains(pattern), "/{pattern}/ in {message:?}"),
    }
}

fn throws(result: Result<String, String>, pattern: &str) {
    match result {
        Ok(_) => panic!("expected a throw matching /{pattern}/"),
        Err(message) => assert!(message.contains(pattern), "/{pattern}/ in {message:?}"),
    }
}

/// ts: previews independent elements and reports original computed values while preserving inline priority on reset
#[tokio::test]
async fn previews_independent_elements_and_reports_original_computed_values_while_preserving_inline_priority_on_reset()
{
    let (f, service) = fixture();
    let original = [f.text("__fixture.first.style.cssText"), f.text("__fixture.second.style.cssText")];
    let metadata = service
        .apply(&[
            input("1-0", "#first", &[("color", "red"), ("width", "200px")]),
            input("1-1", "#second", &[("color", "purple"), ("width", "300px")]),
        ])
        .await
        .expect("apply");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "red");
    assert_eq!(f.style("second", "getPropertyValue", "color"), "purple");
    assert_eq!(f.style("first", "getPropertyPriority", "width"), "important");
    assert_eq!(
        metadata,
        vec![
            BrowserAnnotationPreviewChange {
                ref_id: "1-0".to_owned(),
                selector: "#first".to_owned(),
                changes: BTreeMap::from([
                    ("color".to_owned(), change("blue", "red")),
                    ("width".to_owned(), change("120px", "200px")),
                ]),
            },
            BrowserAnnotationPreviewChange {
                ref_id: "1-1".to_owned(),
                selector: "#second".to_owned(),
                changes: BTreeMap::from([
                    ("color".to_owned(), change("green", "purple")),
                    ("width".to_owned(), change("220px", "300px")),
                ]),
            },
        ]
    );
    service.reset().await.expect("reset");
    assert_eq!([f.text("__fixture.first.style.cssText"), f.text("__fixture.second.style.cssText")], original);
    assert_eq!(f.style("first", "getPropertyPriority", "color"), "important");
    assert_eq!(f.text("typeof globalThis.__aidenBrowserAnnotationPreview_v1"), "undefined");
    service.reset().await.expect("second reset");
}

/// ts: complete desired updates restore removed targets/properties and keep the first baseline across new snapshot refs
#[tokio::test]
async fn complete_desired_updates_restore_removed_targets_properties_and_keep_the_first_baseline_across_new_snapshot_refs()
 {
    let (f, service) = fixture();
    service
        .apply(&[
            input("1", "#first", &[("color", "red"), ("width", "200px")]),
            input("2", "#second", &[("color", "purple")]),
        ])
        .await
        .expect("apply");
    let result = service.apply(&[input("new-ref", "#first", &[("color", "orange")])]).await.expect("update");
    assert_eq!(result[0].ref_id, "new-ref");
    assert_eq!(result[0].changes["color"].previous, "blue");
    assert_eq!(f.style("first", "getPropertyValue", "width"), "");
    assert_eq!(f.style("second", "getPropertyValue", "color"), "green");
    service.apply(&[input("new-ref", "#first", &[("color", "")])]).await.expect("clear");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
}

/// ts: shorthand updates restore original longhands and unrelated page style changes survive cancellation
#[tokio::test]
async fn shorthand_updates_restore_original_longhands_and_unrelated_page_style_changes_survive_cancellation() {
    let (f, service) = fixture();
    service.apply(&[input("first", "#first", &[("margin", "20px"), ("color", "red")])]).await.expect("apply");
    assert_eq!(f.style("first", "getPropertyValue", "margin-left"), "20px");
    f.js(r#"__fixture.first.style.setProperty("background-color", "yellow")"#);
    f.js(r#"__fixture.first.style.setProperty("color", "pink")"#);
    service.reset().await.expect("reset");
    assert_eq!(f.style("first", "getPropertyValue", "margin-left"), "6px");
    assert_eq!(f.style("first", "getPropertyValue", "margin-top"), "");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
    assert_eq!(f.style("first", "getPropertyValue", "background-color"), "yellow");
}

/// ts: resolves strict Playwright selectors including shadow targets and refuses ambiguous/replaced selectors atomically
#[tokio::test]
async fn resolves_strict_playwright_selectors_including_shadow_targets_and_refuses_ambiguous_replaced_selectors_atomically()
 {
    let (f, service) = fixture();
    let shadow_selector = r#"internal:role=button[name="Save"s]"#;
    f.js(&format!("__fixture.targets.set({}, [__fixture.first])", json!(shadow_selector)));
    service.apply(&[input("shadow", shadow_selector, &[("color", "red")])]).await.expect("shadow apply");
    assert_eq!(f.text("__fixture.parsed[0]"), shadow_selector);
    for selector in [".many", "#missing"] {
        rejects(
            service
                .apply(&[
                    input("first", "#first", &[("color", "orange")]),
                    input("bad", selector, &[("color", "purple")]),
                ])
                .await,
            "exactly one",
        );
        assert_eq!(f.style("first", "getPropertyValue", "color"), "red");
    }
    rejects(
        service
            .apply(&[
                input("first", "#first", &[("color", "orange")]),
                input("same", shadow_selector, &[("color", "purple")]),
            ])
            .await,
        "same style target",
    );
    f.js("__fixture.first.isConnected = false");
    rejects(service.apply(&[input("old", "#first", &[("color", "orange")])]).await, "no longer");
    service.reset().await.expect("reset");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
}

/// ts: invalid CSS never partially updates existing previews or a second element
#[tokio::test]
async fn invalid_css_never_partially_updates_existing_previews_or_a_second_element() {
    let (f, service) = fixture();
    service.apply(&[input("first", "#first", &[("color", "red")])]).await.expect("apply");
    rejects(
        service
            .apply(&[
                input("first", "#first", &[("color", "orange")]),
                input("second", "#second", &[("color", "not-valid-css")]),
            ])
            .await,
        "Unsupported CSS",
    );
    assert_eq!(f.style("first", "getPropertyValue", "color"), "red");
    assert_eq!(f.style("second", "getPropertyValue", "color"), "green");
    service.reset().await.expect("reset");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
}

/// ts: a forcibly terminated page evaluation can still restore its pre-published baseline
#[tokio::test]
async fn a_forcibly_terminated_page_evaluation_can_still_restore_its_pre_published_baseline() {
    let (f, service) = fixture();
    f.js("globalThis.previewTestTarget = __fixture.first");
    f.js("(() => {
    const original = previewTestTarget.style.setProperty.bind(previewTestTarget.style);
    previewTestTarget.style.setProperty = (property, value, priority) => {
      original(property, value, priority);
      if (property === 'color' && value === 'red') while (true) {}
    };
  })()");
    let expression =
        build_browser_annotation_preview_apply_expression(&[input("first", "#first", &[("color", "red")])])
            .expect("expr");
    // node:vm reports `Script execution timed out`; QuickJS reports the interrupt.
    throws(f.run(&expression, Some(100)).map(|v| v.to_string()), "interrupted");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "red");
    service.reset().await.expect("reset");
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
    assert_eq!(f.style("first", "getPropertyPriority", "color"), "important");
    assert_eq!(f.text("typeof globalThis.__aidenBrowserAnnotationPreview_v1"), "undefined");
}

/// ts: bounded builders reject invalid inputs and quote selectors instead of executing them
#[tokio::test]
async fn bounded_builders_reject_invalid_inputs_and_quote_selectors_instead_of_executing_them() {
    let base = input("first", "#first", &[("color", "red")]);
    let with_selector = |selector: String| BrowserAnnotationPreviewInput { selector, ..base.clone() };
    let with_styles = |styles: BTreeMap<String, String>| BrowserAnnotationPreviewInput { styles, ..base.clone() };
    throws(
        build_browser_annotation_preview_apply_expression(
            &(0..51).map(|i| with_selector(format!("#{i}"))).collect::<Vec<_>>(),
        ),
        "50",
    );
    throws(
        build_browser_annotation_preview_apply_expression(&[with_styles(
            (0..41).map(|i| (format!("--x{i}"), "1".to_owned())).collect(),
        )]),
        "40",
    );
    throws(
        build_browser_annotation_preview_apply_expression(&[with_styles(BTreeMap::from([(
            "color;display".to_owned(),
            "red".to_owned(),
        )]))]),
        "valid CSS",
    );
    throws(
        build_browser_annotation_preview_apply_expression(&[with_styles(BTreeMap::from([(
            "color".to_owned(),
            "x".repeat(2001),
        )]))]),
        "2000",
    );
    throws(build_browser_annotation_preview_apply_expression(&[base.clone(), base.clone()]), "only once");
    let (f, service) = fixture();
    let quoted = r###"#first");globalThis.injected=true;//"###;
    f.js(&format!("__fixture.targets.set({}, [__fixture.first])", json!(quoted)));
    service.apply(&[with_selector(quoted.to_owned())]).await.expect("quoted apply");
    assert_eq!(f.text("typeof globalThis.injected"), "undefined");
    // Fresh page contexts and the plain-CSS test fallback need no existing preview state.
    f.js("delete globalThis.__aidenPlaywright");
    service.reset().await.expect("reset");
    service.apply(std::slice::from_ref(&base)).await.expect("plain apply");
    f.js(&build_browser_annotation_preview_reset_expression());
    assert_eq!(f.style("first", "getPropertyValue", "color"), "blue");
}
