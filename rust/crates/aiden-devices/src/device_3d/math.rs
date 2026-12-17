//! Minimal 3D math for the device 3D scenes: vectors, quaternions, matrices, boxes, rays and a
//! perspective camera. Semantics follow the three.js conventions the renderer uses (right handed,
//! column-major 4×4 matrices, units in model space).

use std::f64::consts::PI;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn set(&mut self, x: f64, y: f64) {
        self.x = x;
        self.y = y;
    }
    pub fn length(&self) -> f64 {
        self.x.hypot(self.y)
    }
    pub fn distance_to(&self, other: &Self) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0, z: 1.0 };

    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    pub fn from_scalar(value: f64) -> Self {
        Self::new(value, value, value)
    }
    pub fn set(&mut self, x: f64, y: f64, z: f64) {
        self.x = x;
        self.y = y;
        self.z = z;
    }
    pub fn copy(&mut self, other: Self) {
        *self = other;
    }
    pub fn length_sq(&self) -> f64 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }
    pub fn length(&self) -> f64 {
        self.length_sq().sqrt()
    }
    pub fn normalize(&mut self) -> &mut Self {
        let length = self.length();
        if length > 0.0 {
            let inv = 1.0 / length;
            self.x *= inv;
            self.y *= inv;
            self.z *= inv;
        }
        self
    }
    pub fn normalized(&self) -> Self {
        let mut out = *self;
        out.normalize();
        out
    }
    pub fn dot(&self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }
    pub fn cross(&self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }
    pub fn distance_to(&self, other: Self) -> f64 {
        (*self - other).length()
    }
    pub fn add_scaled_vector(&mut self, other: Self, scale: f64) -> &mut Self {
        self.x += other.x * scale;
        self.y += other.y * scale;
        self.z += other.z * scale;
        self
    }
    pub fn multiply_scalar(&mut self, scalar: f64) -> &mut Self {
        self.x *= scalar;
        self.y *= scalar;
        self.z *= scalar;
        self
    }
    pub fn scaled(&self, scalar: f64) -> Self {
        Self::new(self.x * scalar, self.y * scalar, self.z * scalar)
    }
    pub fn divide_scalar(&mut self, scalar: f64) -> &mut Self {
        self.multiply_scalar(1.0 / scalar)
    }
    pub fn clamp_length(&mut self, min: f64, max: f64) -> &mut Self {
        let length_sq = self.length_sq();
        if length_sq == 0.0 {
            return self;
        }
        let length = length_sq.sqrt();
        if length < min {
            self.multiply_scalar(min / length);
        } else if length > max {
            self.multiply_scalar(max / length);
        }
        self
    }
    pub fn lerp(&mut self, other: Self, alpha: f64) -> &mut Self {
        self.x += (other.x - self.x) * alpha;
        self.y += (other.y - self.y) * alpha;
        self.z += (other.z - self.z) * alpha;
        self
    }
    pub fn apply_quaternion(&mut self, q: &Quaternion) -> &mut Self {
        let x = self.x;
        let y = self.y;
        let z = self.z;
        let qx = q.x;
        let qy = q.y;
        let qz = q.z;
        let qw = q.w;
        // t = 2 * cross(q.xyz, v)
        let tx = 2.0 * (qy * z - qz * y);
        let ty = 2.0 * (qz * x - qx * z);
        let tz = 2.0 * (qx * y - qy * x);
        self.x = x + qw * tx + (qy * tz - qz * ty);
        self.y = y + qw * ty + (qz * tx - qx * tz);
        self.z = z + qw * tz + (qx * ty - qy * tx);
        self
    }
    pub fn apply_quaternion_copy(&self, q: &Quaternion) -> Self {
        let mut out = *self;
        out.apply_quaternion(q);
        out
    }
    pub fn equals(&self, other: Self) -> bool {
        self.x == other.x && self.y == other.y && self.z == other.z
    }
}

