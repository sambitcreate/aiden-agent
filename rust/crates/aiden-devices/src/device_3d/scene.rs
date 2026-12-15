//! Scene graph, materials, textures and raycasting for the device 3D scenes.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use super::geometry::Geometry;
use super::math::{Box3, Euler, EulerOrder, Matrix4, Quaternion, Ray, Triangle, Vec2, Vec3};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// A borrowed frame or bitmap the viewer can draw or paint. Cloning shares its identity and
/// closed state.
#[derive(Debug, Clone)]
pub struct CanvasImage {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    closed: Rc<Cell<bool>>,
}

impl CanvasImage {
    pub fn new(width: u32, height: u32) -> Self {
        Self { id: next_id(), width, height, closed: Rc::new(Cell::new(false)) }
    }
    pub fn close(&self) {
        self.closed.set(true);
    }
    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl PartialEq for CanvasImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for CanvasImage {}

/// A mip-mapped texture handle owned by a model or a live stream surface.
#[derive(Debug, Clone)]
pub struct Texture {
    pub id: u64,
    pub image: Option<CanvasImage>,
    disposed: Rc<Cell<bool>>,
    needs_update: Rc<Cell<bool>>,
}

impl Texture {
    pub fn new() -> Self {
        Self {
            id: next_id(),
            image: None,
            disposed: Rc::new(Cell::new(false)),
            needs_update: Rc::new(Cell::new(false)),
        }
    }
    pub fn from_image(image: CanvasImage) -> Self {
        Self {
            id: next_id(),
            image: Some(image),
            disposed: Rc::new(Cell::new(false)),
            needs_update: Rc::new(Cell::new(false)),
        }
    }
    pub fn dispose(&self) {
        self.disposed.set(true);
    }
    pub fn is_disposed(&self) -> bool {
        self.disposed.get()
    }
    pub fn mark_needs_update(&self) {
        self.needs_update.set(true);
    }
    pub fn needs_update(&self) -> bool {
        self.needs_update.get()
    }
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Default for Texture {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub color: u32,
    pub map: Option<Texture>,
    pub metalness: f64,
    pub roughness: f64,
    pub clearcoat: f64,
    pub clearcoat_roughness: f64,
    pub emissive: u32,
    pub tone_mapped: bool,
    pub disposed: bool,
}

impl Material {
    pub fn new(name: &str, color: u32) -> Self {
        Self {
            name: name.to_string(),
            color,
            map: None,
            metalness: 0.0,
            roughness: 1.0,
            clearcoat: 0.0,
            clearcoat_roughness: 0.0,
            emissive: 0,
            tone_mapped: true,
            disposed: false,
        }
    }
    pub fn with_metalness(mut self, metalness: f64, roughness: f64) -> Self {
        self.metalness = metalness;
        self.roughness = roughness;
        self
    }
    pub fn with_clearcoat(mut self, clearcoat: f64, clearcoat_roughness: f64) -> Self {
        self.clearcoat = clearcoat;
        self.clearcoat_roughness = clearcoat_roughness;
        self
    }
    pub fn with_map(mut self, map: Texture) -> Self {
        self.map = Some(map);
        self
    }
    pub fn with_tone_mapped(mut self, tone_mapped: bool) -> Self {
        self.tone_mapped = tone_mapped;
        self
    }
    pub fn dispose(&mut self) {
        self.disposed = true;
    }
    pub fn is_disposed(&self) -> bool {
        self.disposed
    }
}

pub type MaterialRef = Rc<RefCell<Material>>;

pub fn material_ref(material: Material) -> MaterialRef {
    Rc::new(RefCell::new(material))
}

#[derive(Debug, Clone)]
pub enum NodeKind {
    Group,
    Mesh { geometry: Geometry, material: MaterialRef },
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub kind: NodeKind,
    pub children: Vec<NodeRef>,
    pub parent: Option<Weak<RefCell<Node>>>,
    pub position: Vec3,
    pub euler: Euler,
    pub quaternion: Quaternion,
    pub scale: Vec3,
    pub visible: bool,
    pub matrix_world: Matrix4,
}

pub type NodeRef = Rc<RefCell<Node>>;

pub fn create_group(name: &str) -> NodeRef {
    Rc::new(RefCell::new(Node {
        name: name.to_string(),
        kind: NodeKind::Group,
        children: Vec::new(),
        parent: None,
        position: Vec3::ZERO,
        euler: Euler::default(),
        quaternion: Quaternion::IDENTITY,
        scale: Vec3::ONE,
        visible: true,
        matrix_world: Matrix4::IDENTITY,
    }))
}

pub fn create_mesh(name: &str, geometry: Geometry, material: MaterialRef) -> NodeRef {
    Rc::new(RefCell::new(Node {
        name: name.to_string(),
        kind: NodeKind::Mesh { geometry, material },
        children: Vec::new(),
        parent: None,
        position: Vec3::ZERO,
        euler: Euler::default(),
        quaternion: Quaternion::IDENTITY,
        scale: Vec3::ONE,
        visible: true,
        matrix_world: Matrix4::IDENTITY,
    }))
}

pub trait NodeExt {
    fn add(&self, child: &NodeRef);
    fn remove(&self, child: &NodeRef);
    fn remove_from_parent(&self);
    fn name(&self) -> String;
    fn set_name(&self, name: &str);
    fn visible(&self) -> bool;
    fn set_visible(&self, visible: bool);
    fn position(&self) -> Vec3;
    fn set_position(&self, position: Vec3);
    fn rotation(&self) -> Euler;
    fn set_rotation(&self, x: f64, y: f64, z: f64, order: EulerOrder);
    fn set_euler(&self, euler: Euler);
    fn set_rotation_x(&self, x: f64);
    fn set_rotation_y(&self, y: f64);
    fn set_rotation_z(&self, z: f64);
    fn rotation_y(&self) -> f64;
    fn rotation_z(&self) -> f64;
    fn quaternion(&self) -> Quaternion;
    fn set_quaternion(&self, q: Quaternion);
    fn world_quaternion(&self) -> Quaternion;
    fn update_world(&self);
    fn local_to_world(&self, point: Vec3) -> Vec3;
    fn world_to_local(&self, point: Vec3) -> Vec3;
    fn get_object_by_name(&self, name: &str) -> Option<NodeRef>;
    fn traverse(&self, f: &mut dyn FnMut(&NodeRef));
    fn is_mesh(&self) -> bool;
    fn geometry(&self) -> Option<Geometry>;
    fn material(&self) -> Option<MaterialRef>;
    fn set_material(&self, material: MaterialRef);
    fn material_name(&self) -> Option<String>;
    fn sibling_index(&self) -> Option<usize>;
    fn children(&self) -> Vec<NodeRef>;
    fn bounding_box(&self) -> Box3;
    fn parent_node(&self) -> Option<NodeRef>;
}

fn local_matrix(node: &Node) -> Matrix4 {
    Matrix4::compose(node.position, &node.quaternion, node.scale)
}

fn update_node_tree(node: &NodeRef, parent_world: Option<&Matrix4>) -> Matrix4 {
    let (world, children) = {
        let mut node = node.borrow_mut();
        let local = local_matrix(&node);
        let world = if let Some(parent) = parent_world { Matrix4::multiply_matrices(parent, &local) } else { local };
        node.matrix_world = world;
        (world, node.children.clone())
    };
    for child in children {
        update_node_tree(&child, Some(&world));
    }
    world
}

impl NodeExt for NodeRef {
    fn add(&self, child: &NodeRef) {
        if Rc::ptr_eq(self, child) {
            return;
        }
        child.remove_from_parent();
        {
            let mut child_node = child.borrow_mut();
            child_node.parent = Some(Rc::downgrade(self));
        }
        self.borrow_mut().children.push(child.clone());
    }

