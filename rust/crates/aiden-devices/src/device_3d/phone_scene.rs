//! Procedural family phone scene and display projection. Port of
//! `renderer/lib/device-3d/phone-scene.ts`.

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use crate::client::DeviceScreen;
use crate::shared::DeviceOrientationValue;

use super::geometry::{
    Geometry, box_geometry, circle_geometry, cylinder_geometry, extrude_geometry, plane_geometry, rounded_path,
    shape_geometry,
};
use super::interaction::Point;
use super::math::{PerspectiveCamera, Plane, Vec3};
use super::scene::{
    Material, MaterialRef, NodeExt, NodeRef, Texture, create_group, create_mesh, material_ref, raycast_object,
};
use super::shape_profile::DeviceShapeProfile;

pub const SCREEN_HEIGHT: f64 = 2.2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneDisplayLayout {
    pub aspect: f64,
    pub rotation: f64,
    pub landscape: bool,
    pub raw_landscape: bool,
}

/// Display orientation is independent of orbit. Texture coordinates stay in raw framebuffer space.
pub fn phone_display_layout(screen: Option<&DeviceScreen>, raw_width: f64, raw_height: f64) -> PhoneDisplayLayout {
    let width = if raw_width != 0.0 {
        raw_width
    } else if let Some(screen) = screen {
        screen.width
    } else {
        900.0
    };
    let height = if raw_height != 0.0 {
        raw_height
    } else if let Some(screen) = screen {
        screen.height
    } else {
        1950.0
    };
    let orientation = screen.map(|screen| screen.orientation);
    let landscape =
        matches!(orientation, Some(DeviceOrientationValue::LandscapeLeft | DeviceOrientationValue::LandscapeRight));
    let rotation = match orientation {
        Some(DeviceOrientationValue::LandscapeLeft) => -PI / 2.0,
        Some(DeviceOrientationValue::LandscapeRight) => PI / 2.0,
        Some(DeviceOrientationValue::PortraitUpsideDown) => PI,
        _ => 0.0,
    };
    PhoneDisplayLayout {
        aspect: width.min(height) / width.max(height),
        rotation,
        landscape,
        raw_landscape: width > height,
    }
}

/// Canonical portrait geometry maps to raw framebuffer coordinates in every OS orientation.
pub fn update_display_uv(geometry: &Geometry, width: f64, height: f64, layout: &PhoneDisplayLayout) {
    let count = geometry.position_count();
    geometry.with_data_mut(|data| {
        if data.uvs.as_ref().is_none_or(|uvs| uvs.len() != count) {
            data.uvs = Some(vec![[0.0, 0.0]; count]);
        }
        let mut uvs = data.uvs.take().unwrap_or_else(|| vec![[0.0, 0.0]; count]);
        for (i, position) in data.positions.iter().enumerate() {
            let u = (position[0] + width / 2.0) / width;
            let v = (position[1] + height / 2.0) / height;
            let (out_u, out_v) = if layout.raw_landscape {
                if layout.rotation > 0.0 { (1.0 - v, u) } else { (v, 1.0 - u) }
            } else {
                (u, v)
            };
            if let Some(entry) = uvs.get_mut(i) {
                *entry = [out_u, out_v];
            }
        }
        data.uvs = Some(uvs);
    });
}

pub struct DisplayProjection {
    display: NodeRef,
    orientation: NodeRef,
    width: f64,
    height: f64,
    layout: Rc<Cell<PhoneDisplayLayout>>,
    plane: Plane,
}

/// New touches hit only the front display; captured drags project onto its plane and clamp.
pub fn create_display_projection(
    display: NodeRef,
    orientation: NodeRef,
    width: f64,
    height: f64,
    layout: Rc<Cell<PhoneDisplayLayout>>,
) -> DisplayProjection {
    let z = display.position().z + display.geometry().map(|geometry| geometry.bounding_box().max.z).unwrap_or(0.0);
    let plane = Plane::new(Vec3::new(0.0, 0.0, 1.0), -z);
    DisplayProjection { display, orientation, width, height, layout, plane }
}

