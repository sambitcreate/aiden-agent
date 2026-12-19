//! An app around the Images pages that answers their requests from a few tables, and the mounted
//! pages' helpers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use aiden_create_images::ipc_types::{
    GalleryItem, GalleryResponse, GetRunResponse, GetWorkflowResponse, ImageActionRequest, ImageActionResponse,
    ListWorkflowsResponse, PrepareRunResponse, SaveWorkflowResponse,
};
use aiden_create_images::port::ImageModelOption;
use aiden_create_images::run_types::{ImageRunConsentPlan, RunSnapshot};
use aiden_create_images::schema::{WorkflowDocV1, WorkflowSummary};
use aiden_feature_images::host::{
    ImagesEffect, ImagesHost, ImagesReply, ImagesRequest, ImagesRoute, Look, Picture, act,
};
use aiden_feature_images::state::ImagesUi;
use aiden_feature_images::views;
use aiden_rune_test::{Harness, Node};
use aiden_ui::layers::LayerStack;
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El, Pixels, Tx, el};

use crate::support::{doc, generate, node, output, prompt};

pub const VIEWPORT: (f32, f32) = (1280.0, 860.0);
/// 2026-10-31 12:00 UTC, which is also the fake's local time.
pub const NOW: i64 = 1_793_448_000_000;

pub struct Fake {
    pub ui: ImagesUi,
    layers: LayerStack,
    pub now: i64,
    pub workflows: Vec<WorkflowSummary>,
    pub models: Vec<ImageModelOption>,
    /// `None` fails the read.
    pub gallery: Option<Vec<GalleryItem>>,
    pub gallery_reads: usize,
    pub doc: WorkflowDocV1,
    pub outputs: BTreeMap<String, Vec<aiden_create_images::run_types::OutputRef>>,
    pub urls: BTreeMap<String, String>,
    pub stale: Vec<String>,
    pub run: Option<RunSnapshot>,
    pub plan: Option<ImageRunConsentPlan>,
    pub prepares: usize,
    /// The original behind an asset id, when it can be read.
    pub originals: BTreeMap<String, String>,
    pub broken: BTreeSet<String>,
    /// Image actions, as `save-as:a`.
    pub log: Vec<String>,
    pub history: Vec<ImagesRoute>,
    /// Keeps answers from being delivered.
    pub hold: bool,
    answers: VecDeque<(u64, Result<ImagesReply, String>)>,
    opens: VecDeque<ImagesRoute>,
}

impl Fake {
    pub fn new() -> Self {
        let mut nodes = vec![node("p", prompt("")), node("g", generate()), node("o", output())];
        for (index, node) in nodes.iter_mut().enumerate() {
            node.position.x = 70.0 + 300.0 * index as f64;
            node.position.y = 120.0;
        }
        Self {
            ui: ImagesUi::new(true),
            layers: LayerStack::new(),
            now: NOW,
            workflows: Vec::new(),
            models: Vec::new(),
            gallery: Some(Vec::new()),
            gallery_reads: 0,
            doc: doc(nodes, Vec::new()),
            outputs: BTreeMap::new(),
            urls: BTreeMap::new(),
            stale: Vec::new(),
            run: None,
            plan: None,
            prepares: 0,
            originals: BTreeMap::new(),
            broken: BTreeSet::new(),
            log: Vec::new(),
            history: Vec::new(),
            hold: false,
            answers: VecDeque::new(),
            opens: VecDeque::new(),
        }
    }

