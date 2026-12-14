//! User-only annotation style preview expression builder (`main/services/browser/annotation-preview.ts`).

use regex::Regex;
use std::collections::{BTreeMap, HashSet};

/// Max selected elements previewed at once.
pub const MAX_PREVIEW_TARGETS: usize = 50;
/// Max CSS properties previewed per element.
pub const MAX_PREVIEW_PROPERTIES: usize = 40;

/// One element's desired preview styles (`BrowserAnnotationPreviewInput`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserAnnotationPreviewInput {
    /// Snapshot element ref (`e1`).
    #[serde(rename = "ref")]
    pub ref_id: String,
    /// CSS or Playwright selector.
    pub selector: String,
    /// CSS property -> value map.
    pub styles: BTreeMap<String, String>,
}

/// Before/after diff reported by the isolated page runtime (`BrowserAnnotationPreviewChange`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserAnnotationPreviewChange {
    /// Snapshot element ref.
    #[serde(rename = "ref")]
    pub ref_id: String,
    /// Selector.
    pub selector: String,
    /// Property -> `{ previous, current }`.
    pub changes: BTreeMap<String, StylePreviewDiff>,
}

/// Previous and current computed/inline value of one CSS property.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StylePreviewDiff {
    /// Pre-preview value.
    pub previous: String,
    /// Applied value.
    pub current: String,
}

fn validate_inputs(value: &[BrowserAnnotationPreviewInput]) -> Result<Vec<BrowserAnnotationPreviewInput>, String> {
    if value.len() > MAX_PREVIEW_TARGETS {
        return Err("Preview at most 50 selected elements at once.".to_owned());
    }
    let prop_re = Regex::new(r"^(?:--[a-zA-Z_][a-zA-Z\d_-]*|-?[a-zA-Z][a-zA-Z\d-]*)$").map_err(|e| e.to_string())?;
    let mut selectors = HashSet::new();
    let mut out = Vec::with_capacity(value.len());
    for item in value {
        if item.ref_id.is_empty()
            || item.ref_id.len() > 100
            || item.selector.trim().is_empty()
            || item.selector.len() > 4000
        {
            return Err("Every style preview needs a valid element reference and selector.".to_owned());
        }
        if !selectors.insert(item.selector.clone()) {
            return Err("Preview each element selector only once.".to_owned());
        }
        if item.styles.len() > MAX_PREVIEW_PROPERTIES {
            return Err("Preview at most 40 styles per element.".to_owned());
        }
        let mut styles = BTreeMap::new();
        for (property, next) in &item.styles {
            if property.len() > 100 || !prop_re.is_match(property) || next.len() > 2000 || next.contains('\0') {
                return Err("Provide a valid CSS property and a value under 2000 characters.".to_owned());
            }
            let normalized = if property.starts_with("--") { property.clone() } else { property.to_ascii_lowercase() };
            let trimmed = next.trim();
            if !trimmed.is_empty() {
                styles.insert(normalized, trimmed.to_owned());
            }
        }
        out.push(BrowserAnnotationPreviewInput {
            ref_id: item.ref_id.clone(),
            selector: item.selector.clone(),
            styles,
        });
    }
    Ok(out)
}

