//! Procedural book-style foldable scene. Port of
//! `renderer/lib/device-3d/android-fold-scene.ts`.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use super::geometry::{
    Geometry, Shape, box_geometry, circle_geometry, cylinder_geometry, extrude_geometry, plane_geometry, rounded_path,
    shape_geometry,
};
use super::interaction::Point;
use super::math::{EulerOrder, PerspectiveCamera, Vec3};
use super::phone_scene::PhoneDisplayLayout;
use super::scene::{
    Material, MaterialRef, NodeExt, NodeRef, Texture, create_group, create_mesh, material_ref, raycast_objects,
};

const HEIGHT: f64 = 2.2;
const DEPTH: f64 = 0.075;
const INSET: f64 = 0.026;
const CREASE: f64 = 0.004;
const BEVEL: f64 = 0.008;
// The hinge axis sits just above the inner screens so closed halves meet face to face.
const PIVOT_Z: f64 = DEPTH / 2.0 + 0.005;
const SPINE_RADIUS: f64 = PIVOT_Z + DEPTH / 2.0 - 0.002;
/// Width over height of the unfolded inner display until a live frame reports its own.
pub const DEFAULT_FOLD_INNER_ASPECT: f64 = 2076.0 / 2152.0;

/// Unfolded inner displays are near square in either orientation. Cover displays are phone shaped
/// (about 0.4-0.5, or 2-2.6 when rotated), so they never retune the body.
pub fn is_fold_inner_aspect(aspect: f64) -> bool {
    aspect.is_finite() && aspect > 0.75 && aspect < 1.5
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelSide {
    Left,
    Right,
}

fn panel_path(half_width: f64, side: PanelSide, inset: f64, radius: f64, hinge_inset: f64) -> Shape {
    let left = if side == PanelSide::Left { -half_width + inset } else { CREASE / 2.0 + hinge_inset };
    let right = if side == PanelSide::Left { -CREASE / 2.0 - hinge_inset } else { half_width - inset };
    let bottom = -HEIGHT / 2.0 + inset;
    let top = HEIGHT / 2.0 - inset;
    let mut path = Shape::new();
    match side {
        PanelSide::Left => {
            path.move_to(left + radius, bottom);
            path.line_to(right, bottom);
            path.line_to(right, top);
            path.line_to(left + radius, top);
            path.quadratic_curve_to(left, top, left, top - radius);
            path.line_to(left, bottom + radius);
            path.quadratic_curve_to(left, bottom, left + radius, bottom);
        }
        PanelSide::Right => {
            path.move_to(left, bottom);
            path.line_to(right - radius, bottom);
            path.quadratic_curve_to(right, bottom, right, bottom + radius);
            path.line_to(right, top - radius);
            path.quadratic_curve_to(right, top, right - radius, top);
            path.line_to(left, top);
        }
    }
    path.close_path();
    path
}

fn cover_path(half_width: f64) -> Shape {
    rounded_path(half_width - INSET * 2.0 - 0.02, HEIGHT - INSET * 2.0 - 0.04, 0.07)
}

pub struct FoldScene {
    pub root: NodeRef,
    pub orientation: NodeRef,
    pub width: f64,
    pub height: f64,
    pub inner_aspect: f64,
    left: NodeRef,
    spine: NodeRef,
    cover: NodeRef,
    inner_left: NodeRef,
    inner_right: NodeRef,
    inner_surface: NodeRef,
    continuous_geometry: Geometry,
    base_x: Vec<f64>,
    display_material: MaterialRef,
    cover_material: MaterialRef,
    materials: Vec<MaterialRef>,
    layout: Cell<PhoneDisplayLayout>,
    angle: Cell<f64>,
    captured_display: RefCell<Option<NodeRef>>,
}

impl FoldScene {
    pub fn has_set_angle(&self) -> bool {
        true
    }

    fn update_visible_screen(&self) {
        let inner_active = self.angle.get() >= 90.0;
        self.inner_surface.set_visible(inner_active);
        self.inner_left.set_visible(inner_active);
        self.inner_right.set_visible(inner_active);
        self.cover.set_visible(!inner_active);
    }

    pub fn set_angle(&self, next: f64) {
        let angle = next.clamp(0.0, 180.0);
        self.angle.set(angle);
        self.left.set_rotation_y(PI * (1.0 - angle / 180.0));
        let radians = self.left.rotation_y();
        self.spine.set_rotation_y(radians / 2.0);
        let cosine = radians.cos();
        let sine = radians.sin();
        let front_z = DEPTH / 2.0 + 0.004 - PIVOT_Z;
        self.continuous_geometry.with_data_mut(|data| {
            for (i, position) in data.positions.iter_mut().enumerate() {
                let x = self.base_x.get(i).copied().unwrap_or(0.0);
                let y = position[1];
                if x < 0.0 {
                    *position = [x * cosine + front_z * sine, y, -x * sine + front_z * cosine + PIVOT_Z];
                } else {
                    *position = [x, y, front_z + PIVOT_Z];
                }
            }
            data.bounding_box = None;
        });
        let _ignored = self.continuous_geometry.compute_bounding_box();
        self.continuous_geometry.compute_bounding_sphere();
        self.update_visible_screen();
    }

    pub fn set_display(&self, texture: Texture, next_layout: PhoneDisplayLayout) {
        self.layout.set(next_layout);
        self.display_material.borrow_mut().map = Some(texture.clone());
        self.cover_material.borrow_mut().map = Some(texture);
        let Some(cover_geometry) = self.cover.geometry() else { return };
        let bounds = cover_geometry.compute_bounding_box();
        let w = bounds.max.x - bounds.min.x;
        let h = bounds.max.y - bounds.min.y;
        if w == 0.0 || h == 0.0 {
            return;
        }
        cover_geometry.with_data_mut(|data| {
            if data.uvs.as_ref().is_none_or(|uvs| uvs.len() != data.positions.len()) {
                data.uvs = Some(vec![[0.0, 0.0]; data.positions.len()]);
            }
            if let Some(uvs) = data.uvs.as_mut() {
                for (i, position) in data.positions.iter().enumerate() {
                    let u = (position[0] - bounds.min.x) / w;
                    let v = (position[1] - bounds.min.y) / h;
                    if let Some(entry) = uvs.get_mut(i) {
                        *entry = [u, v];
                    }
                }
            }
        });
        self.update_visible_screen();
    }

    pub fn screen_point(&self, x: f64, y: f64, camera: &PerspectiveCamera, captured: bool) -> Option<Point> {
        self.orientation.update_world();
        let ray = camera.ray_from_ndc(x * 2.0 - 1.0, 1.0 - y * 2.0);
        let screens: Vec<NodeRef> = if self.cover.visible() {
            vec![self.cover.clone()]
        } else {
            vec![self.inner_left.clone(), self.inner_right.clone()]
        };
        let hits = raycast_objects(&screens, &ray, false);
        let hit = hits.into_iter().next();
        if hit.is_none() && !captured {
            *self.captured_display.borrow_mut() = None;
            return None;
        }
        let display = if let Some(hit) = &hit {
            hit.object.clone()
        } else {
            let captured_display = self.captured_display.borrow().clone();
            match captured_display {
                Some(display) if display.visible() => display,
                _ => screens.first()?.clone(),
            }
        };
        if hit.is_some() {
            *self.captured_display.borrow_mut() = Some(display.clone());
        }
        let local = if let Some(hit) = hit {
            hit.point
        } else {
            let world = display.borrow().matrix_world;
            let mut plane = Vec3::new(0.0, 0.0, 1.0);
            world.transform_direction(&mut plane);
            let point = Vec3::new(world.elements[12], world.elements[13], world.elements[14]);
            let distance = plane.dot(point - ray.origin) / plane.dot(ray.direction);
            if !distance.is_finite() {
                return None;
            }
            ray.origin + ray.direction * distance
        };
        let local = display.world_to_local(local);
        let geometry = display.geometry()?;
        let bounds = geometry.compute_bounding_box();
        let width = bounds.max.x - bounds.min.x;
        let height = bounds.max.y - bounds.min.y;
        if width == 0.0 || height == 0.0 {
            return None;
        }
        let u = ((local.x - bounds.min.x) / width).clamp(0.0, 1.0);
        let v = ((bounds.max.y - local.y) / height).clamp(0.0, 1.0);
        let across = if Rc::ptr_eq(&display, &self.cover) {
            u
        } else if Rc::ptr_eq(&display, &self.inner_left) {
            u / 2.0
        } else {
            (1.0 + u) / 2.0
        };
        if self.layout.get().rotation == PI {
            Some(Point::new(1.0 - across, 1.0 - v))
        } else {
            Some(Point::new(across, v))
        }
    }

    pub fn dispose(&self) {
        self.root.traverse(&mut |node| {
            if let Some(geometry) = node.geometry() {
                geometry.dispose();
            }
        });
        for material in &self.materials {
            material.borrow_mut().dispose();
        }
    }
}

pub fn create_android_fold_scene(
    texture: Texture,
    layout: PhoneDisplayLayout,
    initial_angle: f64,
    inner_aspect: f64,
) -> FoldScene {
    let inner_aspect =
        if inner_aspect.is_finite() && inner_aspect > 0.0 { inner_aspect } else { DEFAULT_FOLD_INNER_ASPECT };
    let screen_height = HEIGHT - 2.0 * INSET;
    let half_width = (inner_aspect * screen_height) / 2.0 + INSET;
    let root = create_group("");
    let orientation = create_group("");
    root.add(&orientation);
    let left = create_group("");
    let right = create_group("");
    orientation.add(&left);
    orientation.add(&right);
    let frame_metal = material_ref(Material::new("frame-metal", 0xa3abb2).with_metalness(0.9, 0.28));
    let polished_metal = material_ref(Material::new("polished-metal", 0xc4cad0).with_metalness(0.95, 0.16));
    let bezel = material_ref(Material::new("bezel", 0x0b0d10).with_metalness(0.1, 0.2).with_clearcoat(1.0, 0.0));
    let back_glass =
        material_ref(Material::new("back-glass", 0x2c3237).with_metalness(0.35, 0.52).with_clearcoat(0.4, 0.6));
    let island = material_ref(Material::new("island", 0x1a1e22).with_metalness(0.55, 0.3).with_clearcoat(1.0, 0.0));
    let lens_material = material_ref(Material::new("lens", 0x061022).with_metalness(0.6, 0.1).with_clearcoat(1.0, 0.0));
    let flash_material = material_ref(Material::new("flash", 0xf2ead6));
    let display_material =
        material_ref(Material::new("display", 0xffffff).with_map(texture.clone()).with_tone_mapped(false));
    let hit_material = material_ref(Material::new("hit", 0));
    let cover_material =
        material_ref(Material::new("cover", 0xffffff).with_map(texture.clone()).with_tone_mapped(false));
    let materials: Vec<MaterialRef> = vec![
        frame_metal.clone(),
        polished_metal.clone(),
        bezel.clone(),
        back_glass.clone(),
        island.clone(),
        lens_material.clone(),
        flash_material.clone(),
        display_material.clone(),
        hit_material.clone(),
        cover_material.clone(),
    ];

    // Each half's meshes live in body coordinates; `left` pivots them around the hinge axis.
    left.set_position(Vec3::new(0.0, 0.0, PIVOT_Z));
    let left_body = create_group("");
    left_body.set_position(Vec3::new(0.0, 0.0, -PIVOT_Z));
    left.add(&left_body);

    let build_half = |group: &NodeRef, side: PanelSide, back_material: &MaterialRef| -> NodeRef {
        let body = create_mesh(
            "",
            extrude_geometry(
                &panel_path(half_width, side, BEVEL, 0.1, BEVEL),
                DEPTH - BEVEL * 2.0,
                true,
                BEVEL,
                BEVEL,
                3,
            ),
            frame_metal.clone(),
        );
        body.set_position(Vec3::new(0.0, 0.0, -DEPTH / 2.0 + BEVEL));
        group.add(&body);
        let frame = create_mesh(
            "",
            shape_geometry(&panel_path(half_width, side, 0.01, 0.095, 0.002), 0.0, false),
            bezel.clone(),
        );
        frame.set_position(Vec3::new(0.0, 0.0, DEPTH / 2.0 + 0.001));
        group.add(&frame);
        // A back-facing shape mirrors X, so it is drawn from the opposite side's outline.
        let rear_side = if side == PanelSide::Left { PanelSide::Right } else { PanelSide::Left };
        let rear = create_mesh(
            &format!("{}-back", if side == PanelSide::Left { "left" } else { "right" }),
            shape_geometry(&panel_path(half_width, rear_side, 0.01, 0.095, 0.002), 0.0, false),
            back_material.clone(),
        );
        rear.set_rotation(0.0, PI, 0.0, EulerOrder::Xyz);
        rear.set_position(Vec3::new(0.0, 0.0, -DEPTH / 2.0 - 0.001));
        group.add(&rear);
        let display_geometry = shape_geometry(&panel_path(half_width, side, INSET, 0.076, 0.0), 0.0, false);
        let _ignored = display_geometry.compute_bounding_box();
        let display = create_mesh(
            &format!("{}-inner-screen", if side == PanelSide::Left { "left" } else { "right" }),
            display_geometry,
            hit_material.clone(),
        );
        display.set_position(Vec3::new(0.0, 0.0, DEPTH / 2.0 + 0.003));
        group.add(&display);
        display
    };

    let inner_left = build_half(&left_body, PanelSide::Left, &bezel);
    let inner_right = build_half(&right, PanelSide::Right, &back_glass);

    // One indexed surface keeps adjacent pixels joined at the crease. The physical halves move
    // separately underneath it.
    let screen_width = 2.0 * (half_width - INSET);
    let continuous_geometry = plane_geometry(screen_width, screen_height, 40, 48);
    let mut base_x = Vec::new();
    continuous_geometry.with_data_mut(|data| {
        let count = data.positions.len();
        base_x = vec![0.0; count];
        if data.uvs.as_ref().is_none_or(|uvs| uvs.len() != count) {
            data.uvs = Some(vec![[0.0, 0.0]; count]);
        }
        for (i, rest) in base_x.iter_mut().enumerate() {
            let y = data.positions[i][1];
            let x0 = data.positions[i][0];
            let outer_x = screen_width / 2.0;
            let outer_y = screen_height / 2.0;
            let radius = 0.076;
            let corner_y = ((y.abs() - (outer_y - radius)).max(0.0)).min(radius);
            let limit = outer_x - radius + (radius * radius - corner_y * corner_y).max(0.0).sqrt();
            let x = x0.clamp(-limit, limit);
            *rest = x;
            data.positions[i][0] = x;
            if let Some(uvs) = data.uvs.as_mut()
                && let Some(entry) = uvs.get_mut(i)
            {
                *entry = [x / screen_width + 0.5, y / screen_height + 0.5];
            }
        }
        data.bounding_box = None;
    });
    let inner_surface = create_mesh("continuous-inner-screen", continuous_geometry.clone(), display_material.clone());
    orientation.add(&inner_surface);

    // The outer half of the hinge housing. It tucks behind the back glass when open and becomes
    // the rounded spine when closed.
    let spine_slack = 0.15;
    let spine = create_mesh(
        "hinge-spine",
        cylinder_geometry(
            SPINE_RADIUS,
            SPINE_RADIUS,
            HEIGHT - 0.012,
            32,
            1,
            false,
            PI / 2.0 + spine_slack,
            PI - spine_slack * 2.0,
        ),
        polished_metal.clone(),
    );
    spine.set_position(Vec3::new(0.0, 0.0, PIVOT_Z));
    orientation.add(&spine);

    let cover_geometry = shape_geometry(&cover_path(half_width), 0.0, false);
    let cover = create_mesh("cover-screen", cover_geometry, cover_material.clone());
    cover.set_position(Vec3::new(-half_width / 2.0, 0.0, -DEPTH / 2.0 - 0.003));
    cover.set_rotation(0.0, PI, 0.0, EulerOrder::Xyz);
    left_body.add(&cover);

    // Rear components use back-surface coordinates, with outward positive Z.
    let rear_camera = create_group("rear-camera");
    let island_width = 0.46;
    let island_height = 0.2;
    rear_camera.set_position(Vec3::new(
        half_width - 0.07 - island_width / 2.0,
        HEIGHT / 2.0 - 0.08 - island_height / 2.0,
        -DEPTH / 2.0 - 0.002,
    ));
    rear_camera.set_rotation(0.0, PI, 0.0, EulerOrder::Xyz);
    right.add(&rear_camera);
    let plate_depth = 0.02;
    let plate_geometry =
        extrude_geometry(&rounded_path(island_width, island_height, 0.07), plate_depth, true, 0.008, 0.006, 3);
    let plate = create_mesh("camera-plate", plate_geometry, island.clone());
    rear_camera.add(&plate);
    let plate_front = plate_depth + 0.006;
    for (x, radius) in [(-0.14, 0.05), (-0.01, 0.05), (0.105, 0.036)] {
        let ring = create_mesh(
            "",
            cylinder_geometry(radius + 0.012, radius + 0.012, 0.012, 32, 1, false, 0.0, PI * 2.0),
            frame_metal.clone(),
        );
        ring.set_rotation(PI / 2.0, 0.0, 0.0, EulerOrder::Xyz);
        ring.set_position(Vec3::new(x, 0.0, plate_front + 0.004));
        rear_camera.add(&ring);
        let lens = create_mesh("camera-lens", circle_geometry(radius, 32), lens_material.clone());
        lens.set_position(Vec3::new(x, 0.0, plate_front + 0.0105));
        rear_camera.add(&lens);
    }
    let flash = create_mesh("", circle_geometry(0.018, 20), flash_material.clone());
    flash.set_position(Vec3::new(0.185, 0.045, plate_front + 0.0005));
    rear_camera.add(&flash);

    // Power and volume keys sit on the fixed half's outer edge.
    for (y, length) in [(0.52, 0.16), (0.2, 0.3)] {
        let key = create_mesh("", box_geometry(0.02, length, DEPTH * 0.45), frame_metal.clone());
        key.set_position(Vec3::new(half_width + 0.008, y, 0.0));
        right.add(&key);
    }

    let scene = FoldScene {
        root,
        orientation,
        width: half_width * 2.0,
        height: HEIGHT,
        inner_aspect,
        left,
        spine,
        cover,
        inner_left,
        inner_right,
        inner_surface,
        continuous_geometry,
        base_x,
        display_material,
        cover_material,
        materials,
        layout: Cell::new(layout),
        angle: Cell::new(initial_angle),
        captured_display: RefCell::new(None),
    };
    scene.set_angle(initial_angle);
    scene.set_display(texture, layout);
    scene
}
