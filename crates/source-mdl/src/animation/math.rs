//! Ports of the `mathlib_base.cpp` quaternion helpers bone setup leans on, sign quirks included

use crate::{Mat3x4, Quat, Vec3};

pub(crate) const IDENTITY_QUAT: Quat = [0.0, 0.0, 0.0, 1.0];
pub(crate) const IDENTITY: Mat3x4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn dot(p: Quat, q: Quat) -> f32 {
    p[0] * q[0] + p[1] * q[1] + p[2] * q[2] + p[3] * q[3]
}

fn normalize(q: Quat) -> Quat {
    let radius = dot(q, q);
    if radius == 0.0 {
        return q;
    }

    let inverse = 1.0 / radius.sqrt();
    q.map(|value| value * inverse)
}

/// `QuaternionAlign`: `q` or `-q`, whichever sits closer to `p`
fn align(p: Quat, q: Quat) -> Quat {
    let (mut a, mut b) = (0.0, 0.0);
    for i in 0..4 {
        a += (p[i] - q[i]) * (p[i] - q[i]);
        b += (p[i] + q[i]) * (p[i] + q[i]);
    }

    if a > b { q.map(|value| -value) } else { q }
}

/// `QuaternionBlend`: normalized lerp after aligning, 0 gives `p` and 1 gives `q`
pub(crate) fn blend(p: Quat, q: Quat, t: f32) -> Quat {
    let q = align(p, q);
    normalize([0, 1, 2, 3].map(|i| (1.0 - t) * p[i] + t * q[i]))
}

/// `QuaternionSlerp`
pub(crate) fn slerp(p: Quat, q: Quat, t: f32) -> Quat {
    let q = align(p, q);
    let cosom = dot(p, q);

    if 1.0 + cosom > 0.000_001 {
        let (sclp, sclq) = if 1.0 - cosom > 0.000_001 {
            let omega = cosom.acos();
            let sinom = omega.sin();
            (((1.0 - t) * omega).sin() / sinom, (t * omega).sin() / sinom)
        } else {
            (1.0 - t, t)
        };
        
        return [0, 1, 2, 3].map(|i| sclp * p[i] + sclq * q[i]);
    }

    // Opposite quaternions, go around through a perpendicular one. w stays the perpendicular's on purpose, that's what mathlib does
    let perpendicular = [-q[1], q[0], -q[3], q[2]];
    let sclp = ((1.0 - t) * std::f32::consts::FRAC_PI_2).sin();
    let sclq = (t * std::f32::consts::FRAC_PI_2).sin();
    [
        sclp * p[0] + sclq * perpendicular[0],
        sclp * p[1] + sclq * perpendicular[1],
        sclp * p[2] + sclq * perpendicular[2],
        perpendicular[3],
    ]
}

/// `QuaternionScale`: the same axis, `t` times the angle
fn scale(p: Quat, t: f32) -> Quat {
    let sinom = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().min(1.0);
    let sinsom = (sinom.asin() * t).sin();
    let factor = sinsom / (sinom + f32::EPSILON);
    let w = (1.0 - sinsom * sinsom).max(0.0).sqrt();
    [p[0] * factor, p[1] * factor, p[2] * factor, if p[3] < 0.0 { -w } else { w }]
}

/// `QuaternionMult`, which also aligns `q` to `p` first
fn mult(p: Quat, q: Quat) -> Quat {
    let q = align(p, q);
    [
        p[0] * q[3] + p[1] * q[2] - p[2] * q[1] + p[3] * q[0],
        -p[0] * q[2] + p[1] * q[3] + p[2] * q[0] + p[3] * q[1],
        p[0] * q[1] - p[1] * q[0] + p[2] * q[3] + p[3] * q[2],
        -p[0] * q[0] - p[1] * q[1] - p[2] * q[2] + p[3] * q[3],
    ]
}

/// `QuaternionSM`: `(s * p) * q`, a delta layered before the base rotation
pub(crate) fn scale_then_multiply(s: f32, p: Quat, q: Quat) -> Quat {
    normalize(mult(scale(p, s), q))
}

/// `QuaternionMA`: `p * (s * q)`, a delta layered after the base rotation
pub(crate) fn multiply_scaled(p: Quat, s: f32, q: Quat) -> Quat {
    normalize(mult(p, scale(q, s)))
}

/// `QuaternionIdentityBlend`: `t` of the way from `p` to no rotation
pub(crate) fn identity_blend(p: Quat, t: f32) -> Quat {
    let sclp = 1.0 - t;
    let w = if p[3] < 0.0 { p[3] * sclp - t } else { p[3] * sclp + t };
    normalize([p[0] * sclp, p[1] * sclp, p[2] * sclp, w])
}

/// Source's `AngleQuaternion` for a `RadianEuler`: roll about X, then pitch, then yaw
pub(crate) fn euler_to_quat(angles: Vec3) -> Quat {
    let (sr, cr) = (angles[0] * 0.5).sin_cos();
    let (sp, cp) = (angles[1] * 0.5).sin_cos();
    let (sy, cy) = (angles[2] * 0.5).sin_cos();
    [
        sr * cp * cy - cr * sp * sy,
        cr * sp * cy + sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
        cr * cp * cy + sr * sp * sy,
    ]
}

pub(crate) fn lerp(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    [0, 1, 2].map(|i| a[i] * (1.0 - t) + b[i] * t)
}

/// `QuaternionMatrix`
pub(crate) fn compose(quat: Quat, position: Vec3) -> Mat3x4 {
    let [x, y, z, w] = quat;
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w), position[0]],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w), position[1]],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y), position[2]],
    ]
}

pub(crate) fn concat(outer: Mat3x4, inner: Mat3x4) -> Mat3x4 {
    let mut out = [[0.0f32; 4]; 3];
    for row in 0..3 {
        for column in 0..3 {
            out[row][column] = (0..3)
                .map(|k| outer[row][k] * inner[k][column])
                .sum();
        }
        out[row][3] = (0..3)
            .map(|k| outer[row][k] * inner[k][3])
            .sum::<f32>()
            + outer[row][3];
    }
    out
}
