//! Shared building blocks for Aiden's original procedural device models. Port of
//! `renderer/lib/device-3d/model-kit.ts`.

use std::f64::consts::PI;

use super::geometry::{
    Geometry, continuous_rect, extrude_geometry, face, lathe_geometry, merge_geometries, shape_geometry, slab,
};
use super::math::{Matrix4, Vec2, Vec3};
use super::scene::{Material, MaterialRef, NodeExt, NodeRef, Texture, create_mesh, material_ref};

#[derive(Debug, Clone, Copy)]
pub struct FinishColors {
    pub frame: u32,
    pub back: u32,
    pub plateau: Option<u32>,
}

pub struct MaterialKit {
    pub frame: MaterialRef,
    pub key: MaterialRef,
    pub polished: MaterialRef,
    pub front_glass: MaterialRef,
    pub back_glass: MaterialRef,
    pub plateau: MaterialRef,
    pub lens_glass: MaterialRef,
    pub lens_iris: MaterialRef,
    pub dark: MaterialRef,
    pub flash: MaterialRef,
    pub cutout: MaterialRef,
}

fn color_components(color: u32) -> (f64, f64, f64) {
    let r = f64::from((color >> 16) & 0xff) / 255.0;
    let g = f64::from((color >> 8) & 0xff) / 255.0;
    let b = f64::from(color & 0xff) / 255.0;
    (r, g, b)
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, l)
}

fn hue_to_rgb(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 1.0 / 2.0 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

fn offset_hsl_lightness(color: u32, lightness_delta: f64) -> u32 {
    let (r, g, b) = color_components(color);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let l = (l + lightness_delta).clamp(0.0, 1.0);
    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        (hue_to_rgb(p, q, h + 1.0 / 3.0), hue_to_rgb(p, q, h), hue_to_rgb(p, q, h - 1.0 / 3.0))
    };
    let to_byte = |value: f64| -> u32 { (value.clamp(0.0, 1.0) * 255.0).round() as u32 };
    (to_byte(r) << 16) | (to_byte(g) << 8) | to_byte(b)
}

pub fn create_material_kit(finish: FinishColors) -> MaterialKit {
    let polished_color = offset_hsl_lightness(finish.frame, 0.08);
    let plateau_color = finish.plateau.unwrap_or(finish.frame);
    MaterialKit {
        frame: material_ref(Material::new("frame", finish.frame).with_metalness(1.0, 0.34).with_clearcoat(0.25, 0.4)),
        key: material_ref(Material::new("key", finish.frame).with_metalness(1.0, 0.26)),
        polished: material_ref(Material::new("polished", polished_color).with_metalness(1.0, 0.14)),
        front_glass: material_ref(
            Material::new("front-glass", 0x040507).with_metalness(0.05, 0.2).with_clearcoat(0.2, 0.2),
        ),
        back_glass: material_ref(
            Material::new("back-glass", finish.back).with_metalness(0.15, 0.58).with_clearcoat(0.35, 0.7),
        ),
        plateau: material_ref(
            Material::new("plateau", plateau_color).with_metalness(0.92, 0.42).with_clearcoat(0.2, 0.5),
        ),
        lens_glass: material_ref(
            Material::new("lens-glass", 0x0a0f1f).with_metalness(0.4, 0.04).with_clearcoat(1.0, 0.02),
        ),
        lens_iris: material_ref(
            Material::new("lens-iris", 0x02030a).with_metalness(0.2, 0.25).with_clearcoat(1.0, 0.0),
        ),
        dark: material_ref(Material::new("dark", 0x0b0c0e).with_metalness(0.3, 0.55)),
        flash: material_ref(Material {
            emissive: 0x2a261c,
            ..Material::new("flash", 0xf1ead8).with_metalness(0.0, 0.35)
        }),
        cutout: material_ref(Material::new("cutout", 0x000000)),
    }
}

/// Collects static parts by material and merges them into one mesh per material.
pub struct PartList {
    entries: Vec<(MaterialRef, Vec<Geometry>)>,
}

impl Default for PartList {
    fn default() -> Self {
        Self::new()
    }
}

impl PartList {
    pub fn new() -> Self {
        Self { entries: Vec::new() }
    }

    /// Copies `geometry` (optionally placed by `matrix`); the caller keeps and disposes its template.
    pub fn add(&mut self, material: &MaterialRef, geometry: &Geometry, matrix: Option<&Matrix4>) {
        let mut flat = geometry.clone_deep();
        if let Some(matrix) = matrix {
            flat.apply_matrix4(matrix);
        }
        if flat.is_indexed() {
            flat = flat.to_non_indexed();
        }
        let mut found = None;
        for (index, (entry_material, list)) in self.entries.iter_mut().enumerate() {
            if std::rc::Rc::ptr_eq(entry_material, material) {
                list.push(flat.clone());
                found = Some(index);
                break;
            }
        }
        if found.is_none() {
            self.entries.push((material.clone(), vec![flat]));
        }
    }

