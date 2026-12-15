//! Shapes and buffer geometry for the procedural device models. A real triangulated mesh
//! (positions, normals, UVs and optional indices) that can be raycast, transformed, merged and
//! uploaded by a renderer.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

use super::math::{Box3, Matrix4, Vec2, Vec3};

#[derive(Debug, Clone)]
pub(crate) struct GeometryData {
    pub positions: Vec<[f64; 3]>,
    pub normals: Option<Vec<[f64; 3]>>,
    pub uvs: Option<Vec<[f64; 2]>>,
    pub index: Option<Vec<u32>>,
    pub bounding_box: Option<Box3>,
    pub disposed: bool,
}

/// A shared buffer geometry handle. Cloning shares the buffers, like a three.js `BufferGeometry`
/// reference; [`Geometry::clone_deep`] makes an independent copy.
#[derive(Debug, Clone)]
pub struct Geometry {
    pub(crate) inner: Rc<RefCell<GeometryData>>,
}

impl Geometry {
    pub(crate) fn from_data(data: GeometryData) -> Self {
        Self { inner: Rc::new(RefCell::new(data)) }
    }

    pub fn empty() -> Self {
        Self::from_data(GeometryData {
            positions: Vec::new(),
            normals: None,
            uvs: None,
            index: None,
            bounding_box: None,
            disposed: false,
        })
    }

    pub fn from_attributes(
        positions: Vec<[f64; 3]>,
        normals: Option<Vec<[f64; 3]>>,
        uvs: Option<Vec<[f64; 2]>>,
        index: Option<Vec<u32>>,
    ) -> Self {
        Self::from_data(GeometryData { positions, normals, uvs, index, bounding_box: None, disposed: false })
    }

    pub(crate) fn with_data<R>(&self, f: impl FnOnce(&GeometryData) -> R) -> R {
        f(&self.inner.borrow())
    }

    pub(crate) fn with_data_mut<R>(&self, f: impl FnOnce(&mut GeometryData) -> R) -> R {
        f(&mut self.inner.borrow_mut())
    }

    pub fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn position_count(&self) -> usize {
        self.with_data(|d| d.positions.len())
    }
    pub fn positions(&self) -> Vec<[f64; 3]> {
        self.with_data(|d| d.positions.clone())
    }
    pub fn get_position(&self, index: usize) -> Option<[f64; 3]> {
        self.with_data(|d| d.positions.get(index).copied())
    }
    pub fn get_x(&self, index: usize) -> f64 {
        self.with_data(|d| d.positions.get(index).map_or(0.0, |p| p[0]))
    }
    pub fn get_y(&self, index: usize) -> f64 {
        self.with_data(|d| d.positions.get(index).map_or(0.0, |p| p[1]))
    }
    pub fn get_z(&self, index: usize) -> f64 {
        self.with_data(|d| d.positions.get(index).map_or(0.0, |p| p[2]))
    }
    pub fn set_xyz(&self, index: usize, x: f64, y: f64, z: f64) {
        self.with_data_mut(|d| {
            if let Some(point) = d.positions.get_mut(index) {
                *point = [x, y, z];
            }
            d.bounding_box = None;
        });
    }

    pub fn has_uv(&self) -> bool {
        self.with_data(|d| d.uvs.is_some())
    }
    pub fn delete_uv(&self) {
        self.with_data_mut(|d| d.uvs = None);
    }
    pub fn uv_count(&self) -> usize {
        self.with_data(|d| d.uvs.as_ref().map_or(0, Vec::len))
    }
    pub fn get_uv(&self, index: usize) -> Option<[f64; 2]> {
        self.with_data(|d| d.uvs.as_ref().and_then(|uvs| uvs.get(index).copied()))
    }
    pub fn get_uv_x(&self, index: usize) -> f64 {
        self.get_uv(index).map_or(0.0, |uv| uv[0])
    }
    pub fn get_uv_y(&self, index: usize) -> f64 {
        self.get_uv(index).map_or(0.0, |uv| uv[1])
    }
    pub fn set_uv(&self, index: usize, u: f64, v: f64) {
        self.with_data_mut(|d| {
            let count = d.positions.len();
            if d.uvs.as_ref().is_none_or(|uvs| uvs.len() != count) {
                d.uvs = Some(vec![[0.0, 0.0]; count]);
            }
            if let Some(uvs) = d.uvs.as_mut()
                && let Some(uv) = uvs.get_mut(index)
            {
                *uv = [u, v];
            }
        });
    }
    pub fn set_uvs(&self, uvs: Vec<[f64; 2]>) {
        self.with_data_mut(|d| d.uvs = Some(uvs));
    }
    pub fn uvs(&self) -> Vec<[f64; 2]> {
        self.with_data(|d| d.uvs.clone().unwrap_or_default())
    }

