//! port-of: renderer/shared/appearance.test.ts
//!
//! The view half of the status-primitive contract, on the real `aiden-ui` Badge, Callout and
//! RadioGroup item views (the token-resolution cases of the TS file live in `aiden-theme`).

use aiden_rune_test::Harness;
use aiden_theme::statics::static_block;
use aiden_theme::{PresetId, Scheme, preset_variant, resolve_theme_tokens};
use aiden_ui::components::controls::radio_dot;
use aiden_ui::components::text::{BadgeColor, badge_icon, callout};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col, el};

const SCHEMES: [Scheme; 2] = [Scheme::Light, Scheme::Dark];

/// The three status badges of the TS case, each with an icon, then the red callout and a
/// checked and an unchecked radio item.
struct Primitives {
    dark: bool,
}

fn kit(dark: bool) -> (Pal, Type) {
    (Pal::fallback(if dark { Scheme::Dark } else { Scheme::Light }), Type::at(14.0, 12.0))
}

const BADGES: [(&str, BadgeColor, Tone); 3] = [
    ("accent", BadgeColor::Blue, Tone::Accent),
    ("green", BadgeColor::Green, Tone::Green),
    ("red", BadgeColor::Red, Tone::Red),
];

fn view(s: &Primitives, _cx: &mut Cx<Primitives>) -> El {
    let (p, t) = kit(s.dark);
    let mut c = col().key("root").w_full().h_full().fill(p.window_base).padding(16.0).gap(8.0).items_start();
    for (name, color, _) in BADGES {
        c = c.child(el().key(format!("badge-{name}")).child(badge_icon(
            name,
            Some(&aiden_icons::lucide::CHECK),
            color,
            false,
            &p,
            &t,
        )));
    }
    c.child(el().key("callout-red").child(callout("Failed", Some("Try again.".into()), Some(Tone::Red), &p, &t)))
        .child(radio_dot(true, &p).key("radio-on"))
        .child(radio_dot(false, &p).key("radio-off"))
}

