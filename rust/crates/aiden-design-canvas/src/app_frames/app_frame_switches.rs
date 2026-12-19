//! Chromium switches for live app frames (`main/services/design-canvas/app-frames/app-frame-switches.ts`).

/// Blink feature flag required so `focus-without-user-activation 'none'` blocks programmatic focus.
pub const DESIGN_LIVE_BLINK_FEATURE: &str = "BlockingFocusWithoutUserActivation";

/// Minimal subset of Electron's `app.commandLine`.
pub trait CommandLine {
    /// Whether the named switch is set.
    fn has_switch(&self, name: &str) -> bool;
    /// Current string value of the named switch (empty if unset).
    fn get_switch_value(&self, name: &str) -> String;
    /// Set or replace a switch value.
    fn append_switch(&mut self, name: &str, value: Option<&str>);
}

/// Adds the Blink feature live frames need, keeping any features already enabled. Call before `app.ready`.
pub fn apply_design_live_switches(command_line: &mut dyn CommandLine, design_live: bool) {
    if !design_live {
        return;
    }
    let current = if command_line.has_switch("enable-blink-features") {
        command_line.get_switch_value("enable-blink-features")
    } else {
        String::new()
    };
    let mut features: Vec<&str> = current.split(',').filter(|feature| !feature.is_empty()).collect();
    if features.contains(&DESIGN_LIVE_BLINK_FEATURE) {
        return;
    }
    features.push(DESIGN_LIVE_BLINK_FEATURE);
    let joined = features.join(",");
    command_line.append_switch("enable-blink-features", Some(&joined));
}