    pub fn has_normal(&self) -> bool {
        self.with_data(|d| d.normals.is_some())
    }
    pub fn normal_count(&self) -> usize {
        self.with_data(|d| d.normals.as_ref().map_or(0, Vec::len))
    }
    pub fn get_normal(&self, index: usize) -> Option<[f64; 3]> {
        self.with_data(|d| d.normals.as_ref().and_then(|normals| normals.get(index).copied()))
    }
    pub fn normals(&self) -> Vec<[f64; 3]> {
        self.with_data(|d| d.normals.clone().unwrap_or_default())
    }
    pub fn set_normals(&self, normals: Vec<[f64; 3]>) {
        self.with_data_mut(|d| d.normals = Some(normals));
    }

    pub fn index(&self) -> Option<Vec<u32>> {
        self.with_data(|d| d.index.clone())
    }
    pub fn is_indexed(&self) -> bool {
        self.with_data(|d| d.index.is_some())
    }

    pub fn bounding_box(&self) -> Box3 {
        let cached = self.with_data(|d| d.bounding_box);
        if let Some(bounds) = cached {
            return bounds;
        }
        self.compute_bounding_box()
    }
    pub fn compute_bounding_box(&self) -> Box3 {
        self.with_data_mut(|d| {
            let mut bounds = Box3::make_empty();
            for point in &d.positions {
                bounds.expand_by_point(Vec3::new(point[0], point[1], point[2]));
            }
            d.bounding_box = Some(bounds);
            bounds
        })
    }
    pub fn compute_bounding_sphere(&self) {}

    pub fn dispose(&self) {
        self.with_data_mut(|d| {
            d.disposed = true;
        });
    }
    pub fn is_disposed(&self) -> bool {
        self.with_data(|d| d.disposed)
    }

    pub fn translate(&self, x: f64, y: f64, z: f64) {
        self.translate_z_xyz(x, y, z);
    }
    fn translate_z_xyz(&self, x: f64, y: f64, z: f64) {
        self.with_data_mut(|d| {
            for point in &mut d.positions {
                point[0] += x;
                point[1] += y;
                point[2] += z;
            }
            d.bounding_box = None;
        });
    }
    pub fn translate_z(&self, z: f64) {
        self.translate(0.0, 0.0, z);
    }
    pub fn scale(&self, x: f64, y: f64, z: f64) {
        self.with_data_mut(|d| {
            for point in &mut d.positions {
                point[0] *= x;
                point[1] *= y;
                point[2] *= z;
            }
            d.bounding_box = None;
        });
    }
    pub fn rotate_x(&self, angle: f64) {
        let matrix = Matrix4::make_rotation_x(angle);
        self.apply_matrix4(&matrix);
    }
    pub fn rotate_y(&self, angle: f64) {
        let matrix = Matrix4::make_rotation_y(angle);
        self.apply_matrix4(&matrix);
    }
    pub fn rotate_z(&self, angle: f64) {
        let matrix = Matrix4::make_rotation_z(angle);
        self.apply_matrix4(&matrix);
    }
    pub fn apply_matrix4(&self, matrix: &Matrix4) {
        self.with_data_mut(|d| {
            for point in &mut d.positions {
                let mut v = Vec3::new(point[0], point[1], point[2]);
                matrix.apply_to_vec3(&mut v);
                *point = [v.x, v.y, v.z];
            }
            if let Some(normals) = d.normals.as_mut() {
                for normal in normals {
                    let mut v = Vec3::new(normal[0], normal[1], normal[2]);
                    matrix.transform_direction(&mut v);
                    *normal = [v.x, v.y, v.z];
                }
            }
            d.bounding_box = None;
        });
    }
    pub fn apply_uniform_scale(&self, scale: f64) {
        let matrix = Matrix4::make_scale(scale, scale, scale);
        self.apply_matrix4(&matrix);
    }

    pub fn clone_deep(&self) -> Self {
        self.with_data(|d| Self::from_data(d.clone()))
    }

    pub fn to_non_indexed(&self) -> Self {
        let data = self.with_data(|d| d.clone());
        let Some(index) = data.index else {
            return Self::from_data(data);
        };
        let mut positions = Vec::with_capacity(index.len());
        let mut normals = data.normals.as_ref().map(|_| Vec::with_capacity(index.len()));
        let mut uvs = data.uvs.as_ref().map(|_| Vec::with_capacity(index.len()));
        for &i in &index {
            let i = i as usize;
            if let Some(position) = data.positions.get(i) {
                positions.push(*position);
            } else {
                positions.push([0.0, 0.0, 0.0]);
            }
            if let (Some(dst), Some(src)) = (normals.as_mut(), data.normals.as_ref()) {
                dst.push(src.get(i).copied().unwrap_or([0.0, 0.0, 1.0]));
            }
            if let (Some(dst), Some(src)) = (uvs.as_mut(), data.uvs.as_ref()) {
                dst.push(src.get(i).copied().unwrap_or([0.0, 0.0]));
            }
        }
        Self::from_data(GeometryData { positions, normals, uvs, index: None, bounding_box: None, disposed: false })
    }

