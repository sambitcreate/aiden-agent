//! Aiden's original procedural iPhone Duo: two thin leaves on a hinge barrel. Port of
//! `renderer/lib/device-3d/duo-model.ts`.

use std::f64::consts::PI;

use super::geometry::{capsule, circle, continuous_rect_radii, cylinder_geometry, extrude_geometry, face};
use super::model_kit::{FinishColors, MaterialKit, PartList, bake_scale, create_material_kit, lens_profile, place};
use super::scene::{Material, NodeExt, NodeRef, create_group, create_mesh, material_ref};

pub const DUO_COVER_PIXELS: (u32, u32) = (784, 1140);
/// The cover's front camera, from the hole in the simulator's own cover display mask:
/// centre and radius as fractions of the framebuffer's width and height, seen from the cover's front.
pub const DUO_COVER_CAMERA: (f64, f64, f64) = (1255.0 / 1398.0, 143.0 / 2034.0, 55.0 / 1398.0);
/// The inner panel's canvas, already turned a quarter onto the open leaves.
pub const DUO_INNER_PIXELS: (u32, u32) = (1600, 1125);

/// Millimetre layout. Exported for the model's geometry tests.
#[derive(Debug, Clone, Copy)]
pub struct DuoLayout {
    pub display_height: f64,
    pub display_half_width: f64,
    pub display_radius: f64,
    pub leaf_width: f64,
    pub leaf_height: f64,
    pub thickness: f64,
    pub rail: f64,
    pub corner_radius: f64,
    /// Seam between each leaf and the hinge line.
    pub seam: f64,
    pub cover_height: f64,
    pub cover_width: f64,
    pub cover_radius: f64,
    pub plateau_height: f64,
    pub plateau_rise: f64,
}

pub const DUO_LAYOUT: DuoLayout = {
    let display_height = 141.6;
    let display_half_width = (display_height * (DUO_INNER_PIXELS.0 as f64 / DUO_INNER_PIXELS.1 as f64)) / 2.0;
    let leaf_width = display_half_width + 2.5;
    let leaf_height = display_height + 5.8;
    let cover_height = 139.0;
    DuoLayout {
        display_height,
        display_half_width,
        display_radius: 8.0,
        leaf_width,
        leaf_height,
        thickness: 5.2,
        rail: 0.8,
        corner_radius: 10.0,
        seam: 0.15,
        cover_height,
        cover_width: (cover_height * DUO_COVER_PIXELS.0 as f64) / DUO_COVER_PIXELS.1 as f64,
        cover_radius: 9.0,
        plateau_height: 40.0,
        plateau_rise: 1.6,
    }
};

/// Scale so the inner display is 2.2 units tall, matching the phone models.
pub const DUO_SCALE: f64 = 2.2 / DUO_LAYOUT.display_height;