fn scheme_name(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

fn element(h: &Harness<Primitives>, key: &str) -> rune::runtime::ElementInfo {
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no element keyed {key}"))
}

fn descendants(h: &Harness<Primitives>, key: &str) -> Vec<rune::runtime::ElementInfo> {
    let elements = h.elements();
    let Some(root) = elements.iter().position(|e| e.key.as_deref().is_some_and(|k| k.ends_with(key))) else {
        return Vec::new();
    };
    let inside = |mut i: usize| loop {
        match elements[i].parent {
            Some(p) if p == root => return true,
            Some(p) => i = p,
            None => return false,
        }
    };
    (0..elements.len()).filter(|&i| i != root && inside(i)).map(|i| elements[i].clone()).collect()
}

/// ts: status primitives keep semantic fills and icons without decorative edges
#[test]
fn status_primitives_keep_semantic_fills_and_icons_without_decorative_edges() {
    for dark in [false, true] {
        let mut h = Harness::mount(Primitives { dark }, view, (480.0, 400.0), dark);
        h.settle();
        let (p, _) = kit(dark);

        for (name, _, tone) in BADGES {
            let parts = descendants(&h, &format!("badge-{name}"));
            let pill = &parts[0];
            assert_eq!(pill.fill, p.status(tone).surface, "{name}: bg-status-{name}-surface");
            assert_eq!(pill.border_color, None, "{name}: no border, ring or outline");
            let label = parts.iter().find(|e| e.text.as_deref() == Some(name)).expect("badge text");
            assert_eq!(label.text_color, Some(p.status(tone).ink), "{name}: text-status-{name}");
            // The icon draws in the badge's ink but is hidden from assistive tech.
            assert!(parts.len() > 2, "{name}: the badge draws its icon");
        }
        let a11y = h.a11y().to_string();
        assert!(!a11y.contains("\"image\""), "badge icons stay aria-hidden");

        // The red callout's nested labels take the tinted surface's foreground.
        let callout = descendants(&h, "callout-red");
        assert_eq!(callout[0].fill, p.status(Tone::Red).surface);
        assert_eq!(callout[0].border_color, None);
        for line in callout.iter().filter(|e| e.text.is_some()) {
            assert_eq!(line.text_color, Some(p.status(Tone::Red).ink), "{:?} uses text-status-red", line.text);
        }

        // RadioGroupItem: empty well on bg-control-hover (hover:bg-control-active, pressed shadow)
        // when unchecked, bg-fill-accent with the fill-accent-foreground dot when checked; no edge.
        let on = element(&h, "radio-on");
        assert_eq!(on.fill, p.fill_accent.rest);
        assert_eq!(on.border_color, None, "the checked item has no edge");
        let indicator = descendants(&h, "radio-on");
        assert_eq!(indicator.len(), 1, "checked draws the indicator");
        assert_eq!(indicator[0].fill, p.fill_accent.foreground);
        assert_eq!((indicator[0].rect[2], indicator[0].rect[3]), (6.0, 6.0), "size-1.5 indicator");
        let off = element(&h, "radio-off");
        assert_eq!(off.fill, p.control_hover, "bg-control-hover empty well");
        assert_eq!(off.border_color, None, "the unchecked item has no edge");
        assert!(descendants(&h, "radio-off").is_empty(), "no indicator while unchecked");
        // `hover:bg-control-active`: the fill is a paint-time replacement (not `ElementInfo::fill`),
        // so read the dot's centre pixel.
        assert!(h.hover("radio-off"));
        h.settle();
        if aiden_rune_test::pixel_goldens_enabled("status primitive hover") {
            let snap = h.snap().unwrap_or_else(|| panic!("no GPU for the status primitive hover pixel"));
            let rect = element(&h, "radio-off").rect;
            let (x, y) = ((rect[0] + rect[2] / 2.0) as usize, (rect[1] + rect[3] / 2.0) as usize);
            let at = (y * snap.width as usize + x) * 4;
            let got = [snap.rgba[at], snap.rgba[at + 1], snap.rgba[at + 2]];
            let fg = p.control_active.premul_srgb(1.0);
            let bg = p.window_base.premul_srgb(1.0);
            let want = [fg[0] + bg[0] * (1.0 - fg[3]), fg[1] + bg[1] * (1.0 - fg[3]), fg[2] + bg[2] * (1.0 - fg[3])];
            for (channel, (g, w)) in got.iter().zip(want.iter()).enumerate() {
                let expected = (w * 255.0).round() as i32;
                assert!(
                    (*g as i32 - expected).abs() <= 2,
                    "{} hover:bg-control-active channel {channel}: {got:?} vs {:?}",
                    scheme_name(dark),
                    [want[0] * 255.0, want[1] * 255.0, want[2] * 255.0]
                );
            }
        }
    }

    // The static fallbacks the views draw before an appearance applies match the resolver.
    for scheme in SCHEMES {
        let tokens = resolve_theme_tokens(&preset_variant(PresetId::Aiden, scheme), scheme, false);
        let fallback = static_block(scheme);
        for (token, value) in tokens.iter().filter(|(name, _)| {
            ["--status-", "--text-", "--syntax-", "--support-", "--fill-", "--accent-text"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        }) {
            let declared = fallback.iter().find(|(k, _)| *k == token).map(|(_, v)| canonical(v));
            assert_eq!(declared, Some(canonical(value)), "{} fallback {token} matches the resolver", scheme.as_str());
        }
    }
}

/// A CSS value in lower case with no trailing zeros, as main compares them
/// (`renderer/shared/appearance.test.ts` `canonicalCss`): `0.080` is `0.08`.
fn canonical(css: &str) -> String {
    let lower = css.to_lowercase();
    let mut parts = lower.split('.');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len());
        let (fraction, rest) = part.split_at(digits);
        let kept = fraction.trim_end_matches('0');
        if fraction.is_empty() || !kept.is_empty() {
            out.push('.');
        }
        out.push_str(kept);
        out.push_str(rest);
    }
    out
}