    fn act_on(&mut self, request: ImageActionRequest) -> ImageActionResponse {
        let seed = |id: &str| id.chars().next().unwrap_or('?');
        let entry = match request {
            ImageActionRequest::View { asset_id } => {
                let url = self.originals.get(&asset_id).cloned();
                return ImageActionResponse::Done { url, count: None, saved_id: None };
            }
            ImageActionRequest::SaveAs { asset_id } => format!("save-as:{}", seed(&asset_id)),
            ImageActionRequest::Copy { asset_id } => format!("copy:{}", seed(&asset_id)),
            ImageActionRequest::Reveal { asset_id } => format!("reveal:{}", seed(&asset_id)),
            ImageActionRequest::Drag { asset_id } => format!("drag:{}", seed(&asset_id)),
            ImageActionRequest::SaveAll { asset_ids } => {
                let seeds: String = asset_ids.iter().take(4).map(|id| seed(id)).collect();
                format!("save-all:{}:{seeds}", asset_ids.len())
            }
            ImageActionRequest::RevealSaved { saved_id } => format!("reveal-saved:{saved_id}"),
            ImageActionRequest::RevealFolder => "reveal-folder".to_owned(),
        };
        self.log.push(entry);
        ImageActionResponse::Done { url: None, count: None, saved_id: None }
    }

    fn answer(&mut self, request: ImagesRequest) -> Result<ImagesReply, String> {
        Ok(match request {
            ImagesRequest::List => ImagesReply::List(ListWorkflowsResponse {
                workflows: self.workflows.clone(),
                image_counts: BTreeMap::new(),
            }),
            ImagesRequest::ListModels => ImagesReply::Models(self.models.clone()),
            ImagesRequest::Gallery(_) => {
                self.gallery_reads += 1;
                let items = self.gallery.clone().ok_or("unreadable")?;
                ImagesReply::Gallery(GalleryResponse { items, save_folder_label: "Pictures › Aiden".to_owned() })
            }
            ImagesRequest::Get { workflow_id } => ImagesReply::Workflow(Box::new(GetWorkflowResponse {
                workflow: WorkflowDocV1 { id: workflow_id, ..self.doc.clone() },
                latest_outputs: self.outputs.clone(),
                stale_node_ids: self.stale.clone(),
                asset_urls: self.urls.clone(),
            })),
            ImagesRequest::Save(save) => {
                ImagesReply::Saved(SaveWorkflowResponse::Saved { revision: save.base_revision + 1 })
            }
            ImagesRequest::GetRun(_) => {
                ImagesReply::Run(Box::new(GetRunResponse { snapshot: self.run.clone(), asset_urls: self.urls.clone() }))
            }
            ImagesRequest::Prepare(_) => {
                self.prepares += 1;
                ImagesReply::Prepared(
                    self.plan.clone().map_or(PrepareRunResponse::Issues(Vec::new()), PrepareRunResponse::Plan),
                )
            }
            ImagesRequest::Cancel { .. } => ImagesReply::Cancelled(true),
            ImagesRequest::Action(action) => ImagesReply::Action(self.act_on(action)),
            other => return Err(format!("the test does not answer {other:?}")),
        })
    }
}

impl ImagesHost for Fake {
    fn images(&self) -> &ImagesUi {
        &self.ui
    }
    fn images_parts(&mut self) -> (&mut ImagesUi, &mut LayerStack) {
        (&mut self.ui, &mut self.layers)
    }
    fn images_look(&self) -> Look {
        Look {
            p: Pal::fallback(aiden_theme::Scheme::Light),
            t: Type::at(14.0, 12.0),
            m: Motion::new(true),
            viewport: VIEWPORT,
        }
    }
    fn images_now(&self) -> i64 {
        self.now
    }
    fn images_utc_offset_ms(&self, _: i64) -> i64 {
        0
    }
    fn images_picture(&self, url: &str) -> Picture {
        if self.broken.contains(url) { Picture::Broken } else { Picture::Ready(Pixels::new()) }
    }
    fn images_effect(&mut self, effect: ImagesEffect, _: &mut Tx) {
        match effect {
            ImagesEffect::Send { id, request } => {
                let answer = self.answer(request);
                self.answers.push_back((id, answer));
            }
            ImagesEffect::Open { route, .. } => self.opens.push_back(route),
            _ => {}
        }
    }
}

pub type H = Harness<Fake>;

fn view(h: &Fake, _: &mut Cx<Fake>) -> El {
    el().w_full().h_full().child(views::view(h)).children(views::overlays(h))
}

