//! Normalized device model scene contract. Port of `renderer/lib/device-3d/model-scene.ts`.

use std::cell::Cell;
use std::rc::Rc;

use super::geometry::Geometry;
use super::glb::parse_glb;
use super::interaction::Point;
use super::math::{Box3, PerspectiveCamera};
use super::model_source::{DeviceAssetSource, ModelResource};
use super::phone_scene::{DisplayProjection, PhoneDisplayLayout, create_display_projection, update_display_uv};
use super::scene::{Material, MaterialRef, NodeExt, NodeRef, Texture, create_group, material_ref};

/// A loaded device model; its resources belong to one viewer.
#[derive(Clone)]
pub struct LoadedDeviceModel {
    pub asset: NodeRef,
    disposed: Rc<Cell<bool>>,
}

impl LoadedDeviceModel {
    pub fn new(asset: NodeRef) -> Self {
        Self { asset, disposed: Rc::new(Cell::new(false)) }
    }
    pub fn dispose_model(&self) {
        dispose_device_model(&self.asset);
        self.disposed.set(true);
    }
}

impl ModelResource for LoadedDeviceModel {
    fn dispose(&self) {
        self.dispose_model();
    }
}

/// Fetched bytes for a model request, as a minimal HTTP-like response.
pub struct FetchResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

/// Fetches and parses a bundled GLB. Aborting releases anything already decoded.
pub fn load_device_model_with(
    source: &DeviceAssetSource,
    signal: &crate::client::AbortSignal,
    fetch: impl FnOnce(&str) -> Result<FetchResponse, String>,
) -> Result<LoadedDeviceModel, String> {
    if signal.is_aborted() {
        return Err("Aborted".to_string());
    }
    let response = fetch(source.url())?;
    if !(200..300).contains(&response.status) {
        return Err(format!("Device model request failed: {}", response.status));
    }
    if signal.is_aborted() {
        return Err("Aborted".to_string());
    }
    parse_device_model(&response.bytes, source.url(), Some(signal))
}

/// Real local-file loader used when bundled models live on disk.
pub fn load_device_model_local(
    source: &DeviceAssetSource,
    signal: &crate::client::AbortSignal,
) -> Result<LoadedDeviceModel, String> {
    load_device_model_with(source, signal, |url| match std::fs::read(url) {
        Ok(bytes) => Ok(FetchResponse { status: 200, bytes }),
        Err(_) => Ok(FetchResponse { status: 404, bytes: Vec::new() }),
    })
}

/// Parses GLB bytes. `url` resolves any external resources; bundled models embed theirs.
pub fn parse_device_model(
    data: &[u8],
    url: &str,
    signal: Option<&crate::client::AbortSignal>,
) -> Result<LoadedDeviceModel, String> {
    if signal.is_some_and(crate::client::AbortSignal::is_aborted) {
        return Err("Aborted".to_string());
    }
    let asset = parse_glb(data, url)?;
    if signal.is_some_and(crate::client::AbortSignal::is_aborted) {
        dispose_device_model(&asset);
        return Err("Aborted".to_string());
    }
    Ok(LoadedDeviceModel::new(asset))
}

/// Model resources belong to one viewer; the live framebuffer texture belongs to its stream presentation.
pub fn dispose_device_model(root: &NodeRef) {
    let mut geometries: Vec<Geometry> = Vec::new();
    let mut materials: Vec<MaterialRef> = Vec::new();
    let mut textures: Vec<Texture> = Vec::new();
    root.traverse(&mut |object| {
        let Some(geometry) = object.geometry() else { return };
        if !geometries.iter().any(|entry| entry.same(&geometry)) {
            geometries.push(geometry);
        }
        if let Some(material) = object.material()
            && !materials.iter().any(|entry| Rc::ptr_eq(entry, &material))
        {
            if let Some(map) = material.borrow().map.clone()
                && !textures.iter().any(|entry| entry.same(&map))
            {
                textures.push(map);
            }
            materials.push(material);
        }
    });
    for geometry in &geometries {
        geometry.dispose();
    }
    for material in &materials {
        material.borrow_mut().dispose();
    }
    for texture in &textures {
        texture.dispose();
        if let Some(image) = &texture.image {
            image.close();
        }
    }
}