impl Add for Vec3 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}
impl AddAssign for Vec3 {
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
        self.z += rhs.z;
    }
}
impl Sub for Vec3 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}
impl SubAssign for Vec3 {
    fn sub_assign(&mut self, rhs: Self) {
        self.x -= rhs.x;
        self.y -= rhs.y;
        self.z -= rhs.z;
    }
}
impl Mul<f64> for Vec3 {
    type Output = Self;
    fn mul(self, rhs: f64) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}
impl Div<f64> for Vec3 {
    type Output = Self;
    fn div(self, rhs: f64) -> Self {
        Self::new(self.x / rhs, self.y / rhs, self.z / rhs)
    }
}
impl Neg for Vec3 {
    type Output = Self;
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EulerOrder {
    #[default]
    Xyz,
    Yxz,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Euler {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub order: EulerOrder,
}

impl Euler {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z, order: EulerOrder::Xyz }
    }
    pub fn with_order(x: f64, y: f64, z: f64, order: EulerOrder) -> Self {
        Self { x, y, z, order }
    }
    pub fn set(&mut self, x: f64, y: f64, z: f64, order: EulerOrder) {
        self.x = x;
        self.y = y;
        self.z = z;
        self.order = order;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quaternion {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Default for Quaternion {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quaternion {
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    pub const fn new(x: f64, y: f64, z: f64, w: f64) -> Self {
        Self { x, y, z, w }
    }
    pub fn set(&mut self, x: f64, y: f64, z: f64, w: f64) {
        self.x = x;
        self.y = y;
        self.z = z;
        self.w = w;
    }
    pub fn from_scalar_components(x: f64, y: f64, z: f64, w: f64) -> Self {
        Self::new(x, y, z, w)
    }
    pub fn length_sq(&self) -> f64 {
        self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w
    }
    pub fn length(&self) -> f64 {
        self.length_sq().sqrt()
    }
    pub fn normalize(&mut self) -> &mut Self {
        let length = self.length();
        if length == 0.0 {
            self.x = 0.0;
            self.y = 0.0;
            self.z = 0.0;
            self.w = 1.0;
        } else {
            let inv = 1.0 / length;
            self.x *= inv;
            self.y *= inv;
            self.z *= inv;
            self.w *= inv;
        }
        self
    }
    pub fn normalized(&self) -> Self {
        let mut out = *self;
        out.normalize();
        out
    }
    pub fn dot(&self, other: &Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z + self.w * other.w
    }
    pub fn multiply(&mut self, other: &Self) -> &mut Self {
        *self = self.multiplied(other);
        self
    }
    pub fn multiplied(&self, other: &Self) -> Self {
        let qax = self.x;
        let qay = self.y;
        let qaz = self.z;
        let qaw = self.w;
        let qbx = other.x;
        let qby = other.y;
        let qbz = other.z;
        let qbw = other.w;
        Self::new(
            qax * qbw + qaw * qbx + qay * qbz - qaz * qby,
            qay * qbw + qaw * qby + qaz * qbx - qax * qbz,
            qaz * qbw + qaw * qbz + qax * qby - qay * qbx,
            qaw * qbw - qax * qbx - qay * qby - qaz * qbz,
        )
    }
    pub fn premultiply(&mut self, other: &Self) -> &mut Self {
        *self = other.multiplied(self);
        self
    }
    pub fn premultiplied(&self, other: &Self) -> Self {
        other.multiplied(self)
    }
    pub fn invert(&mut self) -> &mut Self {
        self.x = -self.x;
        self.y = -self.y;
        self.z = -self.z;
        self
    }
    pub fn inverted(&self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }
    pub fn conjugate(&mut self) -> &mut Self {
        self.invert()
    }
    pub fn set_from_axis_angle(&mut self, axis: Vec3, angle: f64) -> &mut Self {
        let half = angle / 2.0;
        let s = half.sin();
        self.x = axis.x * s;
        self.y = axis.y * s;
        self.z = axis.z * s;
        self.w = half.cos();
        self
    }
    pub fn from_axis_angle(axis: Vec3, angle: f64) -> Self {
        let mut q = Self::IDENTITY;
        q.set_from_axis_angle(axis, angle);
        q
    }
    pub fn set_from_euler(&mut self, euler: &Euler) -> &mut Self {
        let c1 = (euler.x / 2.0).cos();
        let c2 = (euler.y / 2.0).cos();
        let c3 = (euler.z / 2.0).cos();
        let s1 = (euler.x / 2.0).sin();
        let s2 = (euler.y / 2.0).sin();
        let s3 = (euler.z / 2.0).sin();
        match euler.order {
            EulerOrder::Xyz => {
                self.x = s1 * c2 * c3 + c1 * s2 * s3;
                self.y = c1 * s2 * c3 - s1 * c2 * s3;
                self.z = c1 * c2 * s3 + s1 * s2 * c3;
                self.w = c1 * c2 * c3 - s1 * s2 * s3;
            }
            EulerOrder::Yxz => {
                self.x = s1 * c2 * c3 + c1 * s2 * s3;
                self.y = c1 * s2 * c3 - s1 * c2 * s3;
                self.z = c1 * c2 * s3 - s1 * s2 * c3;
                self.w = c1 * c2 * c3 + s1 * s2 * s3;
            }
        }
        self
    }
    pub fn from_euler(euler: &Euler) -> Self {
        let mut q = Self::IDENTITY;
        q.set_from_euler(euler);
        q
    }
    pub fn set_from_rotation_matrix(&mut self, m: &Matrix4) -> &mut Self {
        let e = m.elements;
        let m11 = e[0];
        let m12 = e[4];
        let m13 = e[8];
        let m21 = e[1];
        let m22 = e[5];
        let m23 = e[9];
        let m31 = e[2];
        let m32 = e[6];
        let m33 = e[10];
        let trace = m11 + m22 + m33;
        if trace > 0.0 {
            let s = 0.5 / (trace + 1.0).sqrt();
            self.w = 0.25 / s;
            self.x = (m32 - m23) * s;
            self.y = (m13 - m31) * s;
            self.z = (m21 - m12) * s;
        } else if m11 > m22 && m11 > m33 {
            let s = 2.0 * (1.0 + m11 - m22 - m33).sqrt();
            self.w = (m32 - m23) / s;
            self.x = 0.25 * s;
            self.y = (m12 + m21) / s;
            self.z = (m13 + m31) / s;
        } else if m22 > m33 {
            let s = 2.0 * (1.0 + m22 - m11 - m33).sqrt();
            self.w = (m13 - m31) / s;
            self.x = (m12 + m21) / s;
            self.y = 0.25 * s;
            self.z = (m23 + m32) / s;
        } else {
            let s = 2.0 * (1.0 + m33 - m11 - m22).sqrt();
            self.w = (m21 - m12) / s;
            self.x = (m13 + m31) / s;
            self.y = (m23 + m32) / s;
            self.z = 0.25 * s;
        }
        self
    }
    pub fn from_rotation_matrix(m: &Matrix4) -> Self {
        let mut q = Self::IDENTITY;
        q.set_from_rotation_matrix(m);
        q.normalize();
        q
    }
    /// Decompose into an XYZ Euler rotation, as three.js does for a default Euler.
    pub fn to_euler(&self) -> Euler {
        let q = self.normalized();
        let x = q.x;
        let y = q.y;
        let z = q.z;
        let w = q.w;
        let m11 = 1.0 - 2.0 * (y * y + z * z);
        let m12 = 2.0 * (x * y - z * w);
        let m13 = 2.0 * (x * z + y * w);
        let m22 = 1.0 - 2.0 * (x * x + z * z);
        let m23 = 2.0 * (y * z - x * w);
        let m32 = 2.0 * (y * z + x * w);
        let m33 = 1.0 - 2.0 * (x * x + y * y);
        let m21 = 2.0 * (x * y + z * w);
        let m31 = 2.0 * (x * z - y * w);
        let y_angle = (-m13).clamp(-1.0, 1.0).asin();
        let (x_angle, z_angle) =
            if y_angle.abs() < PI / 2.0 - 1e-6 { (m23.atan2(m33), m12.atan2(m11)) } else { ((-m32).atan2(m22), 0.0) };
        let _ignored = m21;
        let _ignored = m31;
        Euler::new(x_angle, y_angle, z_angle)
    }
    pub fn angle_to(&self, other: &Self) -> f64 {
        let denom = self.length_sq().sqrt() * other.length_sq().sqrt();
        let dot = if denom == 0.0 { 0.0 } else { (self.dot(other) / denom).clamp(-1.0, 1.0) };
        2.0 * dot.abs().acos()
    }
    pub fn slerp(&mut self, other: &Self, t: f64) -> &mut Self {
        if t == 0.0 {
            return self;
        }
        if t == 1.0 {
            *self = *other;
            return self;
        }
        let (x, y, z, w) = (self.x, self.y, self.z, self.w);
        let mut cos_half_theta = w * other.w + x * other.x + y * other.y + z * other.z;
        if cos_half_theta < 0.0 {
            self.w = -other.w;
            self.x = -other.x;
            self.y = -other.y;
            self.z = -other.z;
            cos_half_theta = -cos_half_theta;
        } else {
            *self = *other;
        }
        if cos_half_theta >= 1.0 {
            return self;
        }
        let sqr_sin_half_theta = 1.0 - cos_half_theta * cos_half_theta;
        if sqr_sin_half_theta <= f64::EPSILON {
            let s = 1.0 - t;
            self.w = s * w + t * self.w;
            self.x = s * x + t * self.x;
            self.y = s * y + t * self.y;
            self.z = s * z + t * self.z;
            self.normalize();
            return self;
        }
        let sin_half_theta = sqr_sin_half_theta.sqrt();
        let half_theta = sin_half_theta.atan2(cos_half_theta);
        let ratio_a = ((1.0 - t) * half_theta).sin() / sin_half_theta;
        let ratio_b = (t * half_theta).sin() / sin_half_theta;
        self.w = w * ratio_a + self.w * ratio_b;
        self.x = x * ratio_a + self.x * ratio_b;
        self.y = y * ratio_a + self.y * ratio_b;
        self.z = z * ratio_a + self.z * ratio_b;
        self
    }
}

/// Column-major 4×4 matrix, matching three.js `Matrix4.elements`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix4 {
    pub elements: [f64; 16],
}

impl Default for Matrix4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Matrix4 {
    pub const IDENTITY: Self =
        Self { elements: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0] };

    pub fn identity() -> Self {
        Self::IDENTITY
    }
    pub fn make_translation(x: f64, y: f64, z: f64) -> Self {
        let mut m = Self::IDENTITY;
        m.elements[12] = x;
        m.elements[13] = y;
        m.elements[14] = z;
        m
    }
    pub fn make_scale(x: f64, y: f64, z: f64) -> Self {
        let mut m = Self::IDENTITY;
        m.elements[0] = x;
        m.elements[5] = y;
        m.elements[10] = z;
        m
    }
    pub fn make_rotation_x(theta: f64) -> Self {
        let c = theta.cos();
        let s = theta.sin();
        let mut m = Self::IDENTITY;
        m.elements[5] = c;
        m.elements[6] = s;
        m.elements[9] = -s;
        m.elements[10] = c;
        m
    }
    pub fn make_rotation_y(theta: f64) -> Self {
        let c = theta.cos();
        let s = theta.sin();
        let mut m = Self::IDENTITY;
        m.elements[0] = c;
        m.elements[2] = -s;
        m.elements[8] = s;
        m.elements[10] = c;
        m
    }
    pub fn make_rotation_z(theta: f64) -> Self {
        let c = theta.cos();
        let s = theta.sin();
        let mut m = Self::IDENTITY;
        m.elements[0] = c;
        m.elements[1] = s;
        m.elements[4] = -s;
        m.elements[5] = c;
        m
    }
    pub fn make_basis(x: Vec3, y: Vec3, z: Vec3) -> Self {
        Self { elements: [x.x, x.y, x.z, 0.0, y.x, y.y, y.z, 0.0, z.x, z.y, z.z, 0.0, 0.0, 0.0, 0.0, 1.0] }
    }
    pub fn make_rotation_from_quaternion(q: &Quaternion) -> Self {
        let q = q.normalized();
        let x = q.x;
        let y = q.y;
        let z = q.z;
        let w = q.w;
        Self {
            elements: [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
                0.0,
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
                0.0,
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
            ],
        }
    }
    pub fn compose(position: Vec3, rotation: &Quaternion, scale: Vec3) -> Self {
        let mut m = Self::make_rotation_from_quaternion(rotation);
        let sx = scale.x;
        let sy = scale.y;
        let sz = scale.z;
        m.elements[0] *= sx;
        m.elements[1] *= sx;
        m.elements[2] *= sx;
        m.elements[4] *= sy;
        m.elements[5] *= sy;
        m.elements[6] *= sy;
        m.elements[8] *= sz;
        m.elements[9] *= sz;
        m.elements[10] *= sz;
        m.elements[12] = position.x;
        m.elements[13] = position.y;
        m.elements[14] = position.z;
        m
    }
    pub fn multiply_matrices(a: &Self, b: &Self) -> Self {
        let ae = &a.elements;
        let be = &b.elements;
        let mut out = [0.0; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = ae[row] * be[col * 4]
                    + ae[4 + row] * be[col * 4 + 1]
                    + ae[8 + row] * be[col * 4 + 2]
                    + ae[12 + row] * be[col * 4 + 3];
            }
        }
        Self { elements: out }
    }
    pub fn multiply(&mut self, b: &Self) -> &mut Self {
        *self = Self::multiply_matrices(self, b);
        self
    }
    pub fn premultiply(&mut self, a: &Self) -> &mut Self {
        *self = Self::multiply_matrices(a, self);
        self
    }
    pub fn invert(&mut self) -> Option<&mut Self> {
        let e = self.elements;
        let n11 = e[0];
        let n21 = e[1];
        let n31 = e[2];
        let n41 = e[3];
        let n12 = e[4];
        let n22 = e[5];
        let n32 = e[6];
        let n42 = e[7];
        let n13 = e[8];
        let n23 = e[9];
        let n33 = e[10];
        let n43 = e[11];
        let n14 = e[12];
        let n24 = e[13];
        let n34 = e[14];
        let n44 = e[15];
        let t11 =
            n23 * n34 * n42 - n24 * n33 * n42 + n24 * n32 * n43 - n22 * n34 * n43 - n23 * n32 * n44 + n22 * n33 * n44;
        let t12 =
            n14 * n33 * n42 - n13 * n34 * n42 - n14 * n32 * n43 + n12 * n34 * n43 + n13 * n32 * n44 - n12 * n33 * n44;
        let t13 =
            n13 * n24 * n42 - n14 * n23 * n42 + n14 * n22 * n43 - n12 * n24 * n43 - n13 * n22 * n44 + n12 * n23 * n44;
        let t14 =
            n14 * n23 * n32 - n13 * n24 * n32 - n14 * n22 * n33 + n12 * n24 * n33 + n13 * n22 * n34 - n12 * n23 * n34;
        let det = n11 * t11 + n21 * t12 + n31 * t13 + n41 * t14;
        if det == 0.0 {
            return None;
        }
        let det_inv = 1.0 / det;
        self.elements = [
            t11 * det_inv,
            (n24 * n33 * n41 - n23 * n34 * n41 - n24 * n31 * n43 + n21 * n34 * n43 + n23 * n31 * n44 - n21 * n33 * n44)
                * det_inv,
            (n22 * n34 * n41 - n24 * n32 * n41 + n24 * n31 * n42 - n21 * n34 * n42 - n22 * n31 * n44 + n21 * n32 * n44)
                * det_inv,
            (n23 * n32 * n41 - n22 * n33 * n41 - n23 * n31 * n42 + n21 * n33 * n42 + n22 * n31 * n43 - n21 * n32 * n43)
                * det_inv,
            t12 * det_inv,
            (n13 * n34 * n41 - n14 * n33 * n41 + n14 * n31 * n43 - n11 * n34 * n43 - n13 * n31 * n44 + n11 * n33 * n44)
                * det_inv,
            (n14 * n32 * n41 - n12 * n34 * n41 - n14 * n31 * n42 + n11 * n34 * n42 + n12 * n31 * n44 - n11 * n32 * n44)
                * det_inv,
            (n12 * n33 * n41 - n13 * n32 * n41 + n13 * n31 * n42 - n11 * n33 * n42 - n12 * n31 * n43 + n11 * n32 * n43)
                * det_inv,
            t13 * det_inv,
            (n14 * n23 * n41 - n13 * n24 * n41 - n14 * n21 * n43 + n11 * n24 * n43 + n13 * n21 * n44 - n11 * n23 * n44)
                * det_inv,
            (n12 * n24 * n41 - n14 * n22 * n41 + n14 * n21 * n42 - n11 * n24 * n42 - n12 * n21 * n44 + n11 * n22 * n44)
                * det_inv,
            (n13 * n22 * n41 - n12 * n23 * n41 - n13 * n21 * n42 + n11 * n23 * n42 + n12 * n21 * n43 - n11 * n22 * n43)
                * det_inv,
            t14 * det_inv,
            (n13 * n24 * n31 - n14 * n23 * n31 + n14 * n21 * n33 - n11 * n24 * n33 - n13 * n21 * n34 + n11 * n23 * n34)
                * det_inv,
            (n14 * n22 * n31 - n12 * n24 * n31 - n14 * n21 * n32 + n11 * n24 * n32 + n12 * n21 * n34 - n11 * n22 * n34)
                * det_inv,
            (n12 * n23 * n31 - n13 * n22 * n31 + n13 * n21 * n32 - n11 * n23 * n32 - n12 * n21 * n33 + n11 * n22 * n33)
                * det_inv,
        ];
        Some(self)
    }
    pub fn inverted(&self) -> Self {
        let mut out = *self;
        let _ignored = out.invert();
        out
    }
    pub fn extract_rotation(&mut self) -> &mut Self {
        let e = self.elements;
        let mut x = Vec3::new(e[0], e[1], e[2]).normalized();
        let mut y = Vec3::new(e[4], e[5], e[6]).normalized();
        let mut z = Vec3::new(e[8], e[9], e[10]).normalized();
        let scale = Vec3::new(
            1.0 / Vec3::new(e[0], e[1], e[2]).length(),
            1.0 / Vec3::new(e[4], e[5], e[6]).length(),
            1.0 / Vec3::new(e[8], e[9], e[10]).length(),
        );
        let _ignored = scale;
        x = x.normalized();
        y = y.normalized();
        z = z.normalized();
        *self = Self { elements: [x.x, x.y, x.z, 0.0, y.x, y.y, y.z, 0.0, z.x, z.y, z.z, 0.0, 0.0, 0.0, 0.0, 1.0] };
        self
    }
    pub fn apply_to_vec3<'a>(&self, v: &'a mut Vec3) -> &'a mut Vec3 {
        let e = &self.elements;
        let x = v.x;
        let y = v.y;
        let z = v.z;
        let w = 1.0 / (e[3] * x + e[7] * y + e[11] * z + e[15]);
        v.x = (e[0] * x + e[4] * y + e[8] * z + e[12]) * w;
        v.y = (e[1] * x + e[5] * y + e[9] * z + e[13]) * w;
        v.z = (e[2] * x + e[6] * y + e[10] * z + e[14]) * w;
        v
    }
    pub fn applied_to_vec3(&self, v: Vec3) -> Vec3 {
        let mut out = v;
        self.apply_to_vec3(&mut out);
        out
    }
    pub fn transform_direction<'a>(&self, v: &'a mut Vec3) -> &'a mut Vec3 {
        let e = &self.elements;
        let x = v.x;
        let y = v.y;
        let z = v.z;
        v.x = e[0] * x + e[4] * y + e[8] * z;
        v.y = e[1] * x + e[5] * y + e[9] * z;
        v.z = e[2] * x + e[6] * y + e[10] * z;
        v.normalize();
        v
    }
    pub fn transformed_direction(&self, v: Vec3) -> Vec3 {
        let mut out = v;
        self.transform_direction(&mut out);
        out
    }
    pub fn make_rotation_z_copy(theta: f64) -> Self {
        Self::make_rotation_z(theta)
    }
    pub fn from_array(elements: [f64; 16]) -> Self {
        Self { elements }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Box3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for Box3 {
    fn default() -> Self {
        Self::make_empty()
    }
}

impl Box3 {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }
    pub fn make_empty() -> Self {
        Self {
            min: Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY),
            max: Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.max.x < self.min.x || self.max.y < self.min.y || self.max.z < self.min.z
    }
    pub fn set_from_point(&mut self, point: Vec3) {
        self.min = point;
        self.max = point;
    }
    pub fn expand_by_point(&mut self, point: Vec3) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.min.z = self.min.z.min(point.z);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
        self.max.z = self.max.z.max(point.z);
    }
    pub fn union(&mut self, other: &Self) -> &mut Self {
        if other.is_empty() {
            return self;
        }
        if self.is_empty() {
            *self = *other;
            return self;
        }
        self.min.x = self.min.x.min(other.min.x);
        self.min.y = self.min.y.min(other.min.y);
        self.min.z = self.min.z.min(other.min.z);
        self.max.x = self.max.x.max(other.max.x);
        self.max.y = self.max.y.max(other.max.y);
        self.max.z = self.max.z.max(other.max.z);
        self
    }
    pub fn get_center(&self) -> Vec3 {
        if self.is_empty() {
            return Vec3::ZERO;
        }
        Vec3::new((self.min.x + self.max.x) / 2.0, (self.min.y + self.max.y) / 2.0, (self.min.z + self.max.z) / 2.0)
    }
    pub fn get_size(&self) -> Vec3 {
        if self.is_empty() {
            return Vec3::ZERO;
        }
        self.max - self.min
    }
    pub fn apply_matrix4(&mut self, matrix: &Matrix4) -> &mut Self {
        if self.is_empty() {
            return self;
        }
        let min = self.min;
        let max = self.max;
        let corners = [
            Vec3::new(min.x, min.y, min.z),
            Vec3::new(min.x, min.y, max.z),
            Vec3::new(min.x, max.y, min.z),
            Vec3::new(min.x, max.y, max.z),
            Vec3::new(max.x, min.y, min.z),
            Vec3::new(max.x, min.y, max.z),
            Vec3::new(max.x, max.y, min.z),
            Vec3::new(max.x, max.y, max.z),
        ];
        let first = matrix.applied_to_vec3(corners[0]);
        self.min = first;
        self.max = first;
        for corner in &corners[1..] {
            let transformed = matrix.applied_to_vec3(*corner);
            self.expand_by_point(transformed);
        }
        self
    }
    pub fn transformed(self, matrix: &Matrix4) -> Self {
        let mut out = self;
        out.apply_matrix4(matrix);
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane {
    pub normal: Vec3,
    pub constant: f64,
}

impl Plane {
    pub fn new(normal: Vec3, constant: f64) -> Self {
        Self { normal, constant }
    }
    pub fn from_normal_and_coplanar_point(normal: Vec3, point: Vec3) -> Self {
        let n = normal.normalized();
        Self { normal: n, constant: -n.dot(point) }
    }
    pub fn distance_to_point(&self, point: Vec3) -> f64 {
        self.normal.dot(point) + self.constant
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    pub fn new(origin: Vec3, direction: Vec3) -> Self {
        Self { origin, direction }
    }
    pub fn at(&self, t: f64) -> Vec3 {
        self.origin + self.direction * t
    }
    pub fn apply_matrix4(&mut self, matrix: &Matrix4) -> &mut Self {
        self.origin = matrix.applied_to_vec3(self.origin);
        self.direction = matrix.transformed_direction(self.direction);
        self
    }
    pub fn intersect_plane(&self, plane: &Plane) -> Option<Vec3> {
        let denom = plane.normal.dot(self.direction);
        if denom.abs() < 1e-12 {
            return None;
        }
        let t = -(self.origin.dot(plane.normal) + plane.constant) / denom;
        if t < 0.0 {
            return None;
        }
        Some(self.at(t))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
}

impl Triangle {
    pub fn new(a: Vec3, b: Vec3, c: Vec3) -> Self {
        Self { a, b, c }
    }
    pub fn get_barycoord(&self, point: Vec3) -> Option<Vec3> {
        let v0 = self.c - self.a;
        let v1 = self.b - self.a;
        let v2 = point - self.a;
        let dot00 = v0.dot(v0);
        let dot01 = v0.dot(v1);
        let dot02 = v0.dot(v2);
        let dot11 = v1.dot(v1);
        let dot12 = v1.dot(v2);
        let denom = dot00 * dot11 - dot01 * dot01;
        if denom == 0.0 {
            return None;
        }
        let inv_denom = 1.0 / denom;
        let u = (dot11 * dot02 - dot01 * dot12) * inv_denom;
        let v = (dot00 * dot12 - dot01 * dot02) * inv_denom;
        Some(Vec3::new(1.0 - u - v, v, u))
    }
    pub fn get_plane(&self) -> Plane {
        let normal = (self.b - self.a).cross(self.c - self.a).normalized();
        Plane::from_normal_and_coplanar_point(normal, self.a)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PerspectiveCamera {
    pub fov: f64,
    pub aspect: f64,
    pub near: f64,
    pub far: f64,
    pub position: Vec3,
    pub quaternion: Quaternion,
    pub matrix_world: Matrix4,
    pub matrix_world_inverse: Matrix4,
}

impl PerspectiveCamera {
    pub fn new(fov: f64, aspect: f64, near: f64, far: f64) -> Self {
        Self {
            fov,
            aspect,
            near,
            far,
            position: Vec3::ZERO,
            quaternion: Quaternion::IDENTITY,
            matrix_world: Matrix4::IDENTITY,
            matrix_world_inverse: Matrix4::IDENTITY,
        }
    }
    pub fn update_matrix_world(&mut self) {
        self.matrix_world = Matrix4::compose(self.position, &self.quaternion, Vec3::ONE);
        self.matrix_world_inverse = self.matrix_world.inverted();
    }
    pub fn look_at(&mut self, target: Vec3) {
        let eye = self.position;
        let z = (eye - target).normalized();
        if z.length_sq() == 0.0 {
            self.quaternion = Quaternion::IDENTITY;
        } else {
            let up = Vec3::new(0.0, 1.0, 0.0);
            let mut x = up.cross(z).normalized();
            if x.length_sq() == 0.0 {
                x = Vec3::new(1.0, 0.0, 0.0);
            }
            let y = z.cross(x).normalized();
            let basis = Matrix4::make_basis(x, y, z);
            self.quaternion = Quaternion::from_rotation_matrix(&basis);
        }
        self.update_matrix_world();
    }
    pub fn update_projection_matrix(&mut self) {}
    pub fn ray_from_ndc(&self, x: f64, y: f64) -> Ray {
        let tan_half = (self.fov.to_radians() / 2.0).tan();
        let dir_camera = Vec3::new(x * self.aspect * tan_half, y * tan_half, -1.0).normalized();
        let dir = dir_camera.apply_quaternion_copy(&self.quaternion).normalized();
        Ray::new(self.position, dir)
    }
    pub fn project(&self, point: Vec3) -> Vec3 {
        let view = self.matrix_world_inverse.applied_to_vec3(point);
        let f = 1.0 / (self.fov.to_radians() / 2.0).tan();
        let depth = -view.z;
        if depth == 0.0 {
            return Vec3::ZERO;
        }
        let x = (f / self.aspect) * view.x / depth;
        let y = f * view.y / depth;
        // three.js' perspective matrix: -1 at the near plane, 1 at the far one.
        let z = ((self.far + self.near) - 2.0 * self.far * self.near / depth) / (self.far - self.near);
        Vec3::new(x, y, z)
    }
    pub fn clone_camera(&self) -> Self {
        self.clone()
    }
}

pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}
