//! Rust-only: the colours the window ends up with where Aiden lays one surface over another.
//!
//! Chromium mixes `color-mix(in srgb, ...)` and translucent fills on the encoded sRGB channels;
//! Rune's `Color` holds linear ones. These tests read the drawn pixels of the real app and compare
//! them with main's tokens. With `AIDEN_SNAP_DIR` set they also write the pictures.

use std::path::Path;

use aiden_e2e::{AppHarness, Options};
use aiden_rune_test::Snap;
use aiden_theme::AppearanceMode::{Dark, Light};
use aiden_theme::mixes::composite;
use aiden_theme::statics::Cascade;
use aiden_theme::{AppearanceMode, PresetId, Rgba, Scheme, preset_variant, resolve_theme_tokens};

use crate::design_mode::scripted;
use crate::git_review::set_theme;

pub(crate) const MODES: [AppearanceMode; 2] = [Light, Dark];

/// The value main gives `token` in Aiden's own theme.
pub(crate) fn token(mode: AppearanceMode, token: &str) -> Rgba {
    let scheme = if mode == Dark { Scheme::Dark } else { Scheme::Light };
    let tokens = resolve_theme_tokens(&preset_variant(PresetId::Aiden, scheme), scheme, false);
    Cascade::applied(scheme, &tokens).color(token).expect("a colour of main")
}

/// The window as it is drawn now, read in window points.
pub(crate) struct Shot {
    snap: Snap,
    scale: f32,
}

impl Shot {
    /// Switches to `mode`, lets the window come to rest and draws it. `None` without a GPU.
    pub(crate) fn take(app: &mut AppHarness, mode: AppearanceMode, name: &str) -> Option<Self> {
        set_theme(app, mode);
        for _ in 0..60 {
            app.pump();
        }
        let snap = app.h.snap()?;
        if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
            std::fs::create_dir_all(&dir).expect("the folder of the pictures");
            snap.write_png(&Path::new(&dir).join(format!("{name}-{mode:?}.png").to_lowercase())).expect("a picture");
        }
        let scale = snap.width as f32 / app.h.viewport().0;
        Some(Self { snap, scale })
    }

    fn rgb(&self, x: f32, y: f32) -> Rgba {
        let (x, y) = ((x * self.scale) as usize, (y * self.scale) as usize);
        let at = (y * self.snap.width as usize + x) * 4;
        let rgba = self.snap.rgba.get(at..at + 3).expect("a point of the window");
        Rgba::rgb(rgba[0], rgba[1], rgba[2])
    }

    /// The pixel at (`x`, `y`) is `want`, give or take what 8 bits lose.
    #[track_caller]
    pub(crate) fn expect(&self, what: &str, (x, y): (f32, f32), want: Rgba) {
        let got = self.rgb(x, y);
        assert!(near(got, want), "{what}: {got:?} is drawn where main has {want:?}");
    }

    /// The share of `rect` drawn in `want`.
    fn share(&self, [x, y, w, h]: [f32; 4], want: Rgba) -> f32 {
        let (columns, rows) = (w as usize, h as usize);
        let points = (0..rows).flat_map(|row| (0..columns).map(move |column| (x + column as f32, y + row as f32)));
        points.filter(|(x, y)| near(self.rgb(*x, *y), want)).count() as f32 / (columns * rows) as f32
    }
}

fn near(a: Rgba, b: Rgba) -> bool {
    a.r.abs_diff(b.r).max(a.g.abs_diff(b.g)).max(a.b.abs_diff(b.b)) <= 1
}

/// The surfaces of a diagram are flattened, so that edges which cross do not brighten; they are the
/// colours its translucent fills would have.
#[test]
fn a_diagram_in_a_chat_has_the_colours_its_translucent_fills_would_have() {
    const ASK: &str = "Draw how a request travels";
    const DIAGRAM: &str = "```mermaid\nflowchart LR\n  A[Phone] --> B[Relay]\n  subgraph Mac\n    B --> C[Aiden]\n    \
                           C --> D[Model]\n  end\n```";
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.resize((1280.0, 800.0));
    drop(scripted(&app, ASK, vec![], DIAGRAM));
    app.send(ASK);
    app.wait_until("the diagram", |a| a.role("figure", "Flowchart").is_some() && a.state().turns.live.is_empty());
    for mode in MODES {
        let Some(shot) = Shot::take(&mut app, mode, "chat-mermaid") else { return };
        let figure = app.role("figure", "Flowchart").expect("the diagram").info.rect;
        let surface = composite(token(mode, "--surface-background"), token(mode, "--surface-well"));
        let group = composite(surface, token(mode, "--surface-control"));
        for (what, colour, least) in [("diagram", surface, 0.1), ("group", group, 0.1)] {
            let share = shot.share(figure, colour);
            assert!(share > least, "{mode:?}: the {what} is not {colour:?} ({share} of the figure)");
        }
    }
}