    fn remove(&self, child: &NodeRef) {
        let mut node = self.borrow_mut();
        let before = node.children.len();
        node.children.retain(|entry| !Rc::ptr_eq(entry, child));
        if node.children.len() != before
            && let Ok(mut child_node) = child.try_borrow_mut()
        {
            child_node.parent = None;
        }
    }

    fn remove_from_parent(&self) {
        let parent = self.parent_node();
        if let Some(parent) = parent {
            parent.remove(self);
        }
    }

    fn name(&self) -> String {
        self.borrow().name.clone()
    }

    fn set_name(&self, name: &str) {
        self.borrow_mut().name = name.to_string();
    }

    fn visible(&self) -> bool {
        self.borrow().visible
    }

    fn set_visible(&self, visible: bool) {
        self.borrow_mut().visible = visible;
    }

    fn position(&self) -> Vec3 {
        self.borrow().position
    }

    fn set_position(&self, position: Vec3) {
        self.borrow_mut().position = position;
    }

    fn rotation(&self) -> Euler {
        self.borrow().euler
    }

    fn set_rotation(&self, x: f64, y: f64, z: f64, order: EulerOrder) {
        let mut node = self.borrow_mut();
        let euler = Euler::with_order(x, y, z, order);
        node.euler = euler;
        node.quaternion = Quaternion::from_euler(&euler);
    }

