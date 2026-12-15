//! Hinged iPhone Duo scene. Port of `renderer/lib/device-3d/duo-scene.ts`.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use crate::client::DeviceScreen;

use super::duo_snap::{DuoRestFace, DuoRestFrame};
use super::interaction::Point;
use super::math::{Box3, Matrix4, PerspectiveCamera, Plane, Quaternion, Triangle, Vec2, Vec3};
use super::scene::{Material, MaterialRef, NodeExt, NodeRef, Texture, create_group, material_ref, raycast_object};

pub const DUO_PANEL_COVER: u32 = 1;
pub const DUO_PANEL_INNER: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoHingeLeaf {
    Left,
    Right,
}

impl DuoHingeLeaf {
    pub fn of_face(face: DuoRestFace) -> Self {
        if face == DuoRestFace::Left { Self::Left } else { Self::Right }
    }
}

/// Hardware mounting is independent of app orientation and the model's orbit. The inverse is
/// shared by taps and drags.
pub fn duo_raw_point(panel: u32, x: f64, y: f64) -> Point {
    if panel == DUO_PANEL_COVER { Point::new(x, y) } else { Point::new(y, 1.0 - x) }
}

pub fn duo_frame_matches(frame_width: f64, frame_height: f64, screen: &DeviceScreen) -> bool {
    frame_width > 0.0
        && frame_height > 0.0
        && screen.width > 0.0
        && screen.height > 0.0
        && ((frame_width / frame_height) - (screen.width / screen.height)).abs()
            <= 1.0 / frame_height + 1.0 / screen.height
}

pub fn duo_display_key(screen: Option<&DeviceScreen>) -> String {
    let Some(screen) = screen else { return String::new() };
    let screen_id = match screen.screen_id {
        Some(value) if value.fract() == 0.0 => format!("{}", value as i64),
        Some(value) => format!("{value}"),
        None => "undefined".to_string(),
    };
    let orientation = match screen.orientation {
        crate::shared::DeviceOrientationValue::Portrait => "portrait",
        crate::shared::DeviceOrientationValue::LandscapeLeft => "landscape_left",
        crate::shared::DeviceOrientationValue::PortraitUpsideDown => "portrait_upside_down",
        crate::shared::DeviceOrientationValue::LandscapeRight => "landscape_right",
    };
    format!("{}:{}:{}:{}", screen_id, screen.width, screen.height, orientation)
}

#[derive(Debug, Clone)]
struct Captured {
    panel: u32,
    plane: Plane,
    triangle: Triangle,
    uv: [Vec2; 3],
    key: String,
}

pub struct DuoScene {
    pub root: NodeRef,
    left: NodeRef,
    right: NodeRef,
    content: NodeRef,
    asset: NodeRef,
    cover: NodeRef,
    inner_left: NodeRef,
    inner_right: NodeRef,
    originals: RefCell<Vec<(NodeRef, MaterialRef)>>,
    materials: Vec<MaterialRef>,
    current_angle: Cell<f64>,
    captured: RefCell<Option<Captured>>,
}

impl DuoScene {
    /// Asset resources belong to its model slot; this scene owns only live-screen replacement materials.
    pub fn set_angle(&self, angle: f64) {
        if angle == self.current_angle.get() {
            return;
        }
        self.current_angle.set(angle);
        let radians = ((180.0 - angle.clamp(0.0, 180.0)) * PI) / 360.0;
        self.left.set_rotation_y(radians);
        self.right.set_rotation_y(-radians);
        // Orbit the folded body's center, while retaining the authored hinge pivots.
        self.content.set_position(Vec3::ZERO);
        self.root.update_world();
        let inverse = self.root.borrow().matrix_world.inverted();
        let mut local_bounds = Box3::make_empty();
        self.asset.traverse(&mut |object| {
            let Some(geometry) = object.geometry() else { return };
            let bounds = geometry.compute_bounding_box();
            if bounds.is_empty() {
                return;
            }
            let relative = Matrix4::multiply_matrices(&inverse, &object.borrow().matrix_world);
            local_bounds.union(&bounds.transformed(&relative));
        });
        self.content.set_position(-local_bounds.get_center());
    }