pub struct ModelPhoneScene {
    pub root: NodeRef,
    pub orientation: NodeRef,
    pub width: f64,
    pub height: f64,
    asset: NodeRef,
    display: NodeRef,
    screen_geometry: Geometry,
    screen_width: f64,
    screen_height: f64,
    screen_material: MaterialRef,
    original_material: MaterialRef,
    layout: Rc<Cell<PhoneDisplayLayout>>,
    projection: DisplayProjection,
}

impl ModelPhoneScene {
    pub fn screen_point(&self, x: f64, y: f64, camera: &PerspectiveCamera, captured: bool) -> Option<Point> {
        self.projection.screen_point(x, y, camera, captured)
    }

    pub fn set_display(&self, texture: Texture, next_layout: PhoneDisplayLayout) {
        self.layout.set(next_layout);
        self.screen_material.borrow_mut().map = Some(texture);
        update_display_uv(&self.screen_geometry, self.screen_width, self.screen_height, &next_layout);
    }

    pub fn dispose(&self) {
        self.display.set_material(self.original_material.clone());
        self.screen_material.borrow_mut().map = None;
        self.screen_material.borrow_mut().dispose();
        self.orientation.remove(&self.asset);
    }
}

/// Assets are portrait, front +Z, with one centred `device-screen` 2.2 units tall and planar display UVs.
pub fn create_model_phone_scene(
    asset: NodeRef,
    texture: Texture,
    initial: PhoneDisplayLayout,
) -> Result<ModelPhoneScene, String> {
    let mut screens: Vec<NodeRef> = Vec::new();
    asset.traverse(&mut |object| {
        if object.is_mesh() && object.name() == "device-screen" {
            screens.push(object.clone());
        }
    });
    if screens.len() != 1 {
        return Err("Device model must have one device-screen mesh".to_string());
    }
    let Some(display) = screens.first().cloned() else {
        return Err("Device model must have one device-screen mesh".to_string());
    };
    asset.update_world();
    let screen_bounds = display.bounding_box();
    let screen_width = screen_bounds.max.x - screen_bounds.min.x;
    let screen_height = screen_bounds.max.y - screen_bounds.min.y;
    let matrix = display.borrow().matrix_world;
    let identity_ok =
        matrix.elements.iter().enumerate().all(|(index, value)| {
            value.is_finite() && (*value - if index % 5 == 0 { 1.0 } else { 0.0 }).abs() <= 0.001
        });
    if !identity_ok
        || !screen_width.is_finite()
        || !screen_height.is_finite()
        || !screen_bounds.min.z.is_finite()
        || !screen_bounds.max.z.is_finite()
        || screen_width <= 0.0
        || (screen_height - 2.2).abs() > 0.001
        || (screen_bounds.min.x + screen_bounds.max.x).abs() > 0.001
        || (screen_bounds.min.y + screen_bounds.max.y).abs() > 0.001
        || screen_bounds.max.z - screen_bounds.min.z > 0.001
    {
        return Err("Device model display is not normalized".to_string());
    }
    let Some(screen_geometry) = display.geometry() else {
        return Err("Device model must have one device-screen mesh".to_string());
    };
    update_display_uv(&screen_geometry, screen_width, screen_height, &initial);
    let original_material =
        display.material().ok_or_else(|| "Device model must have one device-screen mesh".to_string())?;
    let screen_material = material_ref(Material::new("screen", 0xffffff).with_map(texture).with_tone_mapped(false));
    display.set_material(screen_material.clone());
    let root = create_group("");
    let orientation = create_group("");
    orientation.add(&asset);
    root.add(&orientation);
    let bounds = asset.bounding_box();
    let width = bounds.max.x - bounds.min.x;
    let height = bounds.max.y - bounds.min.y;
    let layout = Rc::new(Cell::new(initial));
    let projection =
        create_display_projection(display.clone(), orientation.clone(), screen_width, screen_height, layout.clone());
    Ok(ModelPhoneScene {
        root,
        orientation,
        width,
        height,
        asset,
        display,
        screen_geometry,
        screen_width,
        screen_height,
        screen_material,
        original_material,
        layout,
        projection,
    })
}

pub fn box_from_object(object: &NodeRef) -> Box3 {
    object.update_world();
    object.bounding_box()
}