    pub fn compute_vertex_normals(&self) {
        self.with_data_mut(|d| {
            let mut normals = vec![[0.0f64, 0.0, 0.0]; d.positions.len()];
            let triangles: Vec<[usize; 3]> = if let Some(index) = &d.index {
                index.as_chunks::<3>().0.iter().map(|c| [c[0] as usize, c[1] as usize, c[2] as usize]).collect()
            } else {
                (0..d.positions.len() / 3).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect()
            };
            for [ia, ib, ic] in triangles {
                let (Some(a), Some(b), Some(c)) = (d.positions.get(ia), d.positions.get(ib), d.positions.get(ic))
                else {
                    continue;
                };
                let va = Vec3::new(a[0], a[1], a[2]);
                let vb = Vec3::new(b[0], b[1], b[2]);
                let vc = Vec3::new(c[0], c[1], c[2]);
                let normal = (vb - va).cross(vc - va);
                for index in [ia, ib, ic] {
                    if let Some(entry) = normals.get_mut(index) {
                        entry[0] += normal.x;
                        entry[1] += normal.y;
                        entry[2] += normal.z;
                    }
                }
            }
            for normal in &mut normals {
                let mut v = Vec3::new(normal[0], normal[1], normal[2]);
                v.normalize();
                *normal = [v.x, v.y, v.z];
            }
            d.normals = Some(normals);
        });
    }

    /// Triangulated triangles of this geometry in local space.
    pub fn triangles(&self) -> Vec<[[f64; 3]; 3]> {
        self.with_data(|d| {
            let mut out = Vec::new();
            if let Some(index) = &d.index {
                for triple in index.as_chunks::<3>().0 {
                    let p = |i: u32| d.positions.get(i as usize).copied().unwrap_or([0.0; 3]);
                    out.push([p(triple[0]), p(triple[1]), p(triple[2])]);
                }
            } else {
                for triple in d.positions.as_chunks::<3>().0 {
                    out.push([triple[0], triple[1], triple[2]]);
                }
            }
            out
        })
    }
}

pub fn merge_geometries(geometries: &[Geometry]) -> Option<Geometry> {
    if geometries.is_empty() {
        return None;
    }
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut has_normals = true;
    let mut has_uvs = true;
    for geometry in geometries {
        geometry.with_data(|d| {
            if d.normals.is_none() {
                has_normals = false;
            }
            if d.uvs.is_none() {
                has_uvs = false;
            }
        });
    }
    let mut all_indexed = true;
    for geometry in geometries {
        if !geometry.is_indexed() {
            all_indexed = false;
        }
        let expanded = geometry.to_non_indexed();
        expanded.with_data(|d| {
            positions.extend_from_slice(&d.positions);
            if has_normals {
                let fallback = d.normals.as_deref().unwrap_or(&[]);
                for i in 0..d.positions.len() {
                    normals.push(fallback.get(i).copied().unwrap_or([0.0, 0.0, 1.0]));
                }
            }
            if has_uvs {
                let fallback = d.uvs.as_deref().unwrap_or(&[]);
                for i in 0..d.positions.len() {
                    uvs.push(fallback.get(i).copied().unwrap_or([0.0, 0.0]));
                }
            }
        });
    }
    let _ = all_indexed;
    Some(Geometry::from_attributes(positions, has_normals.then_some(normals), has_uvs.then_some(uvs), None))
}

// ---------------------------------------------------------------------------
// Shapes: sampled 2D outlines in millimetres (or model units), CCW.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub points: Vec<Vec2>,
}