impl DisplayProjection {
    pub fn screen_point(&self, x: f64, y: f64, camera: &PerspectiveCamera, captured: bool) -> Option<Point> {
        self.orientation.update_world();
        let ray = camera.ray_from_ndc(x * 2.0 - 1.0, 1.0 - y * 2.0);
        let local = if !captured {
            let hits = raycast_object(&self.display, &ray, false);
            let hit = hits.first()?;
            self.orientation.world_to_local(hit.point)
        } else {
            let inverse = self.orientation.borrow().matrix_world.inverted();
            let mut local_ray = ray;
            local_ray.apply_matrix4(&inverse);
            local_ray.intersect_plane(&self.plane)?
        };
        let u = ((local.x + self.width / 2.0) / self.width).clamp(0.0, 1.0);
        let v = ((local.y + self.height / 2.0) / self.height).clamp(0.0, 1.0);
        let rotation = self.layout.get().rotation;
        if (rotation + PI / 2.0).abs() < 1e-9 {
            Some(Point::new(v, u))
        } else if (rotation - PI / 2.0).abs() < 1e-9 {
            Some(Point::new(1.0 - v, 1.0 - u))
        } else if (rotation - PI).abs() < 1e-9 {
            Some(Point::new(1.0 - u, v))
        } else {
            Some(Point::new(u, 1.0 - v))
        }
    }
}

pub struct PhoneScene {
    pub root: NodeRef,
    pub orientation: NodeRef,
    pub width: f64,
    pub height: f64,
    screen_geometry: Geometry,
    screen_material: MaterialRef,
    materials: Vec<MaterialRef>,
    layout: Rc<Cell<PhoneDisplayLayout>>,
    screen_width: f64,
    screen_height: f64,
    projection: DisplayProjection,
}

impl PhoneScene {
    pub fn has_set_angle(&self) -> bool {
        false
    }

    pub fn screen_point(&self, x: f64, y: f64, camera: &PerspectiveCamera, captured: bool) -> Option<Point> {
        self.projection.screen_point(x, y, camera, captured)
    }

    pub fn set_display(&self, texture: Texture, next_layout: PhoneDisplayLayout) {
        self.layout.set(next_layout);
        self.screen_material.borrow_mut().map = Some(texture);
        update_display_uv(&self.screen_geometry, self.screen_width, self.screen_height, &next_layout);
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
        self.screen_material.borrow_mut().dispose();
    }
}

