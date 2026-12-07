//! The vector helpers the ride controllers use (Minecraft's Vec3 and Mth, MoLang's lerp, vanilla SmoothDouble) and
//! Cobblemon's OrientationController: a JOML Matrix3f the air and water rides turn with yaw, pitch and roll.

pub type V3 = [f64; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
pub fn hdist(a: V3) -> f64 {
    (a[0] * a[0] + a[2] * a[2]).sqrt()
}
/// Vec3.normalize: zero below 1e-5.
pub fn norm(a: V3) -> V3 {
    let d = len(a);
    if d < 1.0e-5 { [0.0; 3] } else { scale(a, 1.0 / d) }
}
/// Vec3.yRot(radians), with Mth's float sin and cos.
pub fn yrot(a: V3, angle: f32) -> V3 {
    let (f, g) = (angle.cos() as f64, angle.sin() as f64);
    [a[0] * f + a[2] * g, a[1], a[2] * f - a[0] * g]
}
/// MoLangMath.lerp(start, end, t).
pub fn lerp(start: f64, end: f64, t: f64) -> f64 {
    start + (end - start) * t
}
/// Kotlin's and Java's sign: 0 for 0 (Rust's signum gives 1).
pub fn sgn(x: f64) -> f64 {
    if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }
}
pub fn sgnf(x: f32) -> f32 {
    sgn(x as f64) as f32
}
/// Mth.wrapDegrees.
pub fn wrap(d: f32) -> f32 {
    let mut f = d % 360.0;
    if f >= 180.0 {
        f -= 360.0;
    }
    if f < -180.0 {
        f += 360.0;
    }
    f
}
/// RidingBehaviour.scaleToRange.
pub fn scale_to_range(x: f64, min: f64, max: f64) -> f64 {
    if max - min < 0.01 { 0.0 } else { ((x - min) / (max - min)).clamp(0.0, 1.0) }
}
/// BirdBehaviour's Float.angleDifference.
pub fn angle_difference(this: f32, other: f32) -> f32 {
    let mut diff = other - this;
    while diff <= -180.0 {
        diff += 360.0;
    }
    while diff > 180.0 {
        diff -= 360.0;
    }
    diff
}

/// net.minecraft.util.SmoothDouble.
#[derive(Default, Clone, Copy, Debug)]
pub struct Smooth {
    target: f64,
    remaining: f64,
    last: f64,
}

impl Smooth {
    pub fn get(&mut self, d: f64, e: f64) -> f64 {
        self.target += d;
        let mut f = self.target - self.remaining;
        let g = self.last + 0.5 * (f - self.last);
        let h = sgn(f);
        if h * f > h * self.last {
            f = g;
        }
        self.last = g;
        self.remaining += f * e;
        f * e
    }
    pub fn reset(&mut self) {
        *self = Smooth::default();
    }
}

// ---- OrientationController -------------------------------------------------------------------------------------