/// Opens `route` and delivers what it asks for.
pub fn mount(fake: Fake, route: ImagesRoute) -> H {
    let mut h = Harness::mount(fake, view, VIEWPORT, false);
    go(&mut h, route);
    h
}

pub fn go(h: &mut H, route: ImagesRoute) {
    h.update(|s, _| s.opens.push_back(route));
    pump(h);
}

/// Back, as the window's history does it.
pub fn back(h: &mut H) {
    h.update(|s, tx| {
        s.history.pop();
        let route = s.history.last().cloned();
        act(s, tx, |ui, cx| ui.open(route.as_ref(), cx));
    });
    pump(h);
}

/// Runs the app until nothing is left to navigate to or answer.
pub fn pump(h: &mut H) {
    for _ in 0..50 {
        let s = h.state();
        if s.opens.is_empty() && (s.hold || s.answers.is_empty()) {
            break;
        }
        h.update(|s, tx| {
            while let Some(route) = s.opens.pop_front() {
                s.history.push(route.clone());
                act(s, tx, |ui, cx| ui.open(Some(&route), cx));
            }
            if !s.hold {
                while let Some((id, answer)) = s.answers.pop_front() {
                    act(s, tx, |ui, cx| ui.deliver(id, answer, cx));
                }
            }
        });
    }
    h.settle();
}

pub fn run_changed(h: &mut H, snapshot: &RunSnapshot) {
    h.update(|s, tx| act(s, tx, |ui, cx| ui.run_changed(snapshot, cx)));
    pump(h);
}

pub fn click(h: &mut H, key: &str) {
    assert!(h.click(key), "nothing is keyed {key}");
    pump(h);
}

pub fn click_named(h: &mut H, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("no {role} named {name}"));
    h.click_node(&node);
    pump(h);
}

pub fn press(h: &mut H, chord: &str) {
    h.press(chord);
    pump(h);
}

/// Replaces a field's text.
pub fn fill(h: &mut H, key: &str, text: &str) {
    h.focus(key);
    h.press("mod+a");
    h.press("Backspace");
    h.type_text(text);
    pump(h);
}

/// The elements inside `key`.
pub fn inside(h: &H, key: &str) -> Vec<Node> {
    let root = h.by_key(key).unwrap_or_else(|| panic!("nothing is keyed {key}")).info.path;
    let inner = format!("{root}/");
    h.elements().into_iter().filter(|e| e.path.starts_with(&inner)).map(|info| Node { info }).collect()
}

pub fn names(nodes: &[Node], role: &str) -> Vec<String> {
    nodes.iter().filter(|n| n.info.role == role).filter_map(|n| n.name().map(str::to_owned)).collect()
}

/// Everything written inside `key`, in order.
pub fn text_in(h: &H, key: &str) -> String {
    inside(h, key).iter().filter_map(|node| node.info.text.clone()).collect::<Vec<_>>().join(" ")
}

pub fn has_text(h: &H, text: &str) -> bool {
    h.elements().iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|shown| shown.contains(text)))
}

/// An element's accessibility states, such as `selected` or `disabled`.
pub fn states(h: &H, key: &str) -> Vec<String> {
    fn find<'v>(value: &'v aiden_json::Value, key: &str) -> Option<&'v aiden_json::Value> {
        let shown = value.get("key").and_then(aiden_json::Value::as_str);
        if shown.is_some_and(|shown| shown == key || shown.ends_with(&format!("/{key}"))) {
            return Some(value);
        }
        value.get("children")?.as_array()?.iter().find_map(|child| find(child, key))
    }
    let tree = aiden_json::parse(&h.a11y().to_string()).expect("the accessibility tree");
    let node = find(&tree, key).unwrap_or_else(|| panic!("nothing accessible is keyed {key}"));
    let states = node.get("states").and_then(|states| states.as_array());
    states.into_iter().flatten().filter_map(|state| state.as_str().map(str::to_owned)).collect()
}

pub fn disabled(h: &H, key: &str) -> bool {
    states(h, key).iter().any(|state| state == "disabled")
}