pub fn create_phone_scene(
    texture: Texture,
    layout: PhoneDisplayLayout,
    profile: &'static DeviceShapeProfile,
) -> PhoneScene {
    let aspect = layout.aspect;
    let root = create_group("");
    let orientation = create_group("");
    root.add(&orientation);
    let screen_width = SCREEN_HEIGHT * aspect;
    let width = screen_width + profile.bezel * 2.0;
    let height = SCREEN_HEIGHT + profile.bezel * 2.0;
    let back_z = 0.01 - profile.depth;
    let metal = material_ref(Material::new("", 0xb5bcc7).with_metalness(0.88, 0.27));
    let glass = material_ref(Material::new("", 0x141820).with_metalness(0.15, 0.2).with_clearcoat(1.0, 0.0));
    let back_material = material_ref(Material::new("", profile.back_color).with_metalness(0.45, 0.32));
    let lens_material = material_ref(Material::new("", 0x071326).with_metalness(0.6, 0.12).with_clearcoat(1.0, 0.0));
    let flash_material = material_ref(Material::new("", 0xf2ead6));
    let materials =
        vec![metal.clone(), glass.clone(), back_material.clone(), lens_material.clone(), flash_material.clone()];

    let body_geometry =
        extrude_geometry(&rounded_path(width, height, profile.body_radius), profile.depth, true, 0.012, 0.012, 3);
    let body = create_mesh("", body_geometry, metal.clone());
    body.set_position(Vec3::new(0.0, 0.0, 0.025 - profile.depth));
    orientation.add(&body);
    let face_geometry =
        shape_geometry(&rounded_path(width - 0.014, height - 0.014, profile.body_radius - 0.01), 0.0, false);
    let face = create_mesh("", face_geometry, glass.clone());
    face.set_position(Vec3::new(0.0, 0.0, 0.04));
    orientation.add(&face);
    let back_geometry =
        shape_geometry(&rounded_path(width - 0.012, height - 0.012, profile.body_radius - 0.01), 0.0, false);
    let back = create_mesh("device-back", back_geometry, back_material.clone());
    back.set_rotation(0.0, PI, 0.0, super::math::EulerOrder::Xyz);
    back.set_position(Vec3::new(0.0, 0.0, back_z));
    orientation.add(&back);

    let screen_geometry = shape_geometry(&rounded_path(screen_width, SCREEN_HEIGHT, profile.screen_radius), 0.0, false);
    update_display_uv(&screen_geometry, screen_width, SCREEN_HEIGHT, &layout);
    let screen_material = material_ref(Material::new("", 0xffffff).with_map(texture).with_tone_mapped(false));
    let display = create_mesh("device-display", screen_geometry.clone(), screen_material.clone());
    display.set_position(Vec3::new(0.0, 0.0, 0.043));
    orientation.add(&display);

    for button in profile.buttons {
        let geometry = box_geometry(
            if button.edge == super::shape_profile::ButtonEdge::Top { button.length } else { 0.026 },
            if button.edge == super::shape_profile::ButtonEdge::Top { 0.026 } else { button.length },
            profile.depth * 0.65,
        );
        let mesh = create_mesh("", geometry, metal.clone());
        let x = match button.edge {
            super::shape_profile::ButtonEdge::Top => button.offset,
            super::shape_profile::ButtonEdge::Left => -(width / 2.0 + 0.015),
            super::shape_profile::ButtonEdge::Right => width / 2.0 + 0.015,
        };
        let y = match button.edge {
            super::shape_profile::ButtonEdge::Top => height / 2.0 + 0.015,
            _ => button.offset,
        };
        mesh.set_position(Vec3::new(x, y, (0.025 + back_z) / 2.0));
        orientation.add(&mesh);
    }

    // Rear components share a surface-relative coordinate system, with outward positive Z.
    let rear_camera = create_group("rear-camera");
    rear_camera.set_position(Vec3::new(
        width / 2.0 - profile.camera.inset_x,
        height / 2.0 - profile.camera.inset_y,
        back_z + 0.001,
    ));
    rear_camera.set_rotation(0.0, PI, 0.0, super::math::EulerOrder::Xyz);
    orientation.add(&rear_camera);
    let plate_front = 0.025 + 0.007;
    let ring_depth = 0.025;
    let camera_plate_geometry = extrude_geometry(
        &rounded_path(
            profile.camera.width,
            profile.camera.height,
            profile.camera.width.min(profile.camera.height) / 4.0,
        ),
        0.025,
        true,
        0.009,
        0.007,
        2,
    );
    let camera_plate = create_mesh("camera-plate", camera_plate_geometry, back_material.clone());
    rear_camera.add(&camera_plate);
    for &(x, y) in profile.camera.lenses {
        let radius = profile.camera.lens_radius;
        let ring_geometry = cylinder_geometry(radius + 0.014, radius + 0.014, 0.025, 32, 1, false, 0.0, PI * 2.0);
        let ring = create_mesh("", ring_geometry, metal.clone());
        ring.set_rotation(PI / 2.0, 0.0, 0.0, super::math::EulerOrder::Xyz);
        ring.set_position(Vec3::new(x, y, plate_front + ring_depth / 2.0 - 0.003));
        rear_camera.add(&ring);
        let lens_geometry = circle_geometry(radius, 32);
        let lens = create_mesh("", lens_geometry, lens_material.clone());
        lens.set_position(Vec3::new(x, y, plate_front + ring_depth / 2.0 - 0.003 + ring_depth / 2.0 + 0.0005));
        rear_camera.add(&lens);
    }
    if let Some((fx, fy)) = profile.camera.flash {
        let flash = create_mesh("", circle_geometry(0.022, 20), flash_material.clone());
        flash.set_position(Vec3::new(fx, fy, plate_front + 0.0005));
        rear_camera.add(&flash);
    }

    let layout_handle = Rc::new(Cell::new(layout));
    let projection = create_display_projection(
        display.clone(),
        orientation.clone(),
        screen_width,
        SCREEN_HEIGHT,
        layout_handle.clone(),
    );
    PhoneScene {
        root,
        orientation,
        width,
        height,
        screen_geometry,
        screen_material,
        materials,
        layout: layout_handle,
        screen_width,
        screen_height: SCREEN_HEIGHT,
        projection,
    }
}

pub fn plane_part(width: f64, height: f64, segments_x: usize, segments_y: usize) -> Geometry {
    plane_geometry(width, height, segments_x, segments_y)
}