    fn set_euler(&self, euler: Euler) {
        let mut node = self.borrow_mut();
        node.euler = euler;
        node.quaternion = Quaternion::from_euler(&euler);
    }

    fn set_rotation_x(&self, x: f64) {
        let mut node = self.borrow_mut();
        node.euler.x = x;
        node.quaternion = Quaternion::from_euler(&node.euler);
    }

    fn set_rotation_y(&self, y: f64) {
        let mut node = self.borrow_mut();
        node.euler.y = y;
        node.quaternion = Quaternion::from_euler(&node.euler);
    }

    fn set_rotation_z(&self, z: f64) {
        let mut node = self.borrow_mut();
        node.euler.z = z;
        node.quaternion = Quaternion::from_euler(&node.euler);
    }

    fn rotation_y(&self) -> f64 {
        self.borrow().euler.y
    }

    fn rotation_z(&self) -> f64 {
        self.borrow().euler.z
    }

    fn quaternion(&self) -> Quaternion {
        self.borrow().quaternion
    }

    fn set_quaternion(&self, q: Quaternion) {
        let mut node = self.borrow_mut();
        node.quaternion = q;
        node.euler = q.to_euler();
    }

    fn world_quaternion(&self) -> Quaternion {
        let world = self.borrow().matrix_world;
        let mut rotation = world;
        let _ignored = rotation.extract_rotation();
        Quaternion::from_rotation_matrix(&rotation)
    }

    fn update_world(&self) {
        let mut top = self.clone();
        for _ in 0..256 {
            let Some(parent) = top.parent_node() else { break };
            top = parent;
        }
        let _ignored = update_node_tree(&top, None);
    }

    fn local_to_world(&self, point: Vec3) -> Vec3 {
        let matrix = self.borrow().matrix_world;
        matrix.applied_to_vec3(point)
    }

    fn world_to_local(&self, point: Vec3) -> Vec3 {
        let matrix = self.borrow().matrix_world.inverted();
        matrix.applied_to_vec3(point)
    }

    fn get_object_by_name(&self, name: &str) -> Option<NodeRef> {
        if self.borrow().name == name {
            return Some(self.clone());
        }
        let children = self.borrow().children.clone();
        for child in children {
            if let Some(found) = child.get_object_by_name(name) {
                return Some(found);
            }
        }
        None
    }

    fn traverse(&self, f: &mut dyn FnMut(&NodeRef)) {
        f(self);
        let children = self.borrow().children.clone();
        for child in children {
            child.traverse(f);
        }
    }

    fn is_mesh(&self) -> bool {
        matches!(self.borrow().kind, NodeKind::Mesh { .. })
    }

    fn geometry(&self) -> Option<Geometry> {
        match &self.borrow().kind {
            NodeKind::Mesh { geometry, .. } => Some(geometry.clone()),
            NodeKind::Group => None,
        }
    }

    fn material(&self) -> Option<MaterialRef> {
        match &self.borrow().kind {
            NodeKind::Mesh { material, .. } => Some(material.clone()),
            NodeKind::Group => None,
        }
    }

    fn set_material(&self, material: MaterialRef) {
        if let NodeKind::Mesh { material: slot, .. } = &mut self.borrow_mut().kind {
            *slot = material;
        }
    }

