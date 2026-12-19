//! port-of: main/services/design-canvas/components/component-discovery-core.test.ts

use aiden_design_canvas::components::component_discovery_core::{
    CanvasCardMeta, ScanCanvasFileResult, ScannedCanvasCard, scan_canvas_file, scan_canvas_file_with_stats,
};

/// ts: extracts uppercase function, const/let/var, export list, and re-export cards
#[test]
fn extracts_uppercase_function_const_let_var_export_list_and_re_export_cards() {
    let source = r#"
    import React from "react";
    export function Primary() { return <button>Primary</button>; }
    export const Secondary = () => <button>Secondary</button>;
    export let Tertiary = () => <button>Tertiary</button>;
    const internal = () => <button>Outline</button>;
    export { Destructive, internal as Outline };
    export { Foo as Bar, Baz } from "./other";
  "#;
    let ScanCanvasFileResult::Ok { cards, .. } = scan_canvas_file(source) else {
        panic!("expected ok");
    };
    let names: Vec<&str> = cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(names, vec!["Primary", "Secondary", "Tertiary", "Destructive", "Outline", "Bar", "Baz"]);
}

/// ts: skips default, async function, class, type/interface/enum, namespace, wildcard, and lowercase exports
#[test]
fn skips_default_async_class_type_interface_enum_namespace_wildcard_and_lowercase_exports() {
    let source = r#"
    export default function DefaultCard() { return <div />; }
    export async function AsyncCard() { return <div />; }
    export class ClassCard { render() { return <div />; } }
    export type CardProps = { label: string };
    export interface CardMeta { width: number }
    export enum Size { Small, Large }
    export * from "./reexports";
    export * as All from "./reexports";
    export type { TypeOnly } from "./types";
    export { type SkippedType, RealCard };
    export function helper() { return 1; }
    export const meta = { width: 320, height: 180 };
    export function Kept() { return <button>OK</button>; }
  "#;
    let ScanCanvasFileResult::Ok { cards, .. } = scan_canvas_file(source) else {
        panic!("expected ok");
    };
    let names: Vec<&str> = cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(names, vec!["RealCard", "Kept"]);
}