const PAGE_RUNTIME: &str = r###"
  const stateKey = '__aidenBrowserAnnotationPreview_v1';
  const state = globalThis[stateKey] || { entries: new Map() };
  const readInline = element => {
    const values = new Map();
    for (let i = 0; i < element.style.length; i++) {
      const property = element.style.item(i);
      values.set(property, { value: element.style.getPropertyValue(property), priority: element.style.getPropertyPriority(property) });
    }
    return values;
  };
  const equal = (a, b) => a?.value === b?.value && a?.priority === b?.priority;
  const writeInline = (element, values) => {
    element.style.cssText = '';
    for (const [property, original] of values) element.style.setProperty(property, original.value, original.priority);
  };
  const originalNow = (element, entry) => {
    if (!entry) return readInline(element);
    if (entry.pending) return new Map(entry.original);
    const original = new Map(entry.original);
    const current = readInline(element);
    for (const property of new Set([...current.keys(), ...entry.applied.keys()])) {
      if (entry.affected.has(property) || equal(current.get(property), entry.applied.get(property))) continue;
      if (current.has(property)) original.set(property, current.get(property));
      else original.delete(property);
    }
    return original;
  };
  const resolve = selector => {
    const injected = globalThis.__aidenPlaywright;
    const matches = injected
      ? injected.querySelectorAll(injected.parseSelector(selector), document)
      : [...document.querySelectorAll(selector)];
    if (matches.length !== 1) throw new Error('The selected style target must match exactly one element. Select it again.');
    const element = matches[0];
    if (!element.isConnected || !element.style) throw new Error('The selected element no longer supports style preview.');
    return element;
  };
  const apply = inputs => {
    const targets = new Set();
    const plans = inputs.filter(input => Object.keys(input.styles).length).map(input => {
      const element = resolve(input.selector);
      if (targets.has(element)) throw new Error('Two selectors identify the same style target. Select it only once.');
      targets.add(element);
      for (const [property, value] of Object.entries(input.styles)) {
        if (!CSS.supports(property, value)) throw new Error('Unsupported CSS value for ' + property + '.');
      }
      return { input, element };
    });
    const all = new Set([...state.entries.keys(), ...targets]);
    const rollback = new Map([...all].map(element => [element, element.style.cssText]));
    const originals = new Map([...all].map(element => [element, originalNow(element, state.entries.get(element))]));
    const next = new Map();
    const results = [];
    if (all.size) globalThis[stateKey] = { entries: new Map([...all].map(element => [element, {
      original: originals.get(element), previous: state.entries.get(element)?.previous || new Map(), pending: true
    }])) };
    try {
      for (const element of all) writeInline(element, originals.get(element));
      const previous = new Map(plans.map(({ input, element }) => {
        const old = state.entries.get(element);
        const computed = getComputedStyle(element);
        return [element, new Map(Object.keys(input.styles).map(property => [property, old?.previous.get(property) ?? computed.getPropertyValue(property)]))];
      }));
      for (const { input, element } of plans) {
        const changes = Object.create(null);
        for (const [property, value] of Object.entries(input.styles)) {
          element.style.setProperty(property, value, 'important');
          changes[property] = { previous: previous.get(element).get(property), current: element.style.getPropertyValue(property) };
        }
        const applied = readInline(element);
        const original = originals.get(element);
        const affected = new Set(Object.keys(input.styles));
        for (const property of new Set([...original.keys(), ...applied.keys()])) {
          if (!equal(original.get(property), applied.get(property))) affected.add(property);
        }
        next.set(element, { original, applied, affected, previous: previous.get(element) });
        results.push({ ref: input.ref, selector: input.selector, changes });
      }
      if (next.size) globalThis[stateKey] = { entries: next };
      else delete globalThis[stateKey];
      return results;
    } catch (error) {
      for (const [element, cssText] of rollback) element.style.cssText = cssText;
      if (state.entries.size) globalThis[stateKey] = state;
      else delete globalThis[stateKey];
      throw error;
    }
  };
"###;

/// Build isolated-world JS expression applying `changes` (`buildBrowserAnnotationPreviewApplyExpression`).
pub fn build_browser_annotation_preview_apply_expression(
    changes: &[BrowserAnnotationPreviewInput],
) -> Result<String, String> {
    let validated = validate_inputs(changes)?;
    let encoded = serde_json::to_string(&validated).map_err(|e| e.to_string())?;
    Ok(format!("(() => {{{PAGE_RUNTIME}\nreturn apply({encoded});\n}})()"))
}

/// Build isolated-world JS expression restoring all previewed styles (`buildBrowserAnnotationPreviewResetExpression`).
pub fn build_browser_annotation_preview_reset_expression() -> String {
    format!("(() => {{{PAGE_RUNTIME}\napply([]); return undefined;\n}})()")
}

/// Executor trait for running isolated-world preview expressions.
#[async_trait::async_trait]
pub trait AnnotationPreviewExecutor: Send + Sync {
    /// Evaluate `expression` in the isolated world.
    async fn execute(&self, expression: &str) -> Result<serde_json::Value, String>;
}

/// Stateful helper wrapping an [`AnnotationPreviewExecutor`] (`BrowserAnnotationPreview`).
pub struct BrowserAnnotationPreview<E: AnnotationPreviewExecutor> {
    executor: E,
}

impl<E: AnnotationPreviewExecutor> BrowserAnnotationPreview<E> {
    /// Create a preview controller.
    pub fn new(executor: E) -> Self {
        Self { executor }
    }

    /// Apply desired styles and return before/after diffs.
    pub async fn apply(
        &self,
        changes: &[BrowserAnnotationPreviewInput],
    ) -> Result<Vec<BrowserAnnotationPreviewChange>, String> {
        let expr = build_browser_annotation_preview_apply_expression(changes)?;
        let val = self.executor.execute(&expr).await?;
        serde_json::from_value(val).map_err(|e| e.to_string())
    }

    /// Reset all previewed styles.
    pub async fn reset(&self) -> Result<(), String> {
        let expr = build_browser_annotation_preview_reset_expression();
        let _ = self.executor.execute(&expr).await?;
        Ok(())
    }
}
