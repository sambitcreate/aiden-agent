//! Aiden's original, hardware-accurate procedural iPhone and iPad models. Port of
//! `renderer/lib/device-3d/hardware-models.ts`.

use std::f64::consts::PI;

use super::geometry::{
    Geometry, capsule, circle, continuous_rect, continuous_rect_radii, extrude_geometry, face, slab,
};
use super::model_kit::{FinishColors, MaterialKit, PartList, bake_scale, create_material_kit, lens_profile, place};
use super::model_registry::DeviceModelId;
use super::scene::{Material, NodeExt, NodeRef, create_group, create_mesh, material_ref};

pub const DISPLAY_HEIGHT: f64 = 2.2;
const MM_PER_INCH: f64 = 25.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Key,
    CameraControl,
}

#[derive(Debug, Clone, Copy)]
pub struct SideButton {
    pub side: Side,
    /// Centre distance from the top of the body, mm.
    pub from_top: f64,
    pub length: f64,
    pub kind: ButtonKind,
}

#[derive(Debug, Clone, Copy)]
pub struct EdgeKey {
    pub from_right: f64,
    pub length: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct RearPart {
    /// Distance from the right edge in front view, which is the left edge seen from the back, mm.
    pub from_right: f64,
    pub from_top: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Island {
    pub width: f64,
    pub height: f64,
    pub from_top: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct FrontCamera {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, Copy)]
pub enum BackSpec {
    Plateau { height: f64, rise: f64, window_inset: f64 },
    Bump { width: f64, height: f64, inset: f64, rise: f64 },
}

#[derive(Debug, Clone, Copy)]
pub struct PortSpec {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakerEdge {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy)]
pub struct SpeakerSpec {
    pub from: f64,
    pub to: f64,
    pub holes: usize,
    pub edges: &'static [SpeakerEdge],
}

#[derive(Debug, Clone, Copy)]
pub struct BodySpec {
    pub width: f64,
    pub height: f64,
    pub depth: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct PixelSpec {
    pub width: f64,
    pub height: f64,
    pub ppi: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct HandsetSpec {
    pub id: DeviceModelId,
    pub body: BodySpec,
    pub pixels: PixelSpec,
    pub display_radius: f64,
    pub rail: f64,
    pub island: Option<Island>,
    pub front_camera: Option<FrontCamera>,
    pub back: BackSpec,
    pub lenses: &'static [RearPart],
    pub lens_rise: f64,
    pub flash: RearPart,
    pub lidar: Option<RearPart>,
    pub microphone: Option<RearPart>,
    pub buttons: &'static [SideButton],
    pub edge_keys: &'static [EdgeKey],
    pub port: PortSpec,
    pub speakers: SpeakerSpec,
    pub finish: FinishColors,
}

const PRO_LENSES: &[RearPart] = &[
    RearPart { from_right: 14.4, from_top: 14.3, radius: 6.4 },
    RearPart { from_right: 14.4, from_top: 33.6, radius: 6.4 },
    RearPart { from_right: 32.5, from_top: 23.9, radius: 6.4 },
];

const PRO_FLASH: RearPart = RearPart { from_right: 57.7, from_top: 13.8, radius: 3.0 };
const PRO_LIDAR: RearPart = RearPart { from_right: 58.0, from_top: 34.2, radius: 3.2 };
const PRO_MIC: RearPart = RearPart { from_right: 58.0, from_top: 24.0, radius: 0.45 };

const NATURAL_TITANIUM: FinishColors = FinishColors { frame: 0xa29d94, back: 0x8f8b84, plateau: Some(0x9d988f) };
const IPAD_FINISH: FinishColors = FinishColors { frame: 0xa7aaae, back: 0xa7aaae, plateau: Some(0xa7aaae) };

const PRO_ISLAND: Island = Island { width: 20.7, height: 6.1, from_top: 1.9 };

const PRO_BUTTONS: &[SideButton] = &[
    SideButton { side: Side::Left, from_top: 33.0, length: 7.4, kind: ButtonKind::Key },
    SideButton { side: Side::Left, from_top: 48.4, length: 11.2, kind: ButtonKind::Key },
    SideButton { side: Side::Left, from_top: 62.6, length: 11.2, kind: ButtonKind::Key },
    SideButton { side: Side::Right, from_top: 55.5, length: 17.7, kind: ButtonKind::Key },
    SideButton { side: Side::Right, from_top: 98.4, length: 17.1, kind: ButtonKind::CameraControl },
];

const PRO_MAX_BUTTONS: &[SideButton] = &[
    SideButton { side: Side::Left, from_top: 35.5, length: 7.4, kind: ButtonKind::Key },
    SideButton { side: Side::Left, from_top: 52.0, length: 11.2, kind: ButtonKind::Key },
    SideButton { side: Side::Left, from_top: 66.6, length: 11.2, kind: ButtonKind::Key },
    SideButton { side: Side::Right, from_top: 60.0, length: 17.7, kind: ButtonKind::Key },
    SideButton { side: Side::Right, from_top: 107.0, length: 17.1, kind: ButtonKind::CameraControl },
];

const IPAD_BUTTONS: &[SideButton] = &[
    SideButton { side: Side::Right, from_top: 26.0, length: 12.0, kind: ButtonKind::Key },
    SideButton { side: Side::Right, from_top: 41.0, length: 12.0, kind: ButtonKind::Key },
];

const IPAD_EDGE_KEYS: &[EdgeKey] = &[EdgeKey { from_right: 24.0, length: 16.0 }];

const BOTTOM: &[SpeakerEdge] = &[SpeakerEdge::Bottom];
const BOTH: &[SpeakerEdge] = &[SpeakerEdge::Top, SpeakerEdge::Bottom];

/// 6.3-inch class iPhone Pro: 150.0 × 71.9 × 8.75 mm, 2622 × 1206 at 460 ppi.
pub const IPHONE_PRO: HandsetSpec = HandsetSpec {
    id: DeviceModelId::IphonePro,
    body: BodySpec { width: 71.9, height: 150.0, depth: 8.75, radius: 11.0 },
    pixels: PixelSpec { width: 1206.0, height: 2622.0, ppi: 460.0 },
    display_radius: 9.1,
    rail: 0.9,
    island: Some(PRO_ISLAND),
    front_camera: None,
    back: BackSpec::Plateau { height: 48.8, rise: 2.0, window_inset: 3.8 },
    lenses: PRO_LENSES,
    lens_rise: 2.9,
    flash: PRO_FLASH,
    lidar: Some(PRO_LIDAR),
    microphone: Some(PRO_MIC),
    buttons: PRO_BUTTONS,
    edge_keys: &[],
    port: PortSpec { width: 9.0, height: 3.3 },
    speakers: SpeakerSpec { from: 9.0, to: 20.5, holes: 6, edges: BOTTOM },
    finish: NATURAL_TITANIUM,
};

/// 6.9-inch class iPhone Pro Max: 163.4 × 78.0 × 8.75 mm, 2868 × 1320 at 460 ppi.
pub const IPHONE_PRO_MAX: HandsetSpec = HandsetSpec {
    id: DeviceModelId::IphoneProMax,
    body: BodySpec { width: 78.0, height: 163.4, depth: 8.75, radius: 12.0 },
    pixels: PixelSpec { width: 1320.0, height: 2868.0, ppi: 460.0 },
    display_radius: 9.8,
    rail: 0.9,
    island: Some(PRO_ISLAND),
    front_camera: None,
    back: BackSpec::Plateau { height: 48.8, rise: 2.0, window_inset: 3.8 },
    lenses: PRO_LENSES,
    lens_rise: 2.9,
    flash: PRO_FLASH,
    lidar: Some(PRO_LIDAR),
    microphone: Some(PRO_MIC),
    buttons: PRO_MAX_BUTTONS,
    edge_keys: &[],
    port: PortSpec { width: 9.0, height: 3.3 },
    speakers: SpeakerSpec { from: 9.5, to: 23.0, holes: 7, edges: BOTTOM },
    finish: NATURAL_TITANIUM,
};

/// 13-inch iPad Pro (M4/M5 chassis): 281.6 × 215.5 × 5.1 mm, 2064 × 2752 at 264 ppi.
pub const IPAD_PRO_13: HandsetSpec = HandsetSpec {
    id: DeviceModelId::IpadPro13,
    body: BodySpec { width: 215.5, height: 281.6, depth: 5.1, radius: 13.4 },
    pixels: PixelSpec { width: 2064.0, height: 2752.0, ppi: 264.0 },
    display_radius: 5.0,
    rail: 0.7,
    island: None,
    // The front camera sits on the landscape edge, the right bezel in portrait.
    front_camera: Some(FrontCamera { x: 103.5, y: 0.0, radius: 1.1 }),
    back: BackSpec::Bump { width: 17.5, height: 26.0, inset: 7.5, rise: 1.2 },
    lenses: &[RearPart { from_right: 16.25, from_top: 14.0, radius: 5.0 }],
    lens_rise: 1.1,
    flash: RearPart { from_right: 16.25, from_top: 28.2, radius: 1.9 },
    lidar: Some(RearPart { from_right: 16.25, from_top: 22.6, radius: 2.6 }),
    microphone: Some(RearPart { from_right: 20.4, from_top: 30.2, radius: 0.4 }),
    buttons: IPAD_BUTTONS,
    edge_keys: IPAD_EDGE_KEYS,
    port: PortSpec { width: 9.0, height: 2.6 },
    speakers: SpeakerSpec { from: 58.0, to: 70.0, holes: 6, edges: BOTH },
    finish: IPAD_FINISH,
};

pub fn handset_spec(id: DeviceModelId) -> Option<&'static HandsetSpec> {
    match id {
        DeviceModelId::IphonePro => Some(&IPHONE_PRO),
        DeviceModelId::IphoneProMax => Some(&IPHONE_PRO_MAX),
        DeviceModelId::IpadPro13 => Some(&IPAD_PRO_13),
        DeviceModelId::IphoneDuo => None,
    }
}

/// Active display area in millimetres, from the framebuffer's pixel size and density.
pub fn display_size(spec: &HandsetSpec) -> (f64, f64) {
    ((spec.pixels.width / spec.pixels.ppi) * MM_PER_INCH, (spec.pixels.height / spec.pixels.ppi) * MM_PER_INCH)
}

fn side_key(parts: &mut PartList, kit: &MaterialKit, spec: &HandsetSpec, button: SideButton) {
    let (width, height, depth) = (spec.body.width, spec.body.height, spec.body.depth);
    let sign = if button.side == Side::Right { 1.0 } else { -1.0 };
    let y = height / 2.0 - button.from_top;
    let thickness = (depth * 0.36).min(3.2);
    if button.kind == ButtonKind::CameraControl {
        let surround = face(&capsule(thickness + 0.7, button.length + 0.7, 0.0, 0.0), 0.0, false);
        let crystal = face(&capsule(thickness, button.length, 0.0, 0.0), 0.0, false);
        let surround_matrix = place(sign * (width / 2.0 + 0.02), y, 0.0, 0.0, sign * (PI / 2.0), 0.0);
        let crystal_matrix = place(sign * (width / 2.0 + 0.05), y, 0.0, 0.0, sign * (PI / 2.0), 0.0);
        parts.add(&kit.polished, &surround, Some(&surround_matrix));
        parts.add(&kit.lens_glass, &crystal, Some(&crystal_matrix));
        surround.dispose();
        crystal.dispose();
        return;
    }
    let protrusion = 0.5;
    let key =
        extrude_geometry(&capsule(thickness - 0.3, button.length - 0.3, 0.0, 0.0), protrusion, true, 0.15, 0.15, 2);
    let matrix = place(sign * (width / 2.0 - 0.25), y, 0.0, 0.0, sign * (PI / 2.0), 0.0);
    parts.add(&kit.key, &key, Some(&matrix));
    key.dispose();
}

fn edge_key(parts: &mut PartList, kit: &MaterialKit, spec: &HandsetSpec, key: EdgeKey) {
    let (width, height, depth) = (spec.body.width, spec.body.height, spec.body.depth);
    let thickness = (depth * 0.4).min(2.2);
    let geometry = extrude_geometry(&capsule(key.length - 0.3, thickness - 0.3, 0.0, 0.0), 0.45, true, 0.15, 0.15, 2);
    let matrix = place(width / 2.0 - key.from_right, height / 2.0 - 0.25, 0.0, -PI / 2.0, 0.0, 0.0);
    parts.add(&kit.key, &geometry, Some(&matrix));
    geometry.dispose();
}

/// Port and speaker holes on a flat end of the rail, facing ±Y.
fn edge_openings(parts: &mut PartList, kit: &MaterialKit, spec: &HandsetSpec) {
    let height = spec.body.height;
    let port = face(&capsule(spec.port.width, spec.port.height, 0.0, 0.0), 0.0, false);
    let port_matrix = place(0.0, -height / 2.0 - 0.03, 0.0, PI / 2.0, 0.0, 0.0);
    parts.add(&kit.dark, &port, Some(&port_matrix));
    port.dispose();
    let hole = face(&circle(0.55f64.min(spec.port.height * 0.18), 0.0, 0.0), 0.0, false);
    let speakers = spec.speakers;
    for edge in speakers.edges {
        let y = if *edge == SpeakerEdge::Bottom { -height / 2.0 - 0.03 } else { height / 2.0 + 0.03 };
        let turn = if *edge == SpeakerEdge::Bottom { PI / 2.0 } else { -PI / 2.0 };
        for sign in [-1.0, 1.0] {
            for index in 0..speakers.holes {
                let x = sign
                    * (speakers.from
                        + ((speakers.to - speakers.from) * index as f64) / (speakers.holes - 1).max(1) as f64);
                let matrix = place(x, y, 0.0, turn, 0.0, 0.0);
                parts.add(&kit.dark, &hole, Some(&matrix));
            }
        }
    }
    hole.dispose();
}

/// Lenses, flash and sensors on the back. Positions are measured from the camera corner.
fn rear_camera(parts: &mut PartList, kit: &MaterialKit, spec: &HandsetSpec, surface: f64) {
    let (width, height) = (spec.body.width, spec.body.height);
    let at = |part: RearPart| (width / 2.0 - part.from_right, height / 2.0 - part.from_top);
    let mut templates: Vec<(f64, super::model_kit::LensProfile)> = Vec::new();
    for lens in spec.lenses {
        let template = match templates.iter().position(|(radius, _)| (*radius - lens.radius).abs() < 1e-12) {
            Some(index) => &templates[index].1,
            None => {
                templates.push((lens.radius, lens_profile(lens.radius, spec.lens_rise)));
                let index = templates.len() - 1;
                &templates[index].1
            }
        };
        let (x, y) = at(*lens);
        let matrix = place(x, y, surface, 0.0, PI, 0.0);
        parts.add(&kit.polished, &template.ring, Some(&matrix));
        parts.add(&kit.lens_glass, &template.glass, Some(&matrix));
        parts.add(&kit.lens_iris, &template.iris, Some(&matrix));
    }
    for (_, template) in templates {
        template.ring.dispose();
        template.glass.dispose();
        template.iris.dispose();
    }
    let (fx, fy) = at(spec.flash);
    let flash_ring = face(&circle(spec.flash.radius, 0.0, 0.0), 0.0, true);
    let flash_lens = face(&circle(spec.flash.radius * 0.72, 0.0, 0.0), 0.0, true);
    let ring_matrix = place(fx, fy, surface - 0.05, 0.0, 0.0, 0.0);
    let lens_matrix = place(fx, fy, surface - 0.08, 0.0, 0.0, 0.0);
    parts.add(&kit.dark, &flash_ring, Some(&ring_matrix));
    parts.add(&kit.flash, &flash_lens, Some(&lens_matrix));
    flash_ring.dispose();
    flash_lens.dispose();
    if let Some(lidar) = spec.lidar {
        let (x, y) = at(lidar);
        let geometry = face(&circle(lidar.radius, 0.0, 0.0), 0.0, true);
        let matrix = place(x, y, surface - 0.06, 0.0, 0.0, 0.0);
        parts.add(&kit.lens_iris, &geometry, Some(&matrix));
        geometry.dispose();
    }
    if let Some(microphone) = spec.microphone {
        let (x, y) = at(microphone);
        let geometry = face(&circle(microphone.radius, 0.0, 0.0), 0.0, true);
        let matrix = place(x, y, surface - 0.06, 0.0, 0.0, 0.0);
        parts.add(&kit.cutout, &geometry, Some(&matrix));
        geometry.dispose();
    }
}

/// Builds one handset, in mm, then scales it so the display is 2.2 units tall.
pub fn build_handset(spec: &HandsetSpec) -> NodeRef {
    let kit = create_material_kit(spec.finish);
    let mut parts = PartList::new();
    let (width, height, depth, radius) = (spec.body.width, spec.body.height, spec.body.depth, spec.body.radius);
    let (display_width, display_height) = display_size(spec);
    let rail = spec.rail;
    let front = depth / 2.0;
    let back = -depth / 2.0;
    let root = create_group(spec.id.as_str());

    // Frame: one slab with a rounded rail on both faces.
    let body = slab(
        &continuous_rect(width - rail * 2.0, height - rail * 2.0, radius - rail, 0.0, 0.0),
        back,
        front,
        rail,
        5,
        18,
    );
    parts.add(&kit.frame, &body, None);
    body.dispose();

    // Cover glass over the flat front, then the display and its cut-outs.
    let glass = face(
        &continuous_rect(width - rail * 2.0 + 0.2, height - rail * 2.0 + 0.2, radius - rail, 0.0, 0.0),
        front + 0.02,
        false,
    );
    parts.add(&kit.front_glass, &glass, None);
    glass.dispose();
    let screen_geometry =
        face(&continuous_rect(display_width, display_height, spec.display_radius, 0.0, 0.0), front + 0.06, false);
    let screen =
        create_mesh("device-screen", screen_geometry, material_ref(Material::new("screen-placeholder", 0x000000)));
    if let Some(island) = spec.island {
        let island_y = display_height / 2.0 - island.from_top - island.height / 2.0;
        let geometry = face(&capsule(island.width, island.height, 0.0, island_y), front + 0.14, false);
        parts.add(&kit.cutout, &geometry, None);
        geometry.dispose();
        let lens = face(
            &circle(island.height * 0.21, island.width / 2.0 - island.height * 0.55, island_y),
            front + 0.18,
            false,
        );
        parts.add(&kit.lens_iris, &lens, None);
        lens.dispose();
    }
    if let Some(camera) = spec.front_camera {
        let geometry = face(&circle(camera.radius, camera.x, camera.y), front + 0.05, false);
        parts.add(&kit.lens_iris, &geometry, None);
        geometry.dispose();
    }

    // Back: frosted glass and a raised camera plateau, or a unibody with a camera bump.
    let camera_surface = match spec.back {
        BackSpec::Plateau { height: plateau_height, rise, window_inset } => {
            let plateau_bottom = height / 2.0 - plateau_height;
            let window_top = plateau_bottom - 1.4;
            let window_bottom = -height / 2.0 + window_inset;
            let window_height = window_top - window_bottom;
            let window_glass = face(
                &continuous_rect_radii(
                    width - window_inset * 2.0,
                    window_height,
                    [3.5, 3.5, radius - window_inset, radius - window_inset],
                    0.0,
                    window_bottom + window_height / 2.0,
                ),
                back - 0.03,
                true,
            );
            parts.add(&kit.back_glass, &window_glass, None);
            window_glass.dispose();
            let shelf_rail = 0.7;
            let shelf_width = width - rail * 2.0 - shelf_rail * 2.0 - 0.2;
            let shelf_top = height / 2.0 - rail - shelf_rail - 0.1;
            let shelf_bottom = plateau_bottom + shelf_rail;
            let shelf_corner = radius - rail - shelf_rail - 0.1;
            let shelf = slab(
                &continuous_rect_radii(
                    shelf_width,
                    shelf_top - shelf_bottom,
                    [shelf_corner, shelf_corner, 6.0, 6.0],
                    0.0,
                    (shelf_top + shelf_bottom) / 2.0,
                ),
                back - rise,
                back + 0.4,
                shelf_rail,
                4,
                16,
            );
            parts.add(&kit.plateau, &shelf, None);
            shelf.dispose();
            back - rise
        }
        BackSpec::Bump { width: bump_width, height: bump_height, inset, rise } => {
            let cx = width / 2.0 - inset - bump_width / 2.0;
            let cy = height / 2.0 - inset - bump_height / 2.0;
            let raised = slab(
                &continuous_rect(bump_width, bump_height, bump_width.min(bump_height) / 2.0, cx, cy),
                back - rise,
                back + 0.3,
                0.45,
                3,
                18,
            );
            parts.add(&kit.plateau, &raised, None);
            raised.dispose();
            back - rise
        }
    };
    rear_camera(&mut parts, &kit, spec, camera_surface);

    for button in spec.buttons {
        side_key(&mut parts, &kit, spec, *button);
    }
    for key in spec.edge_keys {
        edge_key(&mut parts, &kit, spec, *key);
    }
    edge_openings(&mut parts, &kit, spec);

    parts.merge_into(&root, spec.id.as_str());
    root.add(&screen);
    bake_scale(&root, DISPLAY_HEIGHT / display_height);
    root
}

/// Builds a fresh, independently disposable hardware model. Duo bodies come from `duo_model`.
pub fn build_handset_model(id: DeviceModelId) -> NodeRef {
    let spec = handset_spec(id).unwrap_or(&IPHONE_PRO);
    build_handset(spec)
}

/// Test and debugging helper: every geometry in a model.
pub fn model_geometries(root: &NodeRef) -> Vec<Geometry> {
    let mut geometries: Vec<Geometry> = Vec::new();
    root.traverse(&mut |object| {
        if let Some(geometry) = object.geometry()
            && !geometries.iter().any(|entry| entry.same(&geometry))
        {
            geometries.push(geometry);
        }
    });
    geometries
}
