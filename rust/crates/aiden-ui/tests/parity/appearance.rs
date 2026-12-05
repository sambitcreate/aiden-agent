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

const BADGES: [(&str, BadgeColor, Tone); 3] =
    [("accent", BadgeColor::Blue, Tone::Accent), ("green", BadgeColor::Green, Tone::Green), ("red", BadgeColor::Red, Tone::Red)];

fn view(s: &Primitives, _cx: &mut Cx<Primitives>) -> El {
    let (p, t) = kit(s.dark);
    let mut c = col().key("root").w_full().h_full().fill(p.window_base).padding(16.0).gap(8.0).items_start();
    for (name, color, _) in BADGES {
        c = c.child(
            el().key(format!("badge-{name}"))
                .child(badge_icon(name, Some(&aiden_icons::lucide::CHECK), color, false, &p, &t)),
        );
    }
    c.child(el().key("callout-red").child(callout("Failed", Some("Try again.".into()), Some(Tone::Red), &p, &t)))
        .child(el().key("radio-on").child(radio_dot(true, &p)))
        .child(el().key("radio-off").child(radio_dot(false, &p)))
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

        // RadioGroupItem: bg-tertiary, hover:bg-secondary, checked bg-fill-accent with the
        // fill-accent-foreground dot; never an edge.
        let on = descendants(&h, "radio-on");
        assert_eq!(on[0].fill, p.fill_accent.rest);
        assert_eq!(on[1].fill, p.fill_accent.foreground);
        assert_eq!((on[1].rect[2], on[1].rect[3]), (6.0, 6.0), "size-1.5 indicator");
        let off = descendants(&h, "radio-off");
        assert_eq!(off[0].fill, p.text3, "bg-tertiary");
        assert_eq!(off.len(), 1, "no indicator while unchecked");
        for e in on.iter().chain(&off) {
            assert_eq!(e.border_color, None);
        }
        assert!(h.hover("radio-off"));
        h.settle();
        let hovered = &descendants(&h, "radio-off")[0];
        eprintln!("hover={} fill={:?} t2={:?} t3={:?}", hovered.hover, hovered.fill, p.text2, p.text3);
        assert_eq!(hovered.fill, p.text2, "hover:bg-secondary");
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
            let declared = fallback.iter().find(|(k, _)| *k == token).map(|(_, v)| *v);
            assert_eq!(declared, Some(value), "{} fallback {token} matches the resolver", scheme.as_str());
        }
    }
}