    fn material_name(&self) -> Option<String> {
        match &self.borrow().kind {
            NodeKind::Mesh { material, .. } => Some(material.borrow().name.clone()),
            NodeKind::Group => None,
        }
    }

    fn sibling_index(&self) -> Option<usize> {
        let parent = self.parent_node()?;
        let children = parent.borrow().children.clone();
        children.iter().position(|entry| Rc::ptr_eq(entry, self))
    }

    fn children(&self) -> Vec<NodeRef> {
        self.borrow().children.clone()
    }

    fn bounding_box(&self) -> Box3 {
        let mut bounds = Box3::make_empty();
        self.traverse(&mut |node| {
            if let Some(geometry) = node.geometry() {
                let local = geometry.bounding_box();
                if local.is_empty() {
                    return;
                }
                let matrix = node.borrow().matrix_world;
                bounds.union(&local.transformed(&matrix));
            }
        });
        bounds
    }

    fn parent_node(&self) -> Option<NodeRef> {
        self.borrow().parent.as_ref().and_then(Weak::upgrade)
    }
}

/// One `DirectionalLight`: it shines from `position` towards the origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLight {
    pub color: u32,
    pub intensity: f64,
    pub position: Vec3,
}

impl DirectionalLight {
    pub const fn new(color: u32, intensity: f64, position: Vec3) -> Self {
        Self { color, intensity, position }
    }
}

/// A root scene holding the visible node tree, lights and environment.
#[derive(Debug)]
pub struct Scene {
    pub id: u64,
    pub children: Vec<NodeRef>,
    pub environment: Option<Texture>,
    pub ambient_intensity: f64,
    pub key_intensity: f64,
    /// Every directional light of the rig, the key light first.
    pub directional_lights: Vec<DirectionalLight>,
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene {
    pub fn new() -> Self {
        Self {
            id: next_id(),
            children: Vec::new(),
            environment: None,
            ambient_intensity: 0.0,
            key_intensity: 0.0,
            directional_lights: Vec::new(),
        }
    }
    pub fn add(&mut self, node: &NodeRef) {
        if !self.children.iter().any(|entry| Rc::ptr_eq(entry, node)) {
            self.children.push(node.clone());
        }
    }
    pub fn remove(&mut self, node: &NodeRef) {
        self.children.retain(|entry| !Rc::ptr_eq(entry, node));
    }
    pub fn set_environment(&mut self, environment: Option<Texture>) {
        self.environment = environment;
    }
    /// Replaces the light rig: a white ambient light and the directional ones, the key light first.
    pub fn set_lights(&mut self, ambient: f64, directional: Vec<DirectionalLight>) {
        self.ambient_intensity = ambient;
        self.key_intensity = directional.first().map_or(0.0, |light| light.intensity);
        self.directional_lights = directional;
    }
    pub fn environment_present(&self) -> bool {
        self.environment.is_some()
    }
    pub fn update_worlds(&self) {
        for child in &self.children {
            child.update_world();
        }
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub object: NodeRef,
    pub distance: f64,
    pub point: Vec3,
    pub uv: Option<Vec2>,
    pub face: Option<[u32; 3]>,
}

fn ray_triangle(ray: &Ray, a: Vec3, b: Vec3, c: Vec3) -> Option<(f64, Vec3)> {
    let normal = (b - a).cross(c - a);
    let det = normal.dot(ray.direction);
    // Front-face only: a ray travelling with the normal is hitting the back.
    if det >= -1e-14 {
        return None;
    }
    let t = (a - ray.origin).dot(normal) / det;
    if t <= 1e-9 {
        return None;
    }
    let point = ray.at(t);
    let triangle = Triangle::new(a, b, c);
    let bary = triangle.get_barycoord(point)?;
    const EPSILON: f64 = 1e-8;
    if bary.x < -EPSILON
        || bary.y < -EPSILON
        || bary.z < -EPSILON
        || bary.x > 1.0 + EPSILON
        || bary.y > 1.0 + EPSILON
        || bary.z > 1.0 + EPSILON
    {
        return None;
    }
    Some((t, bary))
}

fn raycast_mesh(mesh: &NodeRef, ray: &Ray, hits: &mut Vec<Hit>) {
    let (geometry, matrix) = {
        let node = mesh.borrow();
        let NodeKind::Mesh { geometry, .. } = &node.kind else { return };
        (geometry.clone(), node.matrix_world)
    };
    let inverse = matrix.inverted();
    let mut local_origin = ray.origin;
    inverse.apply_to_vec3(&mut local_origin);
    let mut local_direction = ray.direction;
    inverse.transform_direction(&mut local_direction);
    let local_ray = Ray::new(local_origin, local_direction);
    let mut candidates: Vec<(usize, usize, usize, f64, Vec3)> = Vec::new();
    geometry.with_data(|data| {
        let mut test_triangle = |ia: usize, ib: usize, ic: usize| {
            let (Some(pa), Some(pb), Some(pc)) =
                (data.positions.get(ia), data.positions.get(ib), data.positions.get(ic))
            else {
                return;
            };
            let a = Vec3::new(pa[0], pa[1], pa[2]);
            let b = Vec3::new(pb[0], pb[1], pb[2]);
            let c = Vec3::new(pc[0], pc[1], pc[2]);
            if let Some((distance, bary)) = ray_triangle(&local_ray, a, b, c) {
                candidates.push((ia, ib, ic, distance, bary));
            }
        };
        if let Some(index) = &data.index {
            for triple in index.as_chunks::<3>().0 {
                test_triangle(triple[0] as usize, triple[1] as usize, triple[2] as usize);
            }
        } else {
            let count = data.positions.len() / 3;
            for i in 0..count {
                test_triangle(i * 3, i * 3 + 1, i * 3 + 2);
            }
        }
        for (ia, ib, ic, _distance, bary) in candidates {
            let point_local = geometry.get_position(ia).unwrap_or([0.0; 3]);
            let point_local = Vec3::new(point_local[0], point_local[1], point_local[2]) * bary.x
                + Vec3::new(
                    geometry.get_position(ib).unwrap_or([0.0; 3])[0],
                    geometry.get_position(ib).unwrap_or([0.0; 3])[1],
                    geometry.get_position(ib).unwrap_or([0.0; 3])[2],
                ) * bary.y
                + Vec3::new(
                    geometry.get_position(ic).unwrap_or([0.0; 3])[0],
                    geometry.get_position(ic).unwrap_or([0.0; 3])[1],
                    geometry.get_position(ic).unwrap_or([0.0; 3])[2],
                ) * bary.z;
            let world_point = matrix.applied_to_vec3(point_local);
            let uv = data.uvs.as_ref().map(|uvs| {
                let uva = uvs.get(ia).copied().unwrap_or([0.0, 0.0]);
                let uvb = uvs.get(ib).copied().unwrap_or([0.0, 0.0]);
                let uvc = uvs.get(ic).copied().unwrap_or([0.0, 0.0]);
                Vec2::new(
                    uva[0] * bary.x + uvb[0] * bary.y + uvc[0] * bary.z,
                    uva[1] * bary.x + uvb[1] * bary.y + uvc[1] * bary.z,
                )
            });
            hits.push(Hit {
                object: mesh.clone(),
                distance: ray.origin.distance_to(world_point),
                point: world_point,
                uv,
                face: Some([ia as u32, ib as u32, ic as u32]),
            });
        }
    });
}

pub fn raycast_objects(objects: &[NodeRef], ray: &Ray, recursive: bool) -> Vec<Hit> {
    let mut hits = Vec::new();
    for object in objects {
        raycast_single(object, ray, recursive, &mut hits);
    }
    hits.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(std::cmp::Ordering::Equal));
    hits
}

fn raycast_single(object: &NodeRef, ray: &Ray, recursive: bool, hits: &mut Vec<Hit>) {
    if object.is_mesh() {
        raycast_mesh(object, ray, hits);
    }
    if recursive {
        for child in object.children() {
            raycast_single(&child, ray, recursive, hits);
        }
    }
}

pub fn raycast_object(object: &NodeRef, ray: &Ray, recursive: bool) -> Vec<Hit> {
    let mut hits = Vec::new();
    raycast_single(object, ray, recursive, &mut hits);
    hits.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(std::cmp::Ordering::Equal));
    hits
}