    pub fn rest_frames(&self, panel: u32) -> Vec<DuoRestFrame> {
        self.root.update_world();
        let inverse = self.root.borrow().matrix_world.inverted();
        let frame = |meshes: &[NodeRef], face: DuoRestFace| -> DuoRestFrame {
            let mut bounds = Box3::make_empty();
            let mut normal = Vec3::ZERO;
            let mut up = Vec3::ZERO;
            for mesh in meshes {
                let Some(geometry) = mesh.geometry() else { continue };
                let local = geometry.compute_bounding_box();
                let relative = Matrix4::multiply_matrices(&inverse, &mesh.borrow().matrix_world);
                bounds.union(&local.transformed(&relative));
                if let Some(first_normal) = geometry.get_normal(0) {
                    let mut direction = Vec3::new(first_normal[0], first_normal[1], first_normal[2]);
                    relative.transform_direction(&mut direction);
                    normal += direction;
                }
                let mut up_direction = Vec3::new(0.0, 1.0, 0.0);
                relative.transform_direction(&mut up_direction);
                up += up_direction;
            }
            normal.normalize();
            up.normalize();
            DuoRestFrame { face, normal, up, center: bounds.get_center() }
        };
        if panel == DUO_PANEL_COVER {
            return vec![frame(std::slice::from_ref(&self.cover), DuoRestFace::Cover)];
        }
        let inside = frame(&[self.inner_left.clone(), self.inner_right.clone()], DuoRestFace::Inside);
        let angle = self.current_angle.get();
        if angle > 20.0 && angle < 165.0 {
            vec![
                inside,
                frame(std::slice::from_ref(&self.inner_left), DuoRestFace::Left),
                frame(std::slice::from_ref(&self.inner_right), DuoRestFace::Right),
            ]
        } else {
            vec![inside]
        }
    }

    pub fn leaf_rotation(&self, leaf: DuoHingeLeaf) -> Quaternion {
        self.root.update_world();
        let root_inverse = self.root.borrow().matrix_world.inverted();
        let leaf_node = match leaf {
            DuoHingeLeaf::Left => &self.left,
            DuoHingeLeaf::Right => &self.right,
        };
        let mut relative = Matrix4::multiply_matrices(&root_inverse, &leaf_node.borrow().matrix_world);
        let _ignored = relative.extract_rotation();
        Quaternion::from_rotation_matrix(&relative)
    }

    pub fn hinge_leaf_at(&self, x: f64, y: f64, camera: &PerspectiveCamera) -> Option<DuoHingeLeaf> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        self.root.update_world();
        let ray = camera.ray_from_ndc(x * 2.0 - 1.0, 1.0 - y * 2.0);
        let hits = raycast_object(&self.root, &ray, true);
        let mut object = hits.first().map(|hit| hit.object.clone());
        while let Some(node) = object {
            if Rc::ptr_eq(&node, &self.left) {
                return Some(DuoHingeLeaf::Left);
            }
            if Rc::ptr_eq(&node, &self.right) {
                return Some(DuoHingeLeaf::Right);
            }
            object = node.parent_node();
        }
        None
    }

    pub fn cancel_input(&self) {
        *self.captured.borrow_mut() = None;
    }

    pub fn screen_point(
        &self,
        x: f64,
        y: f64,
        camera: &PerspectiveCamera,
        screen: Option<&DeviceScreen>,
        ready_key: &str,
        extend: bool,
    ) -> Option<Point> {
        let key = duo_display_key(screen);
        let screen = screen?;
        if ready_key.is_empty() || key != ready_key {
            *self.captured.borrow_mut() = None;
            return None;
        }
        self.root.update_world();
        let ray = camera.ray_from_ndc(x * 2.0 - 1.0, 1.0 - y * 2.0);
        if extend
            && let Some(captured) = self.captured.borrow().as_ref()
            && captured.key == key
        {
            let point = ray.intersect_plane(&captured.plane)?;
            let bary = captured.triangle.get_barycoord(point)?;
            let uv_x = captured.uv[0].x * bary.x + captured.uv[1].x * bary.y + captured.uv[2].x * bary.z;
            let uv_y = captured.uv[0].y * bary.x + captured.uv[1].y * bary.y + captured.uv[2].y * bary.z;
            return Some(duo_raw_point(captured.panel, uv_x, 1.0 - uv_y));
        }
        // The chassis occludes rear displays. Only the first visible hit can own a contact.
        let hits = raycast_object(&self.root, &ray, true);
        let hit = hits.first()?;
        let hit_uv = hit.uv?;
        let face = hit.face?;
        if !hit.object.is_mesh() {
            return None;
        }
        let panel = if Rc::ptr_eq(&hit.object, &self.cover) {
            Some(DUO_PANEL_COVER)
        } else if Rc::ptr_eq(&hit.object, &self.inner_left) || Rc::ptr_eq(&hit.object, &self.inner_right) {
            Some(DUO_PANEL_INNER)
        } else {
            None
        };
        let panel = panel?;
        if screen.screen_id != Some(f64::from(panel)) {
            return None;
        }
        let geometry = hit.object.geometry()?;
        let world = hit.object.borrow().matrix_world;
        let vertices: Vec<Vec3> = face
            .iter()
            .map(|&index| {
                let position = geometry.get_position(index as usize).unwrap_or([0.0; 3]);
                world.applied_to_vec3(Vec3::new(position[0], position[1], position[2]))
            })
            .collect();
        let (Some(&a), Some(&b), Some(&c)) = (vertices.first(), vertices.get(1), vertices.get(2)) else {
            return None;
        };
        let triangle = Triangle::new(a, b, c);
        let uv_for = |index: u32| -> Vec2 {
            let uv = geometry.get_uv(index as usize).unwrap_or([0.0, 0.0]);
            Vec2::new(uv[0], uv[1])
        };
        let uv = [uv_for(face[0]), uv_for(face[1]), uv_for(face[2])];
        let plane = triangle.get_plane();
        *self.captured.borrow_mut() = Some(Captured { panel, plane, triangle, uv, key });
        Some(duo_raw_point(panel, hit_uv.x, 1.0 - hit_uv.y))
    }

    pub fn dispose(&self) {
        for (mesh, material) in self.originals.borrow().iter() {
            mesh.set_material(material.clone());
        }
        for material in &self.materials {
            material.borrow_mut().map = None;
            material.borrow_mut().dispose();
        }
        self.content.remove(&self.asset);
        *self.captured.borrow_mut() = None;
    }
}