/// ts: handles JSX apostrophes, unclosed quotes, backticks, URLs, regexes, templates, and comments without dropping exports (B1)
#[test]
fn handles_jsx_apostrophes_unclosed_quotes_backticks_urls_regexes_templates_and_comments() {
    let source = r#"
    // Leading comment with "unclosed quote and 'apostrophe
    /* Block comment with export function Fake() {} */
    const re = /'/g;
    const tpl = `hello ${1 + 2} export function AlsoFake() {}`;
    export function First() {
      const x = /export function Nope() {}/;
      return (
        <section>
          <p>Don't miss this — You're in!</p>
          <q>"Hi</q>
          <p>Use `backticks` and visit http://example.com/a/b</p>
          <button onClick={() => /'/.test("a")}>Click</button>
        </section>
      );
    }
    const generic = <T,>(x: T) => <>{String(x)} — Don't break</>;
    const genericExt = <T extends string>(x: T) => <span>{x}'s</span>;
    export const Second = () => (
      <>
        <p>It's still working "fine"</p>
      </>
    );
  "#;
    let ScanCanvasFileResult::Ok { cards, .. } = scan_canvas_file(source) else {
        panic!("expected ok");
    };
    let names: Vec<&str> = cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(names, vec!["First", "Second"]);
}

/// ts: parses static meta object clamped to 120-4000 x 80-4000 and ignores dynamic meta
#[test]
fn parses_static_meta_object_clamped_and_ignores_dynamic_meta() {
    let ScanCanvasFileResult::Ok { meta, cards } = scan_canvas_file(
        r#"
    export const meta = { width: 320, height: 180, title: "Buttons" };
    export function Primary() { return <button>Go</button>; }
  "#,
    ) else {
        panic!("expected ok");
    };
    assert_eq!(meta, Some(CanvasCardMeta { width: Some(320), height: Some(180), title: Some("Buttons".to_owned()) }));
    assert_eq!(
        cards,
        vec![ScannedCanvasCard { export_name: "Primary".to_owned(), width: Some(320), height: Some(180), title: None }]
    );

    let ScanCanvasFileResult::Ok { meta: clamped_meta, .. } = scan_canvas_file(
        r#"
    export const meta = { width: 50, height: 9999, title: "Clamped\nTitle" };
    export function Small() { return <div />; }
  "#,
    ) else {
        panic!("expected ok");
    };
    assert_eq!(clamped_meta.as_ref().and_then(|m| m.width), Some(120));
    assert_eq!(clamped_meta.as_ref().and_then(|m| m.height), Some(4000));
    assert_eq!(clamped_meta.as_ref().and_then(|m| m.title.as_deref()), Some("Clamped Title"));

    let ScanCanvasFileResult::Ok { meta: dyn_meta, cards: dyn_cards } = scan_canvas_file(
        r#"
    const W = 500;
    export const meta = { width: W, height: computeHeight(), title: prefix + "x" };
    export function Dynamic() { return <div />; }
  "#,
    ) else {
        panic!("expected ok");
    };
    assert_eq!(
        dyn_cards,
        vec![ScannedCanvasCard { export_name: "Dynamic".to_owned(), width: None, height: None, title: None }]
    );
    assert_eq!(dyn_meta.as_ref().and_then(|m| m.width), None);
    assert_eq!(dyn_meta.as_ref().and_then(|m| m.height), None);
    assert_eq!(dyn_meta.as_ref().and_then(|m| m.title.as_deref()), None);
}

/// ts: returns unreadable on unclosed strings, comments, braces, or malformed export syntax
#[test]
fn returns_unreadable_on_unclosed_strings_comments_braces_or_malformed_export_syntax() {
    for broken in [
        r#"export function Broken() { const s = "unclosed; return <div />; }"#,
        "/* unclosed comment\nexport function Never() {}",
        "export function Unbalanced() { return <div />;",
        "export { MissingClose",
        "export const = 123;",
    ] {
        assert_eq!(scan_canvas_file(broken), ScanCanvasFileResult::Unreadable, "{broken}");
    }
}

/// ts: caps at 40 exports per file, skips ALL_CAPS constants, and handles 256 KiB adversarial unclosed `<a` and 2,000-deep JSX nesting in linear time without throwing (Main M5, m8, n6)
#[test]
fn caps_at_40_exports_skips_all_caps_and_handles_adversarial_inputs_in_linear_time() {
    let many: String =
        (0..50).map(|i| format!("export function Card{i}() {{ return <p>Don't</p>; }}")).collect::<Vec<_>>().join("\n");
    let ScanCanvasFileResult::Ok { cards, .. } = scan_canvas_file(&many) else {
        panic!("expected ok");
    };
    assert_eq!(cards.len(), 40);
    assert_eq!(cards[0].export_name, "Card0");
    assert_eq!(cards[39].export_name, "Card39");

    let ScanCanvasFileResult::Ok { cards: const_cards, .. } = scan_canvas_file(
        r##"
    export const COLORS = { primary: "#000" };
    export const MAX_WIDTH = 400;
    export const SIZES = ["sm", "lg"];
    export const LABEL = "Hi";
    export const CTA = () => <button>Go</button>;
    export const FAQ = memo(() => <section>Q&A</section>);
    export const Primary = () => <button>Primary</button>;
  "##,
    ) else {
        panic!("expected ok");
    };
    let names: Vec<&str> = const_cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(names, vec!["CTA", "FAQ", "Primary"]);

    // 256 KiB repeated unclosed `<a` stays strictly linear
    let unclosed_256k = "x=<a ".repeat(52_429);
    assert!(unclosed_256k.len() >= 256 * 1024);
    let unclosed_stats = scan_canvas_file_with_stats(&unclosed_256k);
    assert_eq!(unclosed_stats.result, ScanCanvasFileResult::Unreadable);
    assert!(
        unclosed_stats.steps <= unclosed_256k.len() * 4,
        "expected linear step count for unclosed '<a', got {} for {} chars",
        unclosed_stats.steps,
        unclosed_256k.len()
    );

    // 256 KiB repeated `export const meta\n` stays strictly linear
    let repeated_meta_256k = "export const meta\n".repeat(14_600);
    assert!(repeated_meta_256k.len() >= 256 * 1024);
    let meta_stats = scan_canvas_file_with_stats(&repeated_meta_256k);
    assert!(matches!(meta_stats.result, ScanCanvasFileResult::Ok { .. }));
    assert!(
        meta_stats.steps <= repeated_meta_256k.len() * 4,
        "expected linear step count for repeated 'export const meta', got {} for {} chars",
        meta_stats.steps,
        repeated_meta_256k.len()
    );

    // 2,000-deep nested JSX attribute expressions never overflow stack
    let depth = 2000;
    let deep_nested =
        format!("export function Deep() {{ return {}1{}; }}", "<A attr={".repeat(depth), "} />".repeat(depth));
    let deep_stats = scan_canvas_file_with_stats(&deep_nested);
    assert_eq!(deep_stats.result, ScanCanvasFileResult::Unreadable);
    assert!(deep_stats.steps <= deep_nested.len() * 4);

    // Valid 256 KiB file with tricky JSX text stays strictly linear
    let valid_unit = format!("export function A() {{ return <p>{}</p>; }}\n", "Don't \" ` http://x ".repeat(10));
    let valid_256k = valid_unit.repeat(1200);
    assert!(valid_256k.len() >= 256 * 1024);
    let valid_stats = scan_canvas_file_with_stats(&valid_256k);
    let ScanCanvasFileResult::Ok { cards: valid_cards, .. } = valid_stats.result else {
        panic!("expected ok");
    };
    let valid_names: Vec<&str> = valid_cards.iter().map(|c| c.export_name.as_str()).collect();
    assert_eq!(valid_names, vec!["A"]);
    assert!(valid_stats.steps <= valid_256k.len() * 4);
}