    /// Adds one merged mesh per material to `parent`. Source geometries are released.
    pub fn merge_into(&mut self, parent: &NodeRef, prefix: &str) {
        let entries = std::mem::take(&mut self.entries);
        for (material, geometries) in entries {
            if geometries.is_empty() {
                continue;
            }
            let merged = if geometries.len() == 1 {
                geometries[0].clone_deep()
            } else {
                merge_geometries(&geometries).unwrap_or_else(Geometry::empty)
            };
            if geometries.len() > 1 {
                for geometry in &geometries {
                    geometry.dispose();
                }
            }
            let _ignored = merged.compute_bounding_box();
            merged.compute_bounding_sphere();
            let material_name = material.borrow().name.clone();
            let suffix = if material_name.is_empty() { "part" } else { &material_name };
            let mesh = create_mesh(&format!("{prefix}-{suffix}"), merged, material.clone());
            parent.add(&mesh);
        }
    }
}

/// Translation/rotation helper for placing a reusable part.
pub fn place(x: f64, y: f64, z: f64, rotate_x: f64, rotate_y: f64, rotate_z: f64) -> Matrix4 {
    let mut matrix = Matrix4::make_rotation_z(rotate_z);
    if rotate_y != 0.0 {
        matrix.premultiply(&Matrix4::make_rotation_y(rotate_y));
    }
    if rotate_x != 0.0 {
        matrix.premultiply(&Matrix4::make_rotation_x(rotate_x));
    }
    matrix.premultiply(&Matrix4::make_translation(x, y, z));
    matrix
}

/// Uniformly scales every geometry under `root` in place, so each mesh keeps an identity transform.
pub fn bake_scale(root: &NodeRef, scale: f64) {
    let matrix = Matrix4::make_scale(scale, scale, scale);
    let mut seen: Vec<Geometry> = Vec::new();
    root.traverse(&mut |object| {
        if let Some(geometry) = object.geometry()
            && !seen.iter().any(|entry| entry.same(&geometry))
        {
            geometry.apply_matrix4(&matrix);
            let _ignored = geometry.compute_bounding_box();
            geometry.compute_bounding_sphere();
            seen.push(geometry);
        }
        if !std::rc::Rc::ptr_eq(object, root) {
            let position = object.position();
            object.set_position(position * scale);
        }
    });
}

pub struct LensProfile {
    pub ring: Geometry,
    pub glass: Geometry,
    pub iris: Geometry,
}

/// A camera lens assembly turned on a lathe: polished guard ring, black barrel, and a recessed
/// glass element. Faces +Z from z = 0; callers rotate it onto the back.
pub fn lens_profile(outer: f64, height: f64) -> LensProfile {
    let wall = outer * 0.16;
    let ring_points = [
        Vec2::new(outer, 0.0),
        Vec2::new(outer, height * 0.82),
        Vec2::new(outer - wall * 0.35, height),
        Vec2::new(outer - wall, height),
        Vec2::new(outer - wall * 1.15, height * 0.7),
    ];
    let ring = lathe_geometry(&ring_points, 48);
    ring.rotate_x(PI / 2.0);
    let glass_radius = outer - wall * 1.1;
    let glass_points = [
        Vec2::new(0.0, height * 0.66),
        Vec2::new(glass_radius * 0.6, height * 0.665),
        Vec2::new(glass_radius, height * 0.7),
    ];
    let glass = lathe_geometry(&glass_points, 48);
    glass.rotate_x(PI / 2.0);
    let iris_points = [Vec2::new(0.0, height * 0.675), Vec2::new(glass_radius * 0.42, height * 0.677)];
    let iris = lathe_geometry(&iris_points, 32);
    iris.rotate_x(PI / 2.0);
    LensProfile { ring, glass, iris }
}

pub fn cutout_material() -> MaterialRef {
    material_ref(Material::new("cutout", 0))
}

pub fn screen_placeholder_material(name: &str) -> MaterialRef {
    material_ref(Material::new(name, 0))
}

pub fn screen_material(texture: Texture) -> MaterialRef {
    material_ref(Material::new("screen", 0xffffff).with_map(texture).with_tone_mapped(false))
}

// Re-exported for models that build simple faces.
pub fn flat_face(shape: &super::geometry::Shape, z: f64, back: bool) -> Geometry {
    face(shape, z, back)
}

pub fn flat_shape(shape: &super::geometry::Shape) -> Geometry {
    shape_geometry(shape, 0.0, false)
}

pub fn rounded_rect_shape(width: f64, height: f64, radius: f64) -> super::geometry::Shape {
    continuous_rect(width, height, radius, 0.0, 0.0)
}

pub fn slab_part(
    shape: &super::geometry::Shape,
    z_back: f64,
    z_front: f64,
    bevel: f64,
    segments: usize,
    curve_segments: usize,
) -> Geometry {
    slab(shape, z_back, z_front, bevel, segments, curve_segments)
}

pub fn extruded_part(
    shape: &super::geometry::Shape,
    depth: f64,
    bevel_enabled: bool,
    bevel_size: f64,
    bevel_thickness: f64,
    bevel_segments: usize,
) -> Geometry {
    extrude_geometry(shape, depth, bevel_enabled, bevel_size, bevel_thickness, bevel_segments)
}

pub fn vec3_scale(v: Vec3, scale: f64) -> Vec3 {
    v * scale
}