const LIGHT_TITANIUM: FinishColors = FinishColors { frame: 0xb9b3a8, back: 0xa9a399, plateau: Some(0xb3ada2) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafSide {
    Left,
    Right,
}

impl LeafSide {
    fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Leaf outline: rounded outer corners, a square edge along the hinge.
fn leaf_outline(side: LeafSide, inset: f64) -> super::geometry::Shape {
    let l = DUO_LAYOUT;
    let width = l.leaf_width - l.seam - inset * 2.0;
    let height = l.leaf_height - inset * 2.0;
    let cx = if side == LeafSide::Left { -1.0 } else { 1.0 } * (l.seam + inset + width / 2.0);
    let r = (l.corner_radius - inset).max(0.0);
    let radii = if side == LeafSide::Left { [r, 0.0, 0.0, r] } else { [0.0, r, r, 0.0] };
    continuous_rect_radii(width, height, radii, cx, 0.0)
}

fn side_key(parts: &mut PartList, kit: &MaterialKit, from_top: f64, length: f64) {
    let l = DUO_LAYOUT;
    let thickness = l.thickness * 0.42;
    let key = extrude_geometry(&capsule(thickness - 0.3, length - 0.3, 0.0, 0.0), 0.45, true, 0.15, 0.15, 2);
    // Keys sit on the right leaf's outer edge, centred in its thickness.
    let matrix = place(l.leaf_width - 0.25, l.leaf_height / 2.0 - from_top, -l.thickness / 2.0, 0.0, PI / 2.0, 0.0);
    parts.add(&kit.key, &key, Some(&matrix));
    key.dispose();
}

fn build_leaf(side: LeafSide, kit: &MaterialKit) -> NodeRef {
    let l = DUO_LAYOUT;
    let sign = if side == LeafSide::Left { -1.0 } else { 1.0 };
    let leaf = create_group(&format!("{}-half", side.as_str()));
    let mut parts = PartList::new();
    let t = l.thickness;

    let body = super::geometry::slab(&leaf_outline(side, l.rail), -t, -0.03, l.rail, 4, 16);
    parts.add(&kit.frame, &body, None);
    body.dispose();

    // Inner face: black cover glass around the display half.
    let bezel = create_mesh(
        &format!("inner-bezel-{}", side.as_str()),
        face(&leaf_outline(side, l.rail - 0.1), -0.015, false),
        kit.front_glass.clone(),
    );
    leaf.add(&bezel);

    let half_width = l.display_half_width;
    let display_radii = if side == LeafSide::Left {
        [l.display_radius, 0.0, 0.0, l.display_radius]
    } else {
        [0.0, l.display_radius, l.display_radius, 0.0]
    };
    let display = create_mesh(
        &format!("inner-display-{}", side.as_str()),
        face(
            &continuous_rect_radii(half_width, l.display_height, display_radii, (sign * half_width) / 2.0, 0.0),
            0.0,
            false,
        ),
        material_ref(Material::new("inner-placeholder", 0x000000)),
    );
    leaf.add(&display);

    let back_z = -t - 0.015;
    if side == LeafSide::Left {
        // The cover display fills most of the left leaf's back, inside black glass.
        let back_glass = face(&leaf_outline(side, l.rail - 0.1), back_z, true);
        parts.add(&kit.front_glass, &back_glass, None);
        back_glass.dispose();
        let cx = -(l.leaf_width + l.seam) / 2.0;
        let r = l.cover_radius;
        let cover = create_mesh(
            "cover-display",
            face(&continuous_rect_radii(l.cover_width, l.cover_height, [r, 0.0, 0.0, r], cx, 0.0), -t - 0.04, true),
            material_ref(Material::new("cover-placeholder", 0x000000)),
        );
        leaf.add(&cover);
        let (cam_x, cam_y, cam_radius) = DUO_COVER_CAMERA;
        let punch = face(
            &circle(cam_radius * l.cover_width, cx - (cam_x - 0.5) * l.cover_width, (0.5 - cam_y) * l.cover_height),
            -t - 0.09,
            true,
        );
        parts.add(&kit.cutout, &punch, None);
        punch.dispose();
        let slot = face(&capsule(4.2, 1.1, 0.0, 0.0), 0.0, false);
        for x in [-26.0, -32.0, -38.0] {
            let matrix = place(x, l.leaf_height / 2.0 + 0.03, -t / 2.0, -PI / 2.0, 0.0, 0.0);
            parts.add(&kit.dark, &slot, Some(&matrix));
        }
        slot.dispose();
    } else {
        // Frosted back glass under a full-width camera plateau.
        let plateau_bottom = l.leaf_height / 2.0 - l.plateau_height;
        let glass_top = plateau_bottom - 1.2;
        let glass_bottom = -l.leaf_height / 2.0 + 3.4;
        let glass_left = l.seam + 3.4;
        let glass_right = l.leaf_width - 3.4;
        let glass = face(
            &continuous_rect_radii(
                glass_right - glass_left,
                glass_top - glass_bottom,
                [3.0, 3.0, l.corner_radius - 3.4, 2.0],
                (glass_left + glass_right) / 2.0,
                (glass_top + glass_bottom) / 2.0,
            ),
            back_z,
            true,
        );
        parts.add(&kit.back_glass, &glass, None);
        glass.dispose();
        let shelf_rail = 0.6;
        let shelf_left = l.seam + l.rail + shelf_rail + 0.2;
        let shelf_right = l.leaf_width - l.rail - shelf_rail - 0.2;
        let shelf_top = l.leaf_height / 2.0 - l.rail - shelf_rail - 0.1;
        let shelf_bottom = plateau_bottom + shelf_rail;
        let corner = l.corner_radius - l.rail - shelf_rail;
        let shelf = super::geometry::slab(
            &continuous_rect_radii(
                shelf_right - shelf_left,
                shelf_top - shelf_bottom,
                [1.5, corner, 6.0, 4.0],
                (shelf_left + shelf_right) / 2.0,
                (shelf_top + shelf_bottom) / 2.0,
            ),
            -t - l.plateau_rise,
            -t + 0.4,
            shelf_rail,
            4,
            16,
        );
        parts.add(&kit.plateau, &shelf, None);
        shelf.dispose();
        let surface = -t - l.plateau_rise;
        let lens_y = l.leaf_height / 2.0 - l.plateau_height / 2.0 - 0.4;
        let lens = lens_profile(7.2, 2.4);
        for x in [0.6 * l.leaf_width, 0.81 * l.leaf_width] {
            let matrix = place(x, lens_y, surface, 0.0, PI, 0.0);
            parts.add(&kit.polished, &lens.ring, Some(&matrix));
            parts.add(&kit.lens_glass, &lens.glass, Some(&matrix));
            parts.add(&kit.lens_iris, &lens.iris, Some(&matrix));
        }
        lens.ring.dispose();
        lens.glass.dispose();
        lens.iris.dispose();
        let flash_x = 0.4 * l.leaf_width;
        let flash_ring = face(&circle(2.7, flash_x, lens_y + 6.5), surface - 0.05, true);
        let flash_lens = face(&circle(1.95, flash_x, lens_y + 6.5), surface - 0.08, true);
        let sensor = face(&circle(2.5, flash_x, lens_y - 6.0), surface - 0.06, true);
        let microphone = face(&circle(0.45, flash_x, lens_y), surface - 0.06, true);
        parts.add(&kit.dark, &flash_ring, None);
        parts.add(&kit.flash, &flash_lens, None);
        parts.add(&kit.lens_iris, &sensor, None);
        parts.add(&kit.cutout, &microphone, None);
        for geometry in [&flash_ring, &flash_lens, &sensor, &microphone] {
            geometry.dispose();
        }
        side_key(&mut parts, kit, 40.0, 18.0);
        side_key(&mut parts, kit, 70.0, 26.0);
        let port = face(&capsule(9.0, 2.6, 0.0, 0.0), 0.0, false);
        let port_matrix = place(l.leaf_width / 2.0, -l.leaf_height / 2.0 - 0.03, -t / 2.0, PI / 2.0, 0.0, 0.0);
        parts.add(&kit.dark, &port, Some(&port_matrix));
        port.dispose();
        let slot = face(&capsule(4.2, 1.1, 0.0, 0.0), 0.0, false);
        for x in [l.leaf_width / 2.0 + 14.0, l.leaf_width / 2.0 + 20.0, l.leaf_width / 2.0 + 26.0] {
            let matrix = place(x, -l.leaf_height / 2.0 - 0.03, -t / 2.0, PI / 2.0, 0.0, 0.0);
            parts.add(&kit.dark, &slot, Some(&matrix));
        }
        slot.dispose();
    }
    parts.merge_into(&leaf, side.as_str());
    leaf
}

/// Builds a fresh Duo asset. The hinge barrel is a fixed half-cylinder on the outside of the
/// hinge line: hidden inside the leaves when open, it becomes the rounded spine as they close.
pub fn build_duo_model() -> NodeRef {
    let l = DUO_LAYOUT;
    let kit = create_material_kit(LIGHT_TITANIUM);
    let asset = create_group("iphone-duo");
    let left = build_leaf(LeafSide::Left, &kit);
    let right = build_leaf(LeafSide::Right, &kit);
    let barrel = create_mesh(
        "hinge-barrel",
        cylinder_geometry(l.thickness, l.thickness, l.leaf_height - l.rail * 2.0 - 0.4, 40, 1, false, PI / 2.0, PI),
        kit.polished.clone(),
    );
    asset.add(&left);
    asset.add(&right);
    asset.add(&barrel);
    bake_scale(&asset, DUO_SCALE);
    asset
}
