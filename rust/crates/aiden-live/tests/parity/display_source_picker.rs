//! port-of: main/services/gemini-live/display-source-picker.test.ts

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_live::gemini_live::display_source_picker::{
    LIVE_DISPLAY_SOURCE_LIMIT, LiveDisplayCapturer, LiveDisplayCapturerSource, LiveDisplayPickerMode,
    LiveDisplaySourcesOptions, list_live_display_sources, live_display_picker_mode, resolve_live_display_source,
};

struct FakeCapturer {
    sources: Vec<LiveDisplayCapturerSource>,
    calls: Mutex<Vec<LiveDisplaySourcesOptions>>,
}

impl LiveDisplayCapturer for FakeCapturer {
    fn get_sources<'a>(
        &'a self,
        options: LiveDisplaySourcesOptions,
    ) -> Pin<Box<dyn Future<Output = Vec<LiveDisplayCapturerSource>> + Send + 'a>> {
        self.calls.lock().unwrap().push(options);
        let sources = self.sources.clone();
        Box::pin(async move { sources })
    }
}

fn source(id: &str, name: &str, thumbnail: &str) -> LiveDisplayCapturerSource {
    LiveDisplayCapturerSource {
        id: id.to_owned(),
        name: name.to_owned(),
        thumbnail: if thumbnail.is_empty() { String::new() } else { thumbnail.to_owned() },
    }
}

fn capturer(sources: Vec<LiveDisplayCapturerSource>) -> Arc<FakeCapturer> {
    Arc::new(FakeCapturer { sources, calls: Mutex::new(Vec::new()) })
}

fn env(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: Wayland sessions use the desktop portal and X11 uses Aiden's own list
#[test]
fn wayland_sessions_use_the_desktop_portal_and_x11_uses_aidens_own_list() {
    assert_eq!(live_display_picker_mode(&env(&[("XDG_SESSION_TYPE", "wayland")]), None), LiveDisplayPickerMode::Portal);
    assert_eq!(
        live_display_picker_mode(&env(&[("WAYLAND_DISPLAY", "wayland-0")]), None),
        LiveDisplayPickerMode::Portal
    );
    assert_eq!(
        live_display_picker_mode(&env(&[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0")]), None),
        LiveDisplayPickerMode::List
    );
    assert_eq!(live_display_picker_mode(&env(&[]), None), LiveDisplayPickerMode::List);
    assert_eq!(
        live_display_picker_mode(&env(&[("XDG_SESSION_TYPE", "wayland")]), Some("x11")),
        LiveDisplayPickerMode::List
    );
}

/// ts: the list puts screens first, names unnamed sources, and drops malformed ids
#[tokio::test]
async fn the_list_puts_screens_first_names_unnamed_sources_and_drops_malformed_ids() {
    let capturer = capturer(vec![
        source("window:4194311:0", "Terminal", "data:image/png;base64,AAAA"),
        source("screen:0:0", "  ", "data:image/png;base64,AAAA"),
        source("window:77:0", "Files", ""),
        source("tab:3:0", "Not a desktop source", "data:image/png;base64,AAAA"),
        source("screen:1:0", "Entire Screen", "data:image/png;base64,AAAA"),
    ]);
    let listed = list_live_display_sources(capturer.as_ref()).await;
    let triples: Vec<(&str, &str, &str)> =
        listed.iter().map(|entry| (entry.id.as_str(), entry.name.as_str(), entry.kind.as_str())).collect();
    assert_eq!(
        triples,
        vec![
            ("screen:0:0", "Screen 1", "screen"),
            ("screen:1:0", "Entire Screen", "screen"),
            ("window:4194311:0", "Terminal", "window"),
            ("window:77:0", "Files", "window"),
        ]
    );
    assert_eq!(listed[0].thumbnail, "data:image/png;base64,AAAA");
    assert_eq!(listed[3].thumbnail, "", "an empty preview stays empty instead of a broken image");
}

/// ts: the list is capped so a desktop with many windows can't flood the renderer
#[tokio::test]
async fn the_list_is_capped_so_a_desktop_with_many_windows_cant_flood_the_renderer() {
    let many: Vec<_> = (0..LIVE_DISPLAY_SOURCE_LIMIT + 10)
        .map(|index| source(&format!("window:{}:0", index + 1), &format!("W{index}"), "data:x"))
        .collect();
    let capturer = capturer(many);
    assert_eq!(list_live_display_sources(capturer.as_ref()).await.len(), LIVE_DISPLAY_SOURCE_LIMIT);
}

/// ts: a chosen source must still exist; without one only the portal may choose
#[tokio::test]
async fn a_chosen_source_must_still_exist_without_one_only_the_portal_may_choose() {
    let sources = vec![source("screen:0:0", "Screen", "data:x"), source("window:9:0", "Editor", "data:x")];
    let c = capturer(sources.clone());
    assert_eq!(
        resolve_live_display_source(c.as_ref(), LiveDisplayPickerMode::List, Some("window:9:0")).await.unwrap().name,
        "Editor"
    );
    let c = capturer(sources.clone());
    assert!(resolve_live_display_source(c.as_ref(), LiveDisplayPickerMode::List, Some("window:10:0")).await.is_none());
    let unasked = capturer(sources.clone());
    assert!(resolve_live_display_source(unasked.as_ref(), LiveDisplayPickerMode::List, None).await.is_none());
    assert_eq!(unasked.calls.lock().unwrap().len(), 0);
    let portal = capturer(vec![sources[1].clone()]);
    assert_eq!(
        resolve_live_display_source(portal.as_ref(), LiveDisplayPickerMode::Portal, None).await.unwrap().id,
        "window:9:0"
    );
    let empty = capturer(vec![]);
    assert!(resolve_live_display_source(empty.as_ref(), LiveDisplayPickerMode::Portal, None).await.is_none());
}