/// Asset resources belong to its model slot; this scene owns only live-screen replacement materials.
pub fn create_duo_scene(asset: NodeRef, textures: (Texture, Texture)) -> Result<DuoScene, String> {
    let left = asset.get_object_by_name("left-half");
    let right = asset.get_object_by_name("right-half");
    let cover = asset.get_object_by_name("cover-display");
    let inner_left = asset.get_object_by_name("inner-display-left");
    let inner_right = asset.get_object_by_name("inner-display-right");
    let missing_model = || "Duo model must have two hinge groups and all three display meshes".to_string();
    let (Some(left), Some(right), Some(cover), Some(inner_left), Some(inner_right)) =
        (left, right, cover, inner_left, inner_right)
    else {
        return Err(missing_model());
    };
    if !cover.is_mesh() || !inner_left.is_mesh() || !inner_right.is_mesh() {
        return Err(missing_model());
    }
    let surfaces_cover = vec![cover.clone()];
    let surfaces_inner = vec![inner_left.clone(), inner_right.clone()];
    let mut bounds_by_panel = Vec::new();
    for surfaces in [&surfaces_cover, &surfaces_inner] {
        let mut bounds = Box3::make_empty();
        for mesh in surfaces {
            let Some(geometry) = mesh.geometry() else { return Err(missing_model()) };
            bounds.union(&geometry.compute_bounding_box());
        }
        let size = bounds.get_size();
        if !(size.x.is_finite() && size.x > 0.0 && size.y.is_finite() && size.y > 0.0) {
            return Err("Invalid Duo display bounds".to_string());
        }
        bounds_by_panel.push((bounds, size));
    }
    let root = create_group("");
    let content = create_group("");
    content.add(&asset);
    root.add(&content);
    let materials = (
        material_ref(Material::new("duo-panel-1", 0xffffff).with_map(textures.0).with_tone_mapped(false)),
        material_ref(Material::new("duo-panel-3", 0xffffff).with_map(textures.1).with_tone_mapped(false)),
    );
    let mut originals = Vec::new();
    // The two inner meshes sample halves of one framebuffer. Cover UVs face outward on the rear leaf.
    for (panel, surfaces) in [(DUO_PANEL_COVER, &surfaces_cover), (DUO_PANEL_INNER, &surfaces_inner)] {
        let (bounds, size) = &bounds_by_panel[if panel == DUO_PANEL_COVER { 0 } else { 1 }];
        let material = if panel == DUO_PANEL_COVER { materials.0.clone() } else { materials.1.clone() };
        for mesh in surfaces {
            let Some(geometry) = mesh.geometry() else { return Err(missing_model()) };
            geometry.with_data_mut(|data| {
                let mut uvs = Vec::with_capacity(data.positions.len());
                for position in &data.positions {
                    let x = (position[0] - bounds.min.x) / size.x;
                    let u = if panel == DUO_PANEL_COVER { 1.0 - x } else { x };
                    let v = (position[1] - bounds.min.y) / size.y;
                    uvs.push([u, v]);
                }
                data.uvs = Some(uvs);
            });
            if let Some(original) = mesh.material() {
                originals.push((mesh.clone(), original));
            }
            mesh.set_material(material.clone());
        }
    }
    let materials_vec = vec![materials.0.clone(), materials.1.clone()];
    Ok(DuoScene {
        root,
        left,
        right,
        content,
        asset,
        cover,
        inner_left,
        inner_right,
        originals: RefCell::new(originals),
        materials: materials_vec,
        current_angle: Cell::new(f64::NAN),
        captured: RefCell::new(None),
    })
}