impl Shape {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn move_to(&mut self, x: f64, y: f64) {
        self.push_point(Vec2::new(x, y));
    }
    pub fn line_to(&mut self, x: f64, y: f64) {
        self.push_point(Vec2::new(x, y));
    }
    fn push_point(&mut self, point: Vec2) {
        if let Some(last) = self.points.last()
            && (last.x - point.x).abs() < 1e-12
            && (last.y - point.y).abs() < 1e-12
        {
            return;
        }
        self.points.push(point);
    }
    pub fn quadratic_curve_to(&mut self, cx: f64, cy: f64, x: f64, y: f64) {
        let Some(start) = self.points.last().copied() else { return };
        let segments = 10;
        for i in 1..=segments {
            let t = f64::from(i) / f64::from(segments);
            let s = 1.0 - t;
            let px = s * s * start.x + 2.0 * s * t * cx + t * t * x;
            let py = s * s * start.y + 2.0 * s * t * cy + t * t * y;
            self.push_point(Vec2::new(px, py));
        }
    }
    pub fn bezier_curve_to(&mut self, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
        let Some(start) = self.points.last().copied() else { return };
        let segments = 12;
        for i in 1..=segments {
            let t = f64::from(i) / f64::from(segments);
            let s = 1.0 - t;
            let px = s * s * s * start.x + 3.0 * s * s * t * c1x + 3.0 * s * t * t * c2x + t * t * t * x;
            let py = s * s * s * start.y + 3.0 * s * s * t * c1y + 3.0 * s * t * t * c2y + t * t * t * y;
            self.push_point(Vec2::new(px, py));
        }
    }
    pub fn absarc(&mut self, cx: f64, cy: f64, radius: f64, start_angle: f64, end_angle: f64, clockwise: bool) {
        let mut delta = end_angle - start_angle;
        if !clockwise && delta < 0.0 {
            delta += 2.0 * PI;
        } else if clockwise && delta > 0.0 {
            delta -= 2.0 * PI;
        }
        let segments = 24usize.max((delta.abs() / (PI / 12.0)).ceil() as usize);
        for i in 0..=segments {
            let t = f64::from(i as u32) / f64::from(segments as u32);
            let angle = start_angle + delta * t;
            self.push_point(Vec2::new(cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
    }
    pub fn close_path(&mut self) {
        if self.points.len() > 1
            && let (Some(first), Some(last)) = (self.points.first().copied(), self.points.last().copied())
            && (first.x - last.x).abs() < 1e-12
            && (first.y - last.y).abs() < 1e-12
        {
            self.points.pop();
        }
    }
    pub fn signed_area(&self) -> f64 {
        let mut area = 0.0;
        for i in 0..self.points.len() {
            let a = self.points[i];
            let b = self.points[(i + 1) % self.points.len()];
            area += a.x * b.y - b.x * a.y;
        }
        area / 2.0
    }
    pub fn bounding_box(&self) -> Box3 {
        let mut bounds = Box3::make_empty();
        for p in &self.points {
            bounds.expand_by_point(Vec3::new(p.x, p.y, 0.0));
        }
        bounds
    }
}

pub fn continuous_rect_radii(width: f64, height: f64, radii: [f64; 4], cx: f64, cy: f64) -> Shape {
    const CONTINUOUS: f64 = 0.18;
    const CORNER_REACH: f64 = 1.3;
    let limit = width.min(height) / 2.0;
    let r: Vec<f64> = radii.iter().map(|v| limit.min((v * CORNER_REACH).max(0.0))).collect();
    let (tl, tr, br, bl) = (r[0], r[1], r[2], r[3]);
    let left = cx - width / 2.0;
    let right = cx + width / 2.0;
    let bottom = cy - height / 2.0;
    let top = cy + height / 2.0;
    let mut path = Shape::new();
    path.move_to(left + bl, bottom);
    let corner =
        |path: &mut Shape, reach: f64, from_x: f64, from_y: f64, corner_x: f64, corner_y: f64, to_x: f64, to_y: f64| {
            if reach <= 0.0 {
                path.line_to(corner_x, corner_y);
                return;
            }
            path.line_to(from_x, from_y);
            path.bezier_curve_to(
                from_x + (corner_x - from_x) * (1.0 - CONTINUOUS),
                from_y + (corner_y - from_y) * (1.0 - CONTINUOUS),
                to_x + (corner_x - to_x) * (1.0 - CONTINUOUS),
                to_y + (corner_y - to_y) * (1.0 - CONTINUOUS),
                to_x,
                to_y,
            );
        };
    corner(&mut path, br, right - br, bottom, right, bottom, right, bottom + br);
    corner(&mut path, tr, right, top - tr, right, top, right - tr, top);
    corner(&mut path, tl, left + tl, top, left, top, left, top - tl);
    corner(&mut path, bl, left, bottom + bl, left, bottom, left + bl, bottom);
    path.close_path();
    path
}

pub fn continuous_rect(width: f64, height: f64, radius: f64, cx: f64, cy: f64) -> Shape {
    continuous_rect_radii(width, height, [radius; 4], cx, cy)
}

pub fn capsule(width: f64, height: f64, cx: f64, cy: f64) -> Shape {
    let radius = width.min(height) / 2.0;
    let mut path = Shape::new();
    let left = cx - width / 2.0;
    let right = cx + width / 2.0;
    let bottom = cy - height / 2.0;
    let top = cy + height / 2.0;
    if width >= height {
        path.move_to(left + radius, bottom);
        path.line_to(right - radius, bottom);
        path.absarc(right - radius, cy, radius, -PI / 2.0, PI / 2.0, false);
        path.line_to(left + radius, top);
        path.absarc(left + radius, cy, radius, PI / 2.0, 3.0 * PI / 2.0, false);
    } else {
        path.move_to(right, bottom + radius);
        path.line_to(right, top - radius);
        path.absarc(cx, top - radius, radius, 0.0, PI, false);
        path.line_to(left, bottom + radius);
        path.absarc(cx, bottom + radius, radius, PI, 2.0 * PI, false);
    }
    path.close_path();
    path
}

pub fn circle(radius: f64, cx: f64, cy: f64) -> Shape {
    let mut path = Shape::new();
    path.absarc(cx, cy, radius, 0.0, PI * 2.0, false);
    path.close_path();
    path
}

pub fn rounded_path(width: f64, height: f64, radius: f64) -> Shape {
    let mut path = Shape::new();
    let x = -width / 2.0;
    let y = -height / 2.0;
    path.move_to(x + radius, y);
    path.line_to(x + width - radius, y);
    path.quadratic_curve_to(x + width, y, x + width, y + radius);
    path.line_to(x + width, y + height - radius);
    path.quadratic_curve_to(x + width, y + height, x + width - radius, y + height);
    path.line_to(x + radius, y + height);
    path.quadratic_curve_to(x, y + height, x, y + height - radius);
    path.line_to(x, y + radius);
    path.quadratic_curve_to(x, y, x + radius, y);
    path.close_path();
    path
}

// ---------------------------------------------------------------------------
// Triangulation & geometry builders
// ---------------------------------------------------------------------------

fn orient2d(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn point_in_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let d1 = orient2d(a, b, p);
    let d2 = orient2d(b, c, p);
    let d3 = orient2d(c, a, p);
    let has_neg = d1 < -1e-12 || d2 < -1e-12 || d3 < -1e-12;
    let has_pos = d1 > 1e-12 || d2 > 1e-12 || d3 > 1e-12;
    !(has_neg && has_pos)
}

/// Ear-clipping triangulation of a simple polygon. Returns index triples in CCW winding.
pub fn triangulate(points: &[Vec2]) -> Vec<[usize; 3]> {
    let mut count = points.len();
    if count < 3 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..count).collect();
    let mut area = 0.0;
    for i in 0..count {
        let a = points[i];
        let b = points[(i + 1) % count];
        area += a.x * b.y - b.x * a.y;
    }
    if area < 0.0 {
        order.reverse();
    }
    let mut triangles = Vec::new();
    let mut guard = 0;
    while count > 3 && guard < count * count + 32 {
        guard += 1;
        let mut clipped = false;
        let candidates = count;
        for i in 0..candidates {
            let prev = order[(i + count - 1) % count];
            let curr = order[i];
            let next = order[(i + 1) % count];
            let (a, b, c) = (points[prev], points[curr], points[next]);
            if orient2d(a, b, c) <= 1e-14 {
                continue;
            }
            let mut contains = false;
            for &other in &order {
                if other == prev || other == curr || other == next {
                    continue;
                }
                if point_in_triangle(points[other], a, b, c) {
                    contains = true;
                    break;
                }
            }
            if contains {
                continue;
            }
            triangles.push([prev, curr, next]);
            order.remove(i);
            count -= 1;
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if count == 3 {
        triangles.push([order[0], order[1], order[2]]);
    } else if count > 3 {
        // Degenerate fallback: fan.
        for i in 1..count - 1 {
            triangles.push([order[0], order[i], order[i + 1]]);
        }
    }
    triangles
}

fn push_face(data: &mut GeometryData, a: Vec2, b: Vec2, c: Vec2, z: f64, normal: [f64; 3], reverse: bool) {
    let start = data.positions.len() as u32;
    let (second, third) = if reverse { (c, b) } else { (b, c) };
    for p in [a, second, third] {
        data.positions.push([p.x, p.y, z]);
        data.uvs.get_or_insert_with(Vec::new).push([p.x, p.y]);
        data.normals.get_or_insert_with(Vec::new).push(normal);
    }
    data.index.get_or_insert_with(Vec::new).extend([start, start + 1, start + 2]);
}

/// A flat filled face at depth `z`, facing +Z, or -Z when `back`.
pub fn shape_geometry(shape: &Shape, z: f64, back: bool) -> Geometry {
    let triangles = triangulate(&shape.points);
    let mut data = GeometryData {
        positions: Vec::new(),
        normals: Some(Vec::new()),
        uvs: Some(Vec::new()),
        index: Some(Vec::new()),
        bounding_box: None,
        disposed: false,
    };
    let normal = if back { [0.0, 0.0, -1.0] } else { [0.0, 0.0, 1.0] };
    for [a, b, c] in triangles {
        if let (Some(&pa), Some(&pb), Some(&pc)) = (shape.points.get(a), shape.points.get(b), shape.points.get(c)) {
            push_face(&mut data, pa, pb, pc, z, normal, back);
        }
    }
    Geometry::from_data(data)
}

pub fn face(shape: &Shape, z: f64, back: bool) -> Geometry {
    shape_geometry(shape, z, back)
}

/// Offsets a CCW polygon outward by `distance` along vertex miter normals.
fn offset_polygon(points: &[Vec2], distance: f64) -> Vec<Vec2> {
    let n = points.len();
    if n < 3 || distance == 0.0 {
        return points.to_vec();
    }
    let mut edge_normals = Vec::with_capacity(n);
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len < 1e-12 {
            edge_normals.push(Vec2::new(0.0, 0.0));
        } else {
            edge_normals.push(Vec2::new(dy / len, -dx / len));
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let prev = edge_normals[(i + n - 1) % n];
        let next = edge_normals[i];
        let mut mx = prev.x + next.x;
        let mut my = prev.y + next.y;
        let length = mx.hypot(my);
        if length < 1e-9 {
            out.push(Vec2::new(points[i].x + next.x * distance, points[i].y + next.y * distance));
            continue;
        }
        mx /= length;
        my /= length;
        let cos_half = (mx * next.x + my * next.y).max(0.35);
        let scale = distance / cos_half;
        out.push(Vec2::new(points[i].x + mx * scale, points[i].y + my * scale));
    }
    out
}

/// Extruded solid from `z = 0` to `z = depth` with round bevels. When bevels are enabled the solid
/// spans `z = -bevel_thickness .. depth + bevel_thickness` and its widest cross-section reaches
/// `bevel_size` beyond the outline, matching three.js `ExtrudeGeometry`.
pub fn extrude_geometry(
    shape: &Shape,
    depth: f64,
    bevel_enabled: bool,
    bevel_size: f64,
    bevel_thickness: f64,
    bevel_segments: usize,
) -> Geometry {
    let raw = if shape.signed_area() < 0.0 {
        let mut reversed = shape.points.clone();
        reversed.reverse();
        reversed
    } else {
        shape.points.clone()
    };
    if raw.len() < 3 {
        return Geometry::empty();
    }
    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut uvs: Vec<[f64; 2]> = Vec::new();

    let mut add_triangle = |a: [f64; 3], b: [f64; 3], c: [f64; 3], uv_scale: f64| {
        let ab = Vec3::new(b[0] - a[0], b[1] - a[1], b[2] - a[2]);
        let ac = Vec3::new(c[0] - a[0], c[1] - a[1], c[2] - a[2]);
        if ab.cross(ac).length_sq() < 1e-20 {
            return;
        }
        positions.push(a);
        positions.push(b);
        positions.push(c);
        for p in [a, b, c] {
            uvs.push([p[0] * uv_scale, p[1] * uv_scale]);
        }
    };

    let mut rings: Vec<(f64, Vec<Vec2>)> = Vec::new();
    let (z_cap_bottom, z_cap_top, cap_outline) = if bevel_enabled && bevel_size > 0.0 {
        let segments = bevel_segments.max(1);
        rings.push((-bevel_thickness, raw.clone()));
        for k in 1..=segments {
            let t = k as f64 / segments as f64;
            let z = -bevel_thickness * (t * PI / 2.0).cos();
            let offset = bevel_size * (t * PI / 2.0).sin();
            rings.push((z, offset_polygon(&raw, offset)));
        }
        let expanded = offset_polygon(&raw, bevel_size);
        rings.push((depth, expanded.clone()));
        for k in 1..=segments {
            let t = k as f64 / segments as f64;
            let z = depth + bevel_thickness * (t * PI / 2.0).sin();
            let offset = bevel_size * (t * PI / 2.0).cos();
            rings.push((z, offset_polygon(&raw, offset)));
        }
        (-bevel_thickness, depth + bevel_thickness, raw.clone())
    } else {
        let outline = raw.clone();
        rings.push((0.0, outline.clone()));
        rings.push((depth, outline.clone()));
        (0.0, depth, outline)
    };

    // Side walls between consecutive rings. A CCW outline viewed from outside has outward side
    // winding `(lower_i, lower_i+1, upper_i)`.
    for pair in rings.windows(2) {
        let (z0, poly0) = (&pair[0].0, &pair[0].1);
        let (z1, poly1) = (&pair[1].0, &pair[1].1);
        let n = poly0.len().min(poly1.len());
        for i in 0..n {
            let j = (i + 1) % n;
            let a = [poly0[i].x, poly0[i].y, *z0];
            let b = [poly0[j].x, poly0[j].y, *z0];
            let c = [poly1[i].x, poly1[i].y, *z1];
            let d = [poly1[j].x, poly1[j].y, *z1];
            add_triangle(a, b, c, 1.0);
            add_triangle(b, d, c, 1.0);
        }
    }

    // Caps.
    let triangles = triangulate(&cap_outline);
    for [a, b, c] in &triangles {
        if let (Some(&pa), Some(&pb), Some(&pc)) = (cap_outline.get(*a), cap_outline.get(*b), cap_outline.get(*c)) {
            // top +Z
            add_triangle([pa.x, pa.y, z_cap_top], [pb.x, pb.y, z_cap_top], [pc.x, pc.y, z_cap_top], 1.0);
            // bottom -Z (reversed)
            add_triangle([pa.x, pa.y, z_cap_bottom], [pc.x, pc.y, z_cap_bottom], [pb.x, pb.y, z_cap_bottom], 1.0);
        }
    }

    let geometry = Geometry::from_attributes(positions, None, Some(uvs), None);
    geometry.compute_vertex_normals();
    geometry
}

pub fn slab(shape: &Shape, z_back: f64, z_front: f64, bevel: f64, segments: usize, _curve_segments: usize) -> Geometry {
    let depth = (z_front - z_back - bevel * 2.0).max(1e-4);
    let geometry = extrude_geometry(shape, depth, bevel > 0.0, bevel, bevel, segments);
    geometry.translate_z(z_back + bevel);
    geometry
}

/// A lathe: profile points (radius, height) revolved about the Y axis.
pub fn lathe_geometry(profile: &[Vec2], segments: usize) -> Geometry {
    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut uvs: Vec<[f64; 2]> = Vec::new();
    let rows = profile.len();
    let segments = segments.max(3);
    let mut grid: Vec<Vec<usize>> = Vec::with_capacity(segments + 1);
    for phi_index in 0..=segments {
        let phi = f64::from(phi_index as u32) / f64::from(segments as u32) * PI * 2.0;
        let sin = phi.sin();
        let cos = phi.cos();
        let mut row = Vec::with_capacity(rows);
        for (j, point) in profile.iter().enumerate() {
            row.push(positions.len());
            positions.push([point.x * sin, point.y, point.x * cos]);
            uvs.push([
                f64::from(phi_index as u32) / f64::from(segments as u32),
                f64::from(j as u32) / f64::from(rows.max(2).saturating_sub(1) as u32),
            ]);
        }
        grid.push(row);
    }
    let mut indices = Vec::new();
    for i in 0..segments {
        for j in 0..rows - 1 {
            let a = grid[i][j];
            let b = grid[i + 1][j];
            let c = grid[i][j + 1];
            let d = grid[i + 1][j + 1];
            indices.extend([a as u32, b as u32, c as u32, b as u32, d as u32, c as u32]);
        }
    }
    let geometry = Geometry::from_attributes(positions, None, Some(uvs), Some(indices));
    geometry.compute_vertex_normals();
    geometry
}

#[allow(clippy::too_many_arguments)]
pub fn cylinder_geometry(
    radius_top: f64,
    radius_bottom: f64,
    height: f64,
    radial_segments: usize,
    height_segments: usize,
    open_ended: bool,
    theta_start: f64,
    theta_length: f64,
) -> Geometry {
    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut uvs: Vec<[f64; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let radial = radial_segments.max(3);
    let rows = height_segments.max(1);
    let mut torso: Vec<Vec<usize>> = Vec::with_capacity(rows + 1);
    for j in 0..=rows {
        let v = j as f64 / rows as f64;
        let y = -height / 2.0 + v * height;
        let radius = radius_bottom + (radius_top - radius_bottom) * v;
        let mut row = Vec::with_capacity(radial + 1);
        for i in 0..=radial {
            let u = i as f64 / radial as f64;
            let theta = theta_start + theta_length * u;
            let sin = theta.sin();
            let cos = theta.cos();
            row.push(positions.len());
            positions.push([radius * sin, y, radius * cos]);
            uvs.push([u, v]);
        }
        torso.push(row);
    }
    for j in 0..rows {
        for i in 0..radial {
            let a = torso[j][i] as u32;
            let b = torso[j][i + 1] as u32;
            let c = torso[j + 1][i] as u32;
            let d = torso[j + 1][i + 1] as u32;
            indices.extend([a, b, c, b, d, c]);
        }
    }
    if !open_ended {
        let cap_steps = radial;
        let add_cap =
            |top: bool, radius: f64, positions: &mut Vec<[f64; 3]>, uvs: &mut Vec<[f64; 2]>, indices: &mut Vec<u32>| {
                if radius <= 0.0 {
                    return;
                }
                let y = if top { height / 2.0 } else { -height / 2.0 };
                let center = positions.len();
                positions.push([0.0, y, 0.0]);
                uvs.push([0.5, 0.5]);
                let mut ring = Vec::with_capacity(cap_steps + 1);
                for i in 0..=cap_steps {
                    let theta = theta_start + theta_length * (i as f64 / cap_steps as f64);
                    let sin = theta.sin();
                    let cos = theta.cos();
                    ring.push(positions.len() as u32);
                    positions.push([radius * sin, y, radius * cos]);
                    uvs.push([0.5 + 0.5 * sin, 0.5 + 0.5 * cos]);
                }
                for i in 0..cap_steps {
                    let a = ring[i];
                    let b = ring[i + 1];
                    if top {
                        indices.extend([center as u32, a, b]);
                    } else {
                        indices.extend([center as u32, b, a]);
                    }
                }
            };
        add_cap(true, radius_top, &mut positions, &mut uvs, &mut indices);
        add_cap(false, radius_bottom, &mut positions, &mut uvs, &mut indices);
    }
    let geometry = Geometry::from_attributes(positions, None, Some(uvs), Some(indices));
    geometry.compute_vertex_normals();
    geometry
}

pub fn box_geometry(width: f64, height: f64, depth: f64) -> Geometry {
    let w = width / 2.0;
    let h = height / 2.0;
    let d = depth / 2.0;
    let faces: [([f64; 3], [[f64; 3]; 4]); 6] = [
        // +Z
        ([0.0, 0.0, 1.0], [[-w, -h, d], [w, -h, d], [w, h, d], [-w, h, d]]),
        // -Z
        ([0.0, 0.0, -1.0], [[w, -h, -d], [-w, -h, -d], [-w, h, -d], [w, h, -d]]),
        // +X
        ([1.0, 0.0, 0.0], [[w, -h, d], [w, -h, -d], [w, h, -d], [w, h, d]]),
        // -X
        ([-1.0, 0.0, 0.0], [[-w, -h, -d], [-w, -h, d], [-w, h, d], [-w, h, -d]]),
        // +Y
        ([0.0, 1.0, 0.0], [[-w, h, d], [w, h, d], [w, h, -d], [-w, h, -d]]),
        // -Y
        ([0.0, -1.0, 0.0], [[-w, -h, -d], [w, -h, -d], [w, -h, d], [-w, -h, d]]),
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, corners) in faces {
        let base = positions.len() as u32;
        for corner in corners {
            positions.push(corner);
            normals.push(normal);
        }
        uvs.extend([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Geometry::from_attributes(positions, Some(normals), Some(uvs), Some(indices))
}

pub fn plane_geometry(width: f64, height: f64, width_segments: usize, height_segments: usize) -> Geometry {
    let grid_x = width_segments.max(1);
    let grid_y = height_segments.max(1);
    let stride = grid_x + 1;
    let mut positions = Vec::with_capacity(stride * (grid_y + 1));
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    for iy in 0..=grid_y {
        let y = (iy as f64 / grid_y as f64 - 0.5) * -height;
        for ix in 0..=grid_x {
            let x = (ix as f64 / grid_x as f64 - 0.5) * width;
            positions.push([x, y, 0.0]);
            normals.push([0.0, 0.0, 1.0]);
            uvs.push([ix as f64 / grid_x as f64, 1.0 - iy as f64 / grid_y as f64]);
        }
    }
    for iy in 0..grid_y {
        for ix in 0..grid_x {
            let a = ix + stride * iy;
            let b = ix + stride * (iy + 1);
            let c = (ix + 1) + stride * (iy + 1);
            let d = (ix + 1) + stride * iy;
            indices.extend([a as u32, b as u32, d as u32, b as u32, c as u32, d as u32]);
        }
    }
    Geometry::from_attributes(positions, Some(normals), Some(uvs), Some(indices))
}

pub fn circle_geometry(radius: f64, segments: usize) -> Geometry {
    let segments = segments.max(3);
    let mut positions = vec![[0.0, 0.0, 0.0]];
    let mut normals = vec![[0.0, 0.0, 1.0]];
    let mut uvs = vec![[0.5, 0.5]];
    let mut indices = Vec::new();
    for i in 0..=segments {
        let theta = f64::from(i as u32) / f64::from(segments as u32) * PI * 2.0;
        let sin = theta.sin();
        let cos = theta.cos();
        positions.push([radius * cos, radius * sin, 0.0]);
        normals.push([0.0, 0.0, 1.0]);
        uvs.push([0.5 + 0.5 * cos, 0.5 + 0.5 * sin]);
    }
    for i in 0..segments {
        indices.extend([0u32, (i + 1) as u32, (i + 2) as u32]);
    }
    Geometry::from_attributes(positions, Some(normals), Some(uvs), Some(indices))
}