type F3 = [f32; 3];
/// Row-major: m[row][col].
pub type M3 = [[f32; 3]; 3];
const I3: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
const FORWARDS: F3 = [0.0, 0.0, -1.0];
const UP: F3 = [0.0, 1.0, 0.0];
const LEFT: F3 = [-1.0, 0.0, 0.0];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}
pub fn tr(m: &M3, v: F3) -> F3 {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}
fn rot_x(a: f32) -> M3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}
fn rot_y(a: f32) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}
fn rot_z(a: f32) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}
/// Quaternionf.fromAxisAngleRad as a matrix (Rodrigues), the axis normalized.
fn axis_angle(n: F3, a: f32) -> M3 {
    let (s, c) = a.sin_cos();
    let t = 1.0 - c;
    let [x, y, z] = n;
    [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ]
}
fn cross(a: F3, b: F3) -> F3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dotf(a: F3, b: F3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
/// JOML Vector3f.angleSigned(v, n).
fn angle_signed(a: F3, v: F3, n: F3) -> f32 {
    dotf(cross(a, v), n).atan2(dotf(a, v))
}

/// OrientationController of the ridden Pokémon. `yaw`/`pitch` are the entity's yRot/xRot, which every orientation
/// change writes (updateOrientation).
#[derive(Clone, Debug, Default)]
pub struct Orient {
    pub active: bool,
    pub m: Option<M3>,
    pub yaw: f32,
    pub pitch: f32,
}

impl Orient {
    /// updateOrientation's prelude: false while inactive; the first use starts from the entity's own rotation.
    fn ready(&mut self) -> bool {
        if !self.active {
            return false;
        }
        if self.m.is_none() {
            self.m = Some(I3);
            let (y, p) = (self.yaw, self.pitch);
            self.post(rot_y(-(y - 180.0).to_radians()));
            self.post(rot_x(-p.to_radians()));
            self.post(rot_z(0.0));
        }
        true
    }
    fn set(&mut self, m: M3) {
        self.m = Some(m);
        self.yaw = self.get_yaw();
        self.pitch = self.get_pitch();
    }
    fn post(&mut self, r: M3) {
        let m = mul(&self.m.unwrap_or(I3), &r);
        self.set(m);
    }
    fn pre(&mut self, r: M3) {
        let m = mul(&r, &self.m.unwrap_or(I3));
        self.set(m);
    }
    pub fn reset(&mut self) {
        self.m = None;
        self.active = false;
    }
    pub fn rotate_yaw(&mut self, d: f32) {
        if self.ready() {
            self.post(rot_y(-d.to_radians()));
        }
    }
    pub fn rotate_pitch(&mut self, d: f32) {
        if self.ready() {
            self.post(rot_x(-d.to_radians()));
        }
    }
    pub fn rotate_roll(&mut self, d: f32) {
        if self.ready() {
            self.post(rot_z(-d.to_radians()));
        }
    }
    pub fn rotate(&mut self, yaw: f32, pitch: f32, roll: f32) {
        self.rotate_yaw(yaw);
        self.rotate_pitch(pitch);
        self.rotate_roll(roll);
    }
    pub fn apply_global_yaw(&mut self, d: f32) {
        if self.ready() {
            self.pre(rot_y(-d.to_radians()));
        }
    }
    pub fn apply_global_pitch(&mut self, d: f32) {
        if !self.ready() {
            return;
        }
        let (up, fwd) = (self.up(), self.forward());
        let horz_left = cross([0.0, -sgnf(up[1]).abs(), 0.0], fwd);
        let axis = if dotf(horz_left, horz_left) < 0.01 { self.left() } else { horz_left };
        let l = dotf(axis, axis).sqrt();
        self.pre(axis_angle([axis[0] / l, axis[1] / l, axis[2] / l], -d.to_radians()));
    }
    pub fn forward(&self) -> F3 {
        self.m.map_or(FORWARDS, |m| tr(&m, FORWARDS))
    }
    pub fn left(&self) -> F3 {
        self.m.map_or(LEFT, |m| tr(&m, LEFT))
    }
    pub fn up(&self) -> F3 {
        self.m.map_or(UP, |m| tr(&m, UP))
    }
    fn get_yaw(&self) -> f32 {
        wrap(-angle_signed(FORWARDS, self.forward(), UP).to_degrees() + 180.0)
    }
    fn get_pitch(&self) -> f32 {
        wrap(-self.forward()[1].clamp(-1.0, 1.0).asin().to_degrees())
    }
    pub fn roll(&self) -> f32 {
        wrap(-angle_signed(self.up(), UP, self.forward()).to_degrees())
    }
    /// `Vector3f(local).mul(orientation)`: the matrix applied to a ride-space vector.
    pub fn apply(&self, v: V3) -> Option<V3> {
        let r = tr(&self.m?, [v[0] as f32, v[1] as f32, v[2] as f32]);
        Some([r[0] as f64, r[1] as f64, r[2] as f64])
    }
}

// ---- quaternions: the render orientation (OrientationController.getRenderOrientation, SpringUtils) and the camera --

/// JOML Quaternionf as [x, y, z, w].
pub type Q = [f32; 4];
pub const QI: Q = [0.0, 0.0, 0.0, 1.0];

/// Quaternionf.setFromNormalized of a rotation matrix.
pub fn quat(m: &M3) -> Q {
    let t = m[0][0] + m[1][1] + m[2][2];
    let q = if t >= 0.0 {
        let s = (t + 1.0).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s, 0.25 * s]
    } else if m[0][0] >= m[1][1] && m[0][0] >= m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s, (m[2][1] - m[1][2]) / s]
    } else if m[1][1] >= m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [(m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s, (m[0][2] - m[2][0]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [(m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s, (m[1][0] - m[0][1]) / s]
    };
    qnorm(q)
}
fn qnorm(q: Q) -> Q {
    let l = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    if l < 1e-12 { QI } else { q.map(|c| c / l) }
}
pub fn qmul(a: Q, b: Q) -> Q {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
fn qdot(a: Q, b: Q) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}
/// The quaternion applied to a vector.
pub fn qrot(q: Q, v: V3) -> V3 {
    let p = qmul(qmul(q, [v[0] as f32, v[1] as f32, v[2] as f32, 0.0]), [-q[0], -q[1], -q[2], q[3]]);
    [p[0] as f64, p[1] as f64, p[2] as f64]
}
/// Quaternionf.rotationYXZ (radians).
pub fn qyxz(y: f32, x: f32, z: f32) -> Q {
    let h = |a: f32| ((a / 2.0).sin(), (a / 2.0).cos());
    let ((sy, cy), (sx, cx), (sz, cz)) = (h(y), h(x), h(z));
    qmul(qmul([0.0, sy, 0.0, cy], [sx, 0.0, 0.0, cx]), [0.0, 0.0, sz, cz])
}
/// Quaternionf.getEulerAnglesYXZ: [x, y, z] radians.
pub fn euler_yxz(q: Q) -> [f32; 3] {
    let [x, y, z, w] = q;
    [
        (-2.0 * (y * z - w * x)).clamp(-1.0, 1.0).asin(),
        (x * z + y * w).atan2(0.5 - y * y - x * x),
        (y * x + w * z).atan2(0.5 - x * x - z * z),
    ]
}
/// Quaternionf.slerp.
pub fn slerp(a: Q, b: Q, t: f32) -> Q {
    let cos = qdot(a, b);
    let abs = cos.abs();
    let (s0, s1) = if 1.0 - abs > 1e-6 {
        let sin2 = 1.0 - abs * abs;
        let ang = sin2.sqrt().atan2(abs);
        let inv = 1.0 / sin2.sqrt();
        (((1.0 - t) * ang).sin() * inv, (t * ang).sin() * inv)
    } else {
        (1.0 - t, t)
    };
    let s1 = if cos >= 0.0 { s1 } else { -s1 };
    qnorm([0, 1, 2, 3].map(|i| s0 * a[i] + s1 * b[i]))
}
/// The rotation as a unit axis and an angle in degrees, for `rotate_about`.
pub fn axis_angle_deg(q: Q) -> ([f32; 3], f32) {
    let s = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    if s < 1e-7 {
        return ([0.0, 1.0, 0.0], 0.0);
    }
    ([q[0] / s, q[1] / s, q[2] / s], 2.0 * s.atan2(q[3]).to_degrees())
}

/// SpringUtils.QuatSpring: the smoothed render orientation and its angular velocity.
#[derive(Clone, Copy, Debug)]
pub struct QSpring {
    pub q: Q,
    pub vel: F3,
}

/// SpringUtils.simpleSpringDamperQuat.
pub fn spring(s: &mut QSpring, goal: Q, halflife: f32, dt: f32) {
    let neg_exp = |x: f32| 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let y = 4.0 * 0.693_147_2 / (halflife + 1e-5) / 2.0;
    let goal = if qdot(s.q, goal) < 0.0 { goal.map(|c| -c) } else { goal };
    // toScaledAngleAxis(q * conj(goal))
    let d = qmul(s.q, [-goal[0], -goal[1], -goal[2], goal[3]]);
    let sin = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let k = if sin < 1e-7 { 2.0 } else { 2.0 * sin.atan2(d[3]) / sin };
    let j0 = [d[0] * k, d[1] * k, d[2] * k];
    let j1 = [0, 1, 2].map(|i| s.vel[i] + j0[i] * y);
    let e = neg_exp(y * dt);
    let v = [0, 1, 2].map(|i| (j0[i] + j1[i] * dt) * e);
    // fromScaledAngleAxis(v) * goal
    let a = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let r = if a < 1e-7 {
        QI
    } else {
        let sh = (a / 2.0).sin() / a;
        [v[0] * sh, v[1] * sh, v[2] * sh, (a / 2.0).cos()]
    };
    s.q = qnorm(qmul(r, goal));
    s.vel = [0, 1, 2].map(|i| (s.vel[i] - j1[i] * y * dt) * e);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn orientation_starts_from_entity_rotation() {
        let mut o = Orient { active: true, yaw: 30.0, pitch: 20.0, ..Default::default() };
        o.rotate_yaw(0.0);
        assert!(close(o.yaw, 30.0) && close(o.pitch, 20.0) && close(o.roll(), 0.0), "{o:?}");
        // the forward vector is Minecraft's look vector for that yaw and pitch
        let f = o.forward();
        let (y, p) = (30f32.to_radians(), 20f32.to_radians());
        assert!(close(f[0], -y.sin() * p.cos()) && close(f[1], -p.sin()) && close(f[2], y.cos() * p.cos()), "{f:?}");
    }

    #[test]
    fn orientation_turns() {
        let mut o = Orient { active: true, ..Default::default() };
        o.apply_global_yaw(10.0);
        assert!(close(o.yaw, 10.0), "{}", o.yaw);
        o.rotate_roll(15.0);
        assert!(close(o.roll(), 15.0) && close(o.yaw, 10.0), "{o:?}");
        o.rotate_roll(-15.0);
        o.apply_global_pitch(25.0);
        assert!(close(o.pitch, 25.0) && close(o.yaw, 10.0), "{o:?}");
        let mut off = Orient::default();
        off.rotate_yaw(10.0);
        assert!(off.m.is_none() && off.yaw == 0.0);
    }

    #[test]
    fn quaternions() {
        let mut o = Orient { active: true, yaw: 30.0, pitch: 20.0, ..Default::default() };
        o.rotate_roll(40.0);
        let q = quat(&o.m.unwrap());
        // the quaternion turns vectors as the matrix does
        let (a, b) = (qrot(q, [0.0, 0.0, -1.0]), o.forward());
        assert!((0..3).all(|i| (a[i] as f32 - b[i]).abs() < 1e-4), "{a:?} {b:?}");
        // rotationYXZ and getEulerAnglesYXZ round trip, upside down too
        let e = euler_yxz(qyxz(2.5, 0.4, -2.9));
        assert!(close(e[0], 0.4) && close(e[1], 2.5) && close(e[2], -2.9), "{e:?}");
        // the orientation starts as rotationYXZ(pi - yaw, -pitch, -roll)
        let s = euler_yxz(q).map(f32::to_degrees);
        assert!(close(s[1], 150.0) && close(s[0], -20.0) && close(s[2], -40.0), "{s:?}");
        assert!(close(slerp(QI, q, 1.0)[3], q[3]) && slerp(QI, q, 0.0) == QI);
        let (ax, ang) = axis_angle_deg(qyxz(0.5, 0.0, 0.0));
        assert!(close(ax[1], 1.0) && close(ang, 0.5f32.to_degrees()));
        // the spring closes on its goal and settles there
        let mut sp = QSpring { q: QI, vel: [0.0; 3] };
        spring(&mut sp, q, 0.15, 0.05);
        assert!(qdot(sp.q, q).abs() < 0.9999);
        for _ in 0..60 {
            spring(&mut sp, q, 0.15, 0.05);
        }
        assert!(qdot(sp.q, q).abs() > 0.9999, "{sp:?}");
    }

    #[test]
    fn helpers() {
        assert_eq!(wrap(190.0), -170.0);
        assert_eq!(wrap(-190.0), 170.0);
        assert_eq!(sgn(0.0), 0.0);
        assert_eq!(norm([0.0, 0.0, 1e-7]), [0.0; 3]);
        let r = yrot([0.0, 0.0, 1.0], std::f32::consts::FRAC_PI_2);
        assert!((r[0] - 1.0).abs() < 1e-6 && r[2].abs() < 1e-6, "{r:?}");
        let mut s = Smooth::default();
        let total: f64 = (0..200).map(|_| s.get(if s.target == 0.0 { 1.0 } else { 0.0 }, 0.1)).sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
    }
}
