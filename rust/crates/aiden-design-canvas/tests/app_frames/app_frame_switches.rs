//! port-of: main/services/design-canvas/app-frames/app-frame-switches.test.ts

use std::collections::HashMap;

use aiden_design_canvas::app_frames::app_frame_switches::{
    CommandLine, DESIGN_LIVE_BLINK_FEATURE, apply_design_live_switches,
};

#[derive(Default)]
struct FakeCommandLine {
    values: HashMap<String, String>,
    appended: Vec<(String, Option<String>)>,
}

impl FakeCommandLine {
    fn with_switch(name: &str, value: &str) -> Self {
        let mut s = Self::default();
        s.values.insert(name.to_owned(), value.to_owned());
        s
    }
}

impl CommandLine for FakeCommandLine {
    fn has_switch(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    fn get_switch_value(&self, name: &str) -> String {
        self.values.get(name).cloned().unwrap_or_default()
    }

    fn append_switch(&mut self, name: &str, value: Option<&str>) {
        self.appended.push((name.to_owned(), value.map(str::to_owned)));
        self.values.insert(name.to_owned(), value.unwrap_or("").to_owned());
    }
}

/// ts: with live apps on, Blink blocks focus() without user activation where a frame's policy says so
#[test]
fn live_apps_on_enables_blink_feature() {
    let mut cli = FakeCommandLine::default();
    apply_design_live_switches(&mut cli, true);
    assert_eq!(cli.appended, vec![("enable-blink-features".to_owned(), Some(DESIGN_LIVE_BLINK_FEATURE.to_owned()))]);
}

/// ts: with live apps off, no Blink feature is turned on
#[test]
fn live_apps_off_turns_nothing_on() {
    let mut cli = FakeCommandLine::default();
    apply_design_live_switches(&mut cli, false);
    assert!(cli.appended.is_empty());
}

/// ts: Blink features already on the command line are kept, and the feature isn't added twice
#[test]
fn existing_blink_features_preserved_without_duplication() {
    let mut cli = FakeCommandLine::with_switch("enable-blink-features", "FeatureA,FeatureB");
    apply_design_live_switches(&mut cli, true);
    assert_eq!(cli.get_switch_value("enable-blink-features"), format!("FeatureA,FeatureB,{DESIGN_LIVE_BLINK_FEATURE}"));
    let count_after_first = cli.appended.len();
    apply_design_live_switches(&mut cli, true);
    assert_eq!(cli.appended.len(), count_after_first);
}
