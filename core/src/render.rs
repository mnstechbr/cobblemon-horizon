//! Draws every Pokémon with Cobblemon's own Bedrock assets, read at each client resource reload from
//! assets/<ns>/bedrock/pokemon/. The server publishes each Pokémon entity's aspects (shiny, gender, forms),
//! level and owner in a synced attachment; the resolver variations those aspects fit pick the model, texture,
//! layers and poser (VaryingModelRepository); the poser's poses, transitions, quirks and procedural
//! animations move it (PosableModel / JsonPose); renderNameTag draws its name and level when looked at.

use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use mod_api::{
    AttachmentCodec, AttachmentType, BlockEntityDrawContext, ClientHost, ClientReloadContext, ClientReloadListener, Compound,
    CrosshairTarget, EntityRenderState, EntityRenderer, Holder, LivingRenderState, ModelPart, ModelPolygon, ModelVertex,
    PartPose, Pose as EntityPose, ReloadApply, ReloadResourceError, ServerHost, Tag, Text,
};
use serde_json::Value;

use crate::molang::{self, Expr};

mod gui_frames_data;
mod lighting;

// ---- model: Bedrock geometry -> ModelPart (TexturedModel.createWithUvOverride) ----

fn v3(v: &Value) -> [f32; 3] {
    let a = |i: usize| v.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    [a(0), a(1), a(2)]
}

fn pose(off: [f32; 3], rot_deg: [f32; 3]) -> PartPose {
    PartPose::offset_and_rotation(off[0], off[1], off[2], rot_deg[0].to_radians(), rot_deg[1].to_radians(), rot_deg[2].to_radians())
}

/// Vanilla `ModelPart.Cube`: a box-UV cuboid at `min` of `size`, grown by `inflate`.
fn cuboid(min: [f32; 3], size: [f32; 3], inflate: f32, uv: [f32; 2], mirror: bool, tex: [f32; 2]) -> Vec<ModelPolygon> {
    let (mut x0, y0, z0) = (min[0] - inflate, min[1] - inflate, min[2] - inflate);
    let (mut x1, y1, z1) = (min[0] + size[0] + inflate, min[1] + size[1] + inflate, min[2] + size[2] + inflate);
    if mirror {
        std::mem::swap(&mut x0, &mut x1);
    }
    let p = [
        [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
        [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ];
    let (w, h, d) = (size[0], size[1], size[2]);
    let (u, v) = (uv[0], uv[1]);
    let (j, k, l, m, n, o) = (u, u + d, u + d + w, u + d + w + w, u + d + w + d, u + d + w + d + w);
    let (pp, q, r) = (v, v + d, v + d + h);
    // (corners, u1, v1, u2, v2, normal), as ModelPart.Cube lists its six faces
    let faces: [([usize; 4], f32, f32, f32, f32, [f32; 3]); 6] = [
        ([5, 4, 0, 1], k, pp, l, q, [0.0, -1.0, 0.0]),
        ([2, 3, 7, 6], l, q, m, pp, [0.0, 1.0, 0.0]),
        ([0, 4, 7, 3], j, q, k, r, [-1.0, 0.0, 0.0]),
        ([1, 0, 3, 2], k, q, l, r, [0.0, 0.0, -1.0]),
        ([5, 1, 2, 6], l, q, n, r, [1.0, 0.0, 0.0]),
        ([4, 5, 6, 7], n, q, o, r, [0.0, 0.0, 1.0]),
    ];
    // A flat cube (no thickness once inflated) has two faces in one plane. Vanilla draws it with back faces
    // culled, so only one shows; this draw path shows both and they z-fight. Keep one face of the pair.
    let flat = [size[0] + 2.0 * inflate == 0.0, size[1] + 2.0 * inflate == 0.0, size[2] + 2.0 * inflate == 0.0];
    let dropped = |i: usize| (i == 4 && flat[0]) || (i == 1 && flat[1]) || (i == 5 && flat[2]);
    faces
        .iter()
        .enumerate()
        .filter(|(i, _)| !dropped(*i))
        .map(|(_, &(c, u1, v1, u2, v2, mut normal))| {
            let uvs = [(u2, v1), (u1, v1), (u1, v2), (u2, v2)];
            let mut vertices: [ModelVertex; 4] = std::array::from_fn(|i| ModelVertex::new(p[c[i]], uvs[i].0 / tex[0], uvs[i].1 / tex[1]));
            if mirror {
                vertices.reverse();
                normal[0] = -normal[0];
            }
            ModelPolygon::new(vertices, normal)
        })
        .collect()
}

struct Node {
    polys: Vec<ModelPolygon>,
    extra: Vec<(String, ModelPart)>,
    pose: PartPose,
    children: Vec<String>,
}

fn build(name: &str, nodes: &mut HashMap<String, Node>) -> Option<ModelPart> {
    let n = nodes.remove(name)?; // None also breaks a parent cycle
    let mut kids: Vec<(String, ModelPart)> = n.children.iter().filter_map(|c| Some((c.clone(), build(c, nodes)?))).collect();
    kids.extend(n.extra);
    Some(ModelPart::new(n.polys, kids, n.pose))
}

pub(crate) type Paths = HashMap<String, Vec<String>>;

/// The model under an unnamed top part at the feet, and where each bone sits in it (names from the top down).
pub(crate) fn load_model(geo: &Value) -> Result<(ModelPart, Paths), String> {
    let g = &geo["minecraft:geometry"][0];
    let tex = [
        g["description"]["texture_width"].as_f64().unwrap_or(64.0) as f32,
        g["description"]["texture_height"].as_f64().unwrap_or(64.0) as f32,
    ];
    let bones = g["bones"].as_array().ok_or("no bones")?;
    let pivots: HashMap<&str, [f32; 3]> =
        bones.iter().map(|b| (b["name"].as_str().unwrap_or(""), v3(&b["pivot"]))).collect();
    let mut nodes = HashMap::new();
    let mut parent_of = HashMap::new();
    let mut roots = Vec::new();
    for b in bones {
        let name = b["name"].as_str().ok_or("bone without name")?.to_string();
        let piv = v3(&b["pivot"]);
        let bone_pose = match b["parent"].as_str().and_then(|p| Some((p, pivots.get(p)?))) {
            // Cobblemon puts each root bone at the model's origin, unturned.
            None => { roots.push(name.clone()); PartPose::offset_and_rotation(0.0, 0.0, 0.0, 0.0, 0.0, 0.0) }
            Some((p, pp)) => {
                parent_of.insert(name.clone(), p.to_string());
                pose([piv[0] - pp[0], pp[1] - piv[1], piv[2] - pp[2]], v3(&b["rotation"]))
            }
        };
        let mut polys = Vec::new();
        let mut extra = Vec::new();
        // The bone's CubeListBuilder keeps its texOffs for a cube without `uv`; a rotated cube's own builder starts at 0, 0.
        let mut bone_uv = [0.0, 0.0];
        for (i, c) in b["cubes"].as_array().into_iter().flatten().enumerate() {
            let cp = if c["pivot"].is_array() { v3(&c["pivot"]) } else { piv };
            let (o, s) = (v3(&c["origin"]), v3(&c["size"]));
            let min = [o[0] - cp[0], -(o[1] - cp[1] + s[1]), o[2] - cp[2]];
            // Cube.uv is a List<Int> upstream: per-face UV objects are not read there either (none in 1.8.4's models).
            let own = c["uv"].as_array().map(|a| [0, 1].map(|k| a.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32));
            let uv = match (own, c["rotation"].is_array()) {
                (Some(uv), true) => uv,
                (None, true) => [0.0, 0.0],
                (own, false) => { bone_uv = own.unwrap_or(bone_uv); bone_uv }
            };
            let faces = cuboid(min, s, c["inflate"].as_f64().unwrap_or(0.0) as f32, uv, c["mirror"].as_bool() == Some(true), tex);
            if c["rotation"].is_array() {
                let p = pose([cp[0] - piv[0], piv[1] - cp[1], cp[2] - piv[2]], v3(&c["rotation"]));
                extra.push((format!("%{name}%{i}"), ModelPart::new(faces, Vec::new(), p)));
            } else {
                polys.extend(faces);
            }
        }
        extra.extend(crate::cosmetics::worn::locator_parts(b, piv));
        nodes.insert(name, Node { polys, extra, pose: bone_pose, children: Vec::new() });
    }
    for (child, p) in &parent_of {
        if let Some(n) = nodes.get_mut(p) {
            n.children.push(child.clone());
        }
    }
    let paths = nodes
        .keys()
        .map(|n| {
            let mut path = vec![n.clone()];
            while let Some(p) = parent_of.get(path.last().unwrap()) {
                if path.len() > bones.len() { break } // a parent cycle
                path.push(p.clone());
            }
            path.reverse();
            (n.clone(), path)
        })
        .collect();
    let tops: Vec<(String, ModelPart)> = roots.iter().filter_map(|r| Some((r.clone(), build(r, &mut nodes)?))).collect();
    if tops.is_empty() {
        return Err("no root bone".into());
    }
    // The feet sit 24 texels down in a mob model's frame.
    Ok((ModelPart::new(Vec::new(), tops, pose([0.0, 24.0, 0.0], [0.0; 3])), paths))
}

pub(crate) fn part<'a>(root: &'a mut ModelPart, path: &[String]) -> Option<&'a mut ModelPart> {
    path.iter().try_fold(root, |p, n| p.get_child_mut(n))
}

// ---- animation: Bedrock animation -> bone offsets (BedrockAnimation.kt) ----

type Vec3e = [Expr; 3];

struct Key {
    time: f64,
    pre: Vec3e,
    post: Vec3e,
    smooth: bool,
}

enum Channel {
    Const(Vec3e),
    Keys(Vec<Key>),
}

/// Molang strings that didn't parse during the current reload (they evaluate to 0).
static BAD_MOLANG: AtomicUsize = AtomicUsize::new(0);

fn expr(v: &Value) -> Expr {
    match v {
        Value::Number(n) => Expr::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => molang::parse(s).unwrap_or_else(|_| {
            BAD_MOLANG.fetch_add(1, Ordering::Relaxed);
            Expr::Num(0.0)
        }),
        _ => Expr::Num(0.0),
    }
}

fn vec3e(v: &Value) -> Vec3e {
    match v {
        Value::Array(a) => std::array::from_fn(|i| a.get(i).map(expr).unwrap_or(Expr::Num(0.0))),
        Value::Object(o) if o.contains_key("vector") => vec3e(&o["vector"]),
        other => { let e = expr(other); [e.clone(), e.clone(), e] }
    }
}

fn channel(v: &Value) -> Option<Channel> {
    let o = match v {
        Value::Null => return None,
        Value::Object(o) if !o.contains_key("vector") => o,
        _ => return Some(Channel::Const(vec3e(v))),
    };
    let mut keys: Vec<Key> = o
        .iter()
        .filter_map(|(t, k)| {
            let time = t.parse().ok()?;
            let (pre, post) = match k.get("post") {
                Some(post) => (vec3e(k.get("pre").unwrap_or(post)), vec3e(post)),
                None => (vec3e(k), vec3e(k)),
            };
            Some(Key { time, pre, post, smooth: k.get("lerp_mode").and_then(Value::as_str) == Some("catmullrom") })
        })
        .collect();
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    Some(Channel::Keys(keys))
}

fn ev(e: &Vec3e, t: f64) -> [f64; 3] {
    [e[0].eval(t), e[1].eval(t), e[2].eval(t)]
}

impl Channel {
    fn at(&self, t: f64) -> [f64; 3] {
        self.sample(t, ev)
    }

    fn at_size(&self, t: f64, size: f64) -> [f64; 3] {
        self.sample(t, |values, clock| {
            std::array::from_fn(|i| values[i].eval_with(clock, &|name| if name == "q.entity_size" { size } else { 0.0 }))
        })
    }

    fn sample(&self, t: f64, ev: impl Fn(&Vec3e, f64) -> [f64; 3]) -> [f64; 3] {
        let keys = match self {
            Channel::Const(e) => return ev(e, t),
            Channel::Keys(k) => k,
        };
        let after = keys.iter().position(|k| k.time > t);
        let before = match after {
            None => keys.len().checked_sub(1),
            Some(0) => None,
            Some(a) => Some(a - 1),
        };
        match (before, after) {
            (Some(b), Some(a)) => {
                let (kb, ka) = (&keys[b], &keys[a]);
                let alpha = ((t - kb.time) / (ka.time - kb.time)).clamp(0.0, 1.0);
                let p1 = ev(&kb.post, t);
                let p2 = ev(&ka.pre, t);
                if kb.smooth || ka.smooth {
                    let p0 = if b > 0 { ev(&keys[b - 1].post, t) } else { p1 };
                    let p3 = keys.get(a + 1).map(|k| ev(&k.pre, t)).unwrap_or(p2);
                    let s = alpha;
                    std::array::from_fn(|i| {
                        0.5 * (2.0 * p1[i]
                            + (-p0[i] + p2[i]) * s
                            + (2.0 * p0[i] - 5.0 * p1[i] + 4.0 * p2[i] - p3[i]) * s * s
                            + (-p0[i] + 3.0 * p1[i] - 3.0 * p2[i] + p3[i]) * s * s * s)
                    })
                } else {
                    std::array::from_fn(|i| p1[i] + (p2[i] - p1[i]) * alpha)
                }
            }
            (Some(b), None) => ev(&keys[b].post, t),
            (None, Some(a)) => ev(&keys[a].pre, t),
            (None, None) => [0.0; 3],
        }
    }
}

struct Bone {
    name: String,
    position: Option<Channel>,
    rotation: Option<Channel>,
    scale: Option<Channel>,
}

pub(crate) struct Animation {
    pub(crate) length: f64,
    pub(crate) looping: bool,
    bones: Vec<Bone>,
    /// animation_length when the file gives one over 0 (BedrockPoseAnimation's effect loop).
    stated: Option<f64>,
    /// particle_effects and sound_effects keyframes, with their seconds.
    effects: Vec<(f64, Fx)>,
}

/// BedrockParticleKeyframe (an effect at a locator) or BedrockSoundKeyframe.
// shortcut: a particle keyframe's pre_effect_script isn't run; port it if an effect needs its variables.
#[derive(Clone, PartialEq)]
pub(crate) enum Fx {
    Particle(String, String),
    Sound(String),
}

/// BedrockAnimationAdapter's particle_effects and sound_effects: one keyframe or a list at each time, ids in
/// `cobblemon:` by default, the locator `root` by default; empty ones skipped.
fn load_effects(a: &Value) -> Vec<(f64, Fx)> {
    let id = |e: &Value| e["effect"].as_str().filter(|s| !s.is_empty()).map(|s| if s.contains(':') { s.to_string() } else { format!("cobblemon:{s}") });
    let mut out = vec![];
    for (key, sound) in [("particle_effects", false), ("sound_effects", true)] {
        for (t, v) in a[key].as_object().into_iter().flatten() {
            let Ok(t) = t.parse::<f64>() else { continue };
            for e in v.as_array().map_or(std::slice::from_ref(v), |l| l.as_slice()) {
                let Some(id) = id(e) else { continue };
                out.push((t, if sound { Fx::Sound(id) } else { Fx::Particle(id, e["locator"].as_str().unwrap_or("root").into()) }));
            }
        }
    }
    out
}

pub(crate) fn load_animation(a: &Value) -> Animation {
    let bones: Vec<Bone> = a["bones"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(n, b)| Bone {
            name: n.clone(),
            position: channel(&b["position"]),
            rotation: channel(&b["rotation"]),
            scale: channel(&b["scale"]),
        })
        .collect();
    // Bedrock's default length is the last keyframe's time.
    let last_key = bones
        .iter()
        .flat_map(|b| [&b.position, &b.rotation, &b.scale])
        .filter_map(|c| match c { Some(Channel::Keys(k)) => k.last().map(|k| k.time), _ => None })
        .fold(0.0, f64::max);
    Animation {
        length: a["animation_length"].as_f64().unwrap_or(last_key),
        looping: a["loop"].as_bool() == Some(true),
        bones,
        stated: a["animation_length"].as_f64().filter(|l| *l > 0.0),
        effects: load_effects(a),
    }
}

impl Animation {
    /// BedrockAnimation.applyEffects: the keyframes in [prev, new), or from prev on and before new when it wrapped.
    fn effects_in(&self, prev: f64, new: f64) -> impl Iterator<Item = &(f64, Fx)> {
        self.effects.iter().filter(move |(s, _)| if prev > new { *s >= prev || *s < new } else { *s >= prev && *s < new })
    }

    /// BedrockPoseAnimation.applyEffects: the pose clock wrapped by the stated length, else the last keyframe's
    /// time, else not at all.
    fn pose_effects_in(&self, prev: f64, new: f64) -> impl Iterator<Item = &(f64, Fx)> {
        let len = self.stated.or(self.effects.iter().map(|e| e.0).reduce(f64::max).filter(|l| *l != 0.0));
        let (p, n) = len.map_or((prev, new), |l| (prev % l, new % l));
        self.effects_in(p, n)
    }

    pub(crate) fn apply(&self, root: &mut ModelPart, paths: &Paths, t: f64, w: f32) {
        self.apply_sized(root, paths, t, w, None);
    }

    fn apply_sized(&self, root: &mut ModelPart, paths: &Paths, mut t: f64, w: f32, size: Option<f64>) {
        if w <= 0.0 {
            return;
        }
        if self.looping && self.length > 0.0 {
            t %= self.length;
        }
        for b in &self.bones {
            let Some(p) = paths.get(&b.name).and_then(|path| part(root, path)) else { continue };
            if let Some(c) = &b.position {
                let v = match size { Some(d) => c.at_size(t, d), None => c.at(t) };
                p.x += v[0] as f32 * w;
                p.y -= v[1] as f32 * w; // Bedrock's y is up, a model's is down
                p.z += v[2] as f32 * w;
            }
            if let Some(c) = &b.rotation {
                let v = c.at(t);
                p.x_rot += (v[0] as f32).to_radians() * w;
                p.y_rot += (v[1] as f32).to_radians() * w;
                p.z_rot += (v[2] as f32).to_radians() * w;
            }
            if let Some(c) = &b.scale {
                let v = c.at(t);
                p.x_scale *= 1.0 + (v[0] as f32 - 1.0) * w;
                p.y_scale *= 1.0 + (v[1] as f32 - 1.0) * w;
                p.z_scale *= 1.0 + (v[2] as f32 - 1.0) * w;
            }
        }
    }
}

// ---- poser: JsonPose / PosableModel ----

/// A poser string's argument: a quoted or bare word, a number, or a nested call (`q.array(...)`, `q.curve(...)`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Arg {
    S(String),
    N(f64),
    F(String, Vec<Arg>),
}

fn arg(s: &mut &str) -> Option<Arg> {
    *s = s.trim_start();
    let c = s.chars().next()?;
    if c == '\'' || c == '"' {
        let end = s[1..].find(c)? + 1;
        let v = s[1..end].to_string();
        *s = &s[end + 1..];
        return Some(Arg::S(v));
    }
    let end = s.find([',', '(', ')']).unwrap_or(s.len());
    let word = s[..end].trim();
    let rest = &s[end..];
    let Some(mut inner) = rest.strip_prefix('(') else {
        *s = rest;
        return Some(word.parse().map(Arg::N).unwrap_or_else(|_| Arg::S(word.to_string())));
    };
    let name = word.strip_prefix("q.").or_else(|| word.strip_prefix("query.")).unwrap_or(word).to_string();
    let mut args = vec![];
    loop {
        inner = inner.trim_start();
        if let Some(r) = inner.strip_prefix(')') {
            *s = r;
            return Some(Arg::F(name, args));
        }
        args.push(arg(&mut inner)?);
        inner = inner.trim_start();
        inner = inner.strip_prefix(',').unwrap_or(inner);
    }
}

/// `q.bedrock('group', 'anim')` -> ("bedrock", [group, anim]); also the old `bedrock(group, anim)`. Text after
/// the call is ignored (one poser has a stray parenthesis).
pub(crate) fn call(s: &str) -> Option<(String, Vec<Arg>)> {
    let mut s = s;
    match arg(&mut s)? {
        Arg::F(n, a) => Some((n, a)),
        _ => None,
    }
}

fn sarg(a: &[Arg], i: usize) -> Option<&str> {
    match a.get(i)? {
        Arg::S(s) => Some(s),
        _ => None,
    }
}

fn narg(a: &[Arg], i: usize, default: f32) -> f32 {
    match a.get(i) {
        Some(Arg::N(n)) => *n as f32,
        _ => default,
    }
}

/// `'a'` or `q.array('a', 'b')`.
fn names(a: Option<&Arg>) -> Vec<String> {
    match a {
        Some(Arg::S(s)) => vec![s.clone()],
        Some(Arg::F(f, v)) if f == "array" => v.iter().filter_map(|x| if let Arg::S(s) = x { Some(s.clone()) } else { None }).collect(),
        _ => vec![],
    }
}

type AnimFn<'a> = dyn FnMut(&str, &str) -> Option<Arc<Animation>> + 'a;

/// One of a pose's animations: a Bedrock one or a procedural one (ClientMoLangFunctions).
enum Motion {
    Bedrock(Arc<Animation>),
    /// q.look: the bone turns where the head looks, clamped.
    Look { bone: String, pm: f32, ym: f32, max_p: f32, min_p: f32, max_y: f32, min_y: f32 },
    /// q.biped_walk / q.quadruped_walk: legs swing on X, each with its phase.
    Walk { p: f32, a: f32, legs: Vec<(String, f32)> },
    /// q.bimanual_swing.
    Swing { p: f32, a: f32, left: String, right: String },
    /// q.pitch_tilt (PitchTiltAnimation): the bone pitches with the direction of motion, at most `max_change`
    /// degrees a frame.
    PitchTilt { bone: String, max_change: f32, min: f32, max: f32 },
    /// WingFlapIdleAnimation mirrors the right wing. Kotlin triangle waves also offset the second pair's clock.
    WingFlap { amplitude: f32, period: f32, shift: f32, axis: u8, left: String, right: String, triangle_offset: Option<f32> },
    LimbWave { amplitude: f32, period: f32, scalar: f32, head: f32, segments: Vec<(String, f32)> },
    SineY { bone: String, amplitude: f32, period: f32 },
}

/// Poser animations not drawn in the current reload.
static SKIPPED: AtomicUsize = AtomicUsize::new(0);

/// JsonPose.idleAnimations resolves the animation name once when constructing the pose.
/// Golem chains two independent choices. Only roll the second when the first fails.
fn idle_choice(mut s: &str, mut roll: impl FnMut() -> f64) -> Option<String> {
    loop {
        s = s.trim_start();
        if let Some(inner) = s.strip_prefix('(') {
            s = inner;
        }
        match arg(&mut s)? {
            Arg::S(name) => return Some(name),
            Arg::F(f, args) if f == "math.random" && (args.is_empty() || args == [Arg::N(0.0), Arg::N(1.0)]) => {
                let (threshold, choices) = s.trim_start().strip_prefix('<')?.split_once('?')?;
                let (yes, no) = choices.split_once(':')?;
                s = if roll() < threshold.trim().parse::<f64>().ok()? { yes } else { no };
            }
            _ => return None,
        }
    }
}

// WaveAnimation.kt with a fixed head. Child bones inherit their parent's angle,
// so apply only the change in slope between consecutive segment midpoints.
fn limb_wave_y(swing: f32, amplitude: f32, period: f32, scalar: f32, head: f32,
               segments: &[(String, f32)], mut rotate: impl FnMut(&str, f32)) {
    let wave = |t: f32| (2.0 * PI / period * t).sin() * amplitude;
    let mut offset = (head + segments.iter().map(|s| s.1).sum::<f32>()) / scalar - head / scalar;
    let mut previous_length = head;
    let mut previous_angle = 0.0;
    for (bone, length) in segments {
        let before = offset + previous_length / 2.0 / scalar;
        let after = offset - length / 2.0 / scalar;
        let angle = ((wave(swing + after) - wave(swing + before)) / (before - after)).atan();
        rotate(bone, angle - previous_angle);
        previous_angle = angle;
        previous_length = *length;
        offset = (offset - length / scalar).max(0.0);
    }
}

fn wing_angle(time: f32, amplitude: f32, period: f32, shift: f32, triangle_offset: Option<f32>) -> f32 {
    if let Some(offset) = triangle_offset {
        let phase = (time + offset + 3.0 * period / 4.0).rem_euclid(period) - period / 2.0;
        4.0 * amplitude / period * phase.abs() - amplitude + shift
    } else {
        (2.0 * PI / period * time).sin() * amplitude + shift
    }
}

fn motion(s: &str, anim: &mut AnimFn) -> Option<Motion> {
    if let Some(mut args) = s.strip_prefix("q.bedrock(").filter(|args| args.contains("math.random(")) {
        let Arg::S(group) = arg(&mut args)? else { return None };
        let name = idle_choice(args.trim_start().strip_prefix(',')?, molang::random)?;
        return anim(&group, &name).map(Motion::Bedrock);
    }
    let (name, a) = call(s)?;
    let bone = |i: usize, d: &str| sarg(&a, i).unwrap_or(d).to_string();
    Some(match name.as_str() {
        "bedrock" | "bedrock_stateful" => Motion::Bedrock(anim(sarg(&a, 0)?, sarg(&a, 1)?)?),
        "look" => Motion::Look {
            bone: bone(0, "head"),
            pm: narg(&a, 1, 1.0),
            ym: narg(&a, 2, 1.0),
            max_p: narg(&a, 3, 70.0),
            min_p: narg(&a, 4, -45.0),
            max_y: narg(&a, 5, 45.0),
            min_y: narg(&a, 6, -45.0),
        },
        "biped_walk" => Motion::Walk {
            p: narg(&a, 0, 0.6662),
            a: narg(&a, 1, 1.4),
            legs: vec![(bone(2, "leg_left"), 0.0), (bone(3, "leg_right"), PI)],
        },
        "quadruped_walk" => Motion::Walk {
            p: narg(&a, 0, 0.6662),
            a: narg(&a, 1, 1.4),
            legs: vec![
                (bone(2, "leg_front_left"), 0.0),
                (bone(3, "leg_front_right"), PI),
                (bone(4, "leg_back_left"), PI),
                (bone(5, "leg_back_right"), 0.0),
            ],
        },
        "bimanual_swing" => Motion::Swing { p: narg(&a, 0, 0.6662), a: narg(&a, 1, 1.0), left: bone(2, "arm_left"), right: bone(3, "arm_right") },
        "pitch_tilt" => Motion::PitchTilt { bone: bone(0, "root"), max_change: narg(&a, 1, 1.5), min: narg(&a, 2, -45.0), max: narg(&a, 3, 45.0) },
        // the verticalShift is used as given (radians), as ClientMoLangFunctions passes it; an axis other than x/y/z is y
        "limb_wave_y" if a.len() >= 6 && a.len() % 2 == 0 => {
            let period = narg(&a, 1, 0.0);
            let scalar = narg(&a, 2, 0.0);
            let head = narg(&a, 3, 0.0);
            let mut segments = Vec::new();
            for pair in a[4..].chunks_exact(2) {
                let length = narg(pair, 1, 0.0);
                if length <= 0.0 { return None; }
                segments.push((sarg(pair, 0)?.to_string(), length));
            }
            if period <= 0.0 || scalar <= 0.0 || head < 0.0 { return None; }
            Motion::LimbWave { amplitude: narg(&a, 0, 0.0), period, scalar, head, segments }
        }
        "sine_translation_y" if a.len() == 3 && narg(&a, 2, 0.0) > 0.0 => Motion::SineY {
            bone: sarg(&a, 0)?.to_string(), amplitude: narg(&a, 1, 0.0), period: narg(&a, 2, 0.0),
        },
        "sine_wing_flap" | "triangle_wing_flap" if narg(&a, 1, 0.9) > 0.0 => Motion::WingFlap {
            triangle_offset: (name == "triangle_wing_flap").then(|| narg(&a, 6, 0.0)),
            amplitude: narg(&a, 0, 0.9),
            period: narg(&a, 1, 0.9),
            shift: narg(&a, 2, 0.0),
            axis: match sarg(&a, 3) { Some("x") => 0, Some("z") => 2, _ => 1 },
            left: bone(4, "wing_left"),
            right: bone(5, "wing_right"),
        },
        _ => return None,
    })
}

/// bedrock_quirk(group, anims, minSeconds = 8, maxSeconds = 30, loops = 1).
struct Quirk {
    anims: Vec<Arc<Animation>>,
    min: f32,
    max: f32,
    loops: u32,
    /// bedrock_primary_quirk: a PrimaryAnimation whose curve (WaveFunctions; 0 the default) fades the pose out and back.
    curve: Option<u8>,
}

/// PrimaryAnimation's curve at `t` (0..1 of the animation): its default, `symmetrical`, `symmetrical_wide` or `one`.
pub(crate) fn wave(curve: u8, t: f64) -> f32 {
    let t = t as f32;
    let sine = |x: f32| 0.5 * (PI * (x - 0.5)).sin() + 0.5;
    match curve {
        1 if t >= 0.9 => 1.0 - (t - 0.9) * 10.0,
        2 if t < 0.2 => sine(t * 5.0),
        2 if t >= 0.8 => sine((1.0 - t) * 5.0),
        2 => 1.0,
        3 => 1.0,
        _ if t < 0.1 => t * 10.0,
        _ => 1.0,
    }
}

fn quirk(s: &str, anim: &mut AnimFn) -> Option<Quirk> {
    let (name, a) = call(s)?;
    if name != "bedrock_quirk" && name != "bedrock_primary_quirk" {
        return None;
    }
    let g = sarg(&a, 0)?;
    let anims: Vec<_> = names(a.get(1)).iter().filter_map(|n| anim(g, n)).collect();
    if anims.is_empty() {
        return None;
    }
    Some(Quirk { anims, min: narg(&a, 2, 8.0), max: narg(&a, 3, 30.0), loops: (narg(&a, 4, 1.0) as u32).max(1), curve: (name == "bedrock_primary_quirk").then(|| curve_of(&a)) })
}

/// The `q.curve(...)` among a call's arguments, as `wave` numbers it.
pub(crate) fn curve_of(a: &[Arg]) -> u8 {
    let named = |n: &str| a.iter().any(|x| *x == Arg::F("curve".into(), vec![Arg::S(n.into())]));
    if named("symmetrical") { 1 } else if named("symmetrical_wide") { 2 } else if named("one") { 3 } else { 0 }
}

/// A poser's named animation (PosableModel.getAnimation): q.bedrock_primary with its curve, or q.bedrock_stateful.
fn named_anim(s: &str, anim: &mut AnimFn) -> Option<(Arc<Animation>, Option<u8>)> {
    let (name, a) = call(s)?;
    Some((anim(sarg(&a, 0)?, sarg(&a, 1)?)?, (name == "bedrock_primary").then(|| curve_of(&a))))
}

type NamedAnimations = HashMap<String, (Arc<Animation>, Option<u8>)>;

fn named_animations(v: &Value, anim: &mut AnimFn) -> NamedAnimations {
    v.as_object().into_iter().flatten()
        .filter_map(|(k, v)| Some((k.clone(), named_anim(v.as_str()?, anim)?))).collect()
}

/// A primary animation (faint): `one` when its curve is q.curve('one'), so the pose stops moving under it.
struct Prim {
    anim: Arc<Animation>,
    one: bool,
}

fn prim(s: &str, anim: &mut AnimFn) -> Option<Prim> {
    let (_, a) = call(s)?;
    Some(Prim { anim: anim(sarg(&a, 0)?, sarg(&a, 1)?)?, one: a.get(2) == Some(&Arg::F("curve".into(), vec![Arg::S("one".into())])) })
}

/// transformedParts: added to the bone while the pose holds (weighted in transitions); visibility from the current pose.
struct PartChange {
    bone: String,
    pos: [f32; 3],
    rot: [f32; 3],
    visible: Option<Expr>,
}

struct Pose {
    types: Vec<String>,
    battle: Option<bool>,
    /// PoseAdapter's isTouchingWater, isInWaterOrRain, isUnderWater and isDusk.
    touching: Option<bool>,
    rain: Option<bool>,
    under: Option<bool>,
    dusk: Option<bool>,
    /// PoseAdapter's isStandingOnRedSand / Sand / SandOrRedSand: (blocks, expected).
    standing: Vec<(&'static [&'static str], bool)>,
    /// isRideStyle: the riding styles it needs.
    ride_styles: Option<Vec<String>>,
    /// Any of them true (empty: no condition).
    conds: Vec<Expr>,
    ticks: f32,
    to_ticks: Option<f32>,
    motions: Vec<(Option<Expr>, Motion)>,
    quirks: Vec<Quirk>,
    parts: Vec<PartChange>,
    named: NamedAnimations,
}

/// What a pose's conditions read (PosableState's entity and its MoLang queries).
#[derive(Default)]
struct Ctx<'a> {
    battle: bool,
    /// Entity.isInWater.
    touching: bool,
    raining: bool,
    /// Entity.isUnderWater: its eyes in water.
    under: bool,
    /// Entity.isDusk: the day time 12000..13000.
    dusk: bool,
    /// PokemonBehaviourFlag.FLYING (q.is_flying).
    flying: bool,
    sleeping: bool,
    /// hasControllingPassenger (q.is_ridden).
    ridden: bool,
    /// Owned: not q.is_wild.
    owned: bool,
    aspects: &'a [String],
    /// The entity, for its riding queries (riding/client.rs).
    entity: u32,
    /// The blocks 1, 2, ... below it (Info.below).
    below: &'a [Below],
}

/// A block under an entity that isStandingOn counts (not air, a full collision cube): its id and the asked tags it is in.
type Below = Option<(String, Vec<String>)>;
/// isStandingOn's deepest asked depth and the #tags asked, both read for every Pokémon on the next client tick.
static DEPTH: AtomicUsize = AtomicUsize::new(2);
static TAGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl Ctx<'_> {
    /// EntityExtensions.isStandingOn: any of the first `depth` counted blocks below is one of `blocks` (ids or #tags).
    fn standing_on(&self, blocks: &[&str], depth: usize) -> bool {
        DEPTH.fetch_max(depth, Ordering::Relaxed);
        self.below.iter().take(depth).flatten().any(|(id, tags)| blocks.iter().any(|b| match b.strip_prefix('#') {
            Some(t) => {
                let mut asked = TAGS.lock().unwrap_or_else(|e| e.into_inner());
                if !asked.iter().any(|a| a == t) { asked.push(t.to_string()); }
                tags.iter().any(|x| x == t)
            }
            None => id == b,
        }))
    }
}

impl molang::Query for Ctx<'_> {
    fn var(&self, n: &str) -> molang::Val {
        let b = |x: bool| molang::Val::N(x as u8 as f64);
        match n {
            "q.has_entity" | "q.is_pokemon" => b(true),
            "q.in_battle" | "q.is_in_battle" => b(self.battle),
            "q.is_touching_water" => b(self.touching),
            "q.is_in_water_or_rain" => b(self.touching || self.raining),
            "q.is_in_water" | "q.is_underwater" => b(self.under),
            "q.is_flying" => b(self.flying),
            "q.is_dusk" => b(self.dusk),
            "q.is_sleeping" => b(self.sleeping),
            "q.is_ridden" => b(self.ridden),
            "q.is_wild" => b(!self.owned),
            _ => crate::riding::client::query(self.entity, n, &[]).unwrap_or(b(false)),
        }
    }
    fn call(&self, n: &str, a: &[molang::Val]) -> molang::Val {
        match n {
            // PosableState / PokemonEntityMoLangFunctions: has_aspect(name) is `name in aspects`
            "q.has_aspect" => molang::Val::N(a.first().and_then(molang::Val::str).is_some_and(|x| self.aspects.iter().any(|y| y == x)) as u8 as f64),
            // EntityMoLangFunctions: is_standing_on_blocks(depth, block...)
            "q.is_standing_on_blocks" => {
                let blocks: Vec<&str> = a.iter().skip(1).filter_map(molang::Val::str).collect();
                molang::Val::N(self.standing_on(&blocks, a.first().map_or(0.0, |d| d.num()) as usize) as u8 as f64)
            }
            _ => crate::riding::client::query(self.entity, n, a).unwrap_or(molang::Val::N(0.0)),
        }
    }
}

impl Ctx<'_> {
    fn test(&self, e: &Expr) -> bool {
        e.eval_q(0.0, self) != 0.0
    }
}

fn cond(s: &str) -> Expr {
    molang::parse(s).unwrap_or_else(|_| {
        BAD_MOLANG.fetch_add(1, Ordering::Relaxed);
        Expr::Num(0.0)
    })
}

impl Pose {
    /// PoseAdapter / JsonPose conditions, all of which must hold.
    fn suitable(&self, c: &Ctx) -> bool {
        self.standing.iter().all(|(b, want)| c.standing_on(b, 2) == *want)
            && self.battle.is_none_or(|b| b == c.battle)
            && self.touching.is_none_or(|w| w == c.touching)
            && self.rain.is_none_or(|w| w == (c.touching || c.raining))
            && self.under.is_none_or(|w| w == c.under)
            && self.dusk.is_none_or(|d| d == c.dusk)
            && self.ride_styles.as_ref().is_none_or(|s| crate::riding::client::ride_style(c.entity).is_some_and(|r| s.contains(&r)))
            && (self.conds.is_empty() || self.conds.iter().any(|e| c.test(e)))
    }

    fn read(v: &Value, anim: &mut AnimFn) -> Pose {
        let b = |k: &str| v[k].as_bool();
        let f = |k: &str| v[k].as_f64().map(|x| x as f32);
        let mut conds: Vec<Expr> = v["conditions"].as_array().into_iter().flatten().filter_map(Value::as_str).map(cond).collect();
        conds.extend(v["condition"].as_str().map(cond));
        let mut motions = vec![];
        let mut quirks: Vec<_> = v["quirks"].as_array().into_iter().flatten()
            .filter_map(Value::as_str).filter_map(|q| quirk(q, anim)).collect();
        for a in v["animations"].as_array().into_iter().flatten() {
            let (s, c) = match a {
                Value::String(s) => (s.as_str(), None),
                // JsonPose skips metadata-only objects (Scovillain's sleep has a nested namedAnimations).
                Value::Object(_) if a.get("animation").is_none() => continue,
                _ => (a["animation"].as_str().unwrap_or(""), a["condition"].as_str().map(cond)),
            };
            // Beldum lists its spin quirk alongside normal animations.
            if c.is_none() && s.starts_with("q.bedrock_quirk(") && let Some(q) = quirk(s, anim) {
                quirks.push(q);
                continue;
            }
            match motion(s, anim) {
                Some(m) => motions.push((c, m)),
                None => { SKIPPED.fetch_add(1, Ordering::Relaxed); }
            }
        }
        let parts = v["transformedParts"].as_array().into_iter().flatten().filter_map(|p| {
            Some(PartChange { bone: p["part"].as_str()?.to_string(), pos: v3(&p["position"]), rot: v3(&p["rotation"]), visible: match &p["isVisible"] {
                Value::Bool(v) => Some(Expr::Num(if *v { 1.0 } else { 0.0 })),
                Value::String(s) => Some(cond(s)),
                _ => None,
            } })
        }).collect();
        Pose {
            types: v["poseTypes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            battle: b("isBattle"),
            touching: b("isTouchingWater"),
            rain: b("isInWaterOrRain"),
            under: b("isUnderWater"),
            dusk: b("isDusk"),
            standing: [("isStandingOnRedSand", &["minecraft:red_sand"][..]), ("isStandingOnSand", &["minecraft:sand"]), ("isStandingOnSandOrRedSand", &["minecraft:sand", "minecraft:red_sand"])]
                .into_iter().filter_map(|(k, b)| Some((b, v[k].as_bool()?))).collect(),
            ride_styles: v["isRideStyle"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()),
            conds,
            ticks: f("transformTicks").unwrap_or(10.0),
            to_ticks: f("transformToTicks"),
            motions,
            quirks,
            parts,
            named: named_animations(&v["namedAnimations"], anim),
        }
    }
}

fn cam_offsets(v: &Value) -> Vec<(String, [f64; 3])> {
    v.as_object().into_iter().flatten().map(|(k, o)| (k.clone(), [0, 1, 2].map(|i| o[i].as_f64().unwrap_or(0.0)))).collect()
}

struct Poser {
    /// In file order: the first suitable one of a type wins.
    poses: Vec<Pose>,
    faint: Option<Prim>,
    cry: Option<Arc<Animation>>,
    /// Every entry of "animations" by name, for play_animation (PosableState.addFirstAnimation).
    named: NamedAnimations,
    /// Bones some pose hides or shows: visible again before each frame's pose.
    toggled: Vec<String>,
    frames: Frames,
    /// firstPersonCameraOffset and thirdPersonCameraOffset, by seat locator name (MountedCameraRenderer).
    cams: crate::riding::client::Offsets,
}

/// PosableModel's GUI placings, a scale and a translation each: portraitScale / portraitTranslation
/// (drawPosablePortrait), profileScale / profileTranslation (drawProfilePokemon) and its Pokédex and summary
/// variants, which fall back to the profile's.
#[derive(Clone, Copy)]
pub(crate) struct Frames {
    portrait: (f32, [f32; 3]),
    profile: (f32, [f32; 3]),
    pokedex: (f32, [f32; 3]),
    summary: (f32, [f32; 3]),
}

impl Default for Frames {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Frames {
    const DEFAULT: Frames = Frames { portrait: (1.0, [0.0; 3]), profile: (1.0, [0.0; 3]), pokedex: (1.0, [0.0; 3]), summary: (1.0, [0.0; 3]) };

    pub(crate) fn read(p: &Value) -> Frames {
        let s = |k: &str| p[k].as_f64().map(|v| v as f32);
        let t = |k: &str| p[k].as_array().map(|_| v3(&p[k]));
        let profile = (s("profileScale").unwrap_or(1.0), t("profileTranslation").unwrap_or([0.0; 3]));
        let variant = |k: &str| (s(&format!("profile{k}Scale")).unwrap_or(profile.0), t(&format!("profile{k}Translation")).unwrap_or(profile.1));
        Frames {
            portrait: (s("portraitScale").unwrap_or(1.0), t("portraitTranslation").unwrap_or([0.0; 3])),
            profile,
            pokedex: variant("Pokedex"),
            summary: variant("Summary"),
        }
    }

    /// A Kotlin-built poser's placings (its XxxModel.kt), by poser name.
    fn kotlin(name: &str) -> Frames {
        let num = |s: &str| s.parse::<f32>().unwrap_or(0.0);
        let vec = |s: &str| { let mut v = s.split(',').map(num); [v.next().unwrap_or(0.0), v.next().unwrap_or(0.0), v.next().unwrap_or(0.0)] };
        gui_frames_data::KT_FRAMES.lines().map(|l| l.split('|').collect::<Vec<_>>()).find(|f| f.len() == 5 && f[0] == name)
            .map_or(Frames::DEFAULT, |f| {
                let profile = (num(f[3]), vec(f[4]));
                Frames { portrait: (num(f[1]), vec(f[2])), profile, pokedex: profile, summary: profile }
            })
    }
}

impl Poser {
    /// PosableModel.getAnimation checks the current pose before the model for each candidate name.
    fn action(&self, pose: &Pose, name: &str) -> Option<(Arc<Animation>, Option<u8>)> {
        pose.named.get(name).or_else(|| self.named.get(name)).cloned()
            .or_else(|| move_animation(name).map(|a| (a, None)))
    }

    fn read(p: &Value, raw: &str, anim: &mut AnimFn) -> Poser {
        let empty = serde_json::Map::new();
        let poses = p["poses"].as_object().unwrap_or(&empty);
        // Sort by the actual borrowed value slices, never a similarly named string in another pose.
        type Object<'a> = std::collections::BTreeMap<String, &'a serde_json::value::RawValue>;
        let fields = serde_json::from_str::<Object<'_>>(raw).unwrap_or_default();
        let entries = fields.get("poses").and_then(|v| serde_json::from_str::<Object<'_>>(v.get()).ok()).unwrap_or_default();
        let mut keys: Vec<&String> = poses.keys().collect();
        keys.sort_by_key(|k| entries.get(*k).map_or(usize::MAX, |v| v.get().as_ptr() as usize));
        let poses: Vec<Pose> = keys.iter().map(|k| Pose::read(&poses[*k], anim)).collect();
        let mut toggled: Vec<String> = poses.iter().flat_map(|p| &p.parts).filter(|c| c.visible.is_some()).map(|c| c.bone.clone()).collect();
        toggled.sort();
        toggled.dedup();
        let named = |k: &str| p["animations"][k].as_str();
        Poser {
            poses,
            faint: named("faint").and_then(|s| prim(s, anim)),
            cry: named("cry").and_then(|s| prim(s, anim)).map(|p| p.anim),
            named: named_animations(&p["animations"], anim),
            toggled,
            frames: Frames::read(p),
            cams: (cam_offsets(&p["firstPersonCameraOffset"]), cam_offsets(&p["thirdPersonCameraOffset"])),
        }
    }

    /// Kotlin-built posers (SquirtleModel ...) have no JSON; nearly all of them play these.
    fn default(group: &str, anim: &mut AnimFn) -> Poser {
        let mut pose = |types: &[&str], idle: &str| Pose {
            types: types.iter().map(|t| t.to_string()).collect(),
            battle: None,
            touching: None,
            rain: None,
            under: None,
            dusk: None,
            standing: vec![],
            ride_styles: None,
            conds: vec![],
            ticks: 10.0,
            to_ticks: None,
            motions: [motion("q.look('head')", anim), anim(group, idle).map(Motion::Bedrock)].into_iter().flatten().map(|m| (None, m)).collect(),
            quirks: anim(group, "blink").map(|b| Quirk { anims: vec![b], min: 8.0, max: 30.0, loops: 1, curve: None }).into_iter().collect(),
            parts: vec![],
            named: HashMap::new(),
        };
        let poses = vec![pose(&["STAND", "NONE", "PORTRAIT", "PROFILE"], "ground_idle"), pose(&["WALK"], "ground_walk")];
        Poser {
            poses,
            faint: anim(group, "faint").map(|anim| Prim { anim, one: true }),
            cry: anim(group, "cry"),
            // shortcut: a Kotlin model's own animation names aren't known here; these are the usual battle ones.
            named: ["physical", "special", "status", "recoil"].into_iter().filter_map(|n| Some((n.to_string(), (anim(group, n)?, None)))).collect(),
            toggled: vec![],
            frames: Frames::kotlin(base_name(group)),
            cams: Default::default(),
        }
    }

    /// getFirstSuitablePose over the wanted types in turn, else the first pose.
    fn pick(&self, types: &[&str], c: &Ctx) -> Option<usize> {
        types.iter().find_map(|t| self.poses.iter().position(|p| p.types.iter().any(|x| x == t) && p.suitable(c)))
            .or((!self.poses.is_empty()).then_some(0))
    }
}

// ---- resolver: VaryingModelRepository ----

/// A texture: one sprite or frames cycled at fps (AnimatedTextureSupplier).
enum Tex {
    One(String),
    Frames(Vec<String>, f64, bool),
}

/// `cobblemon:textures/pokemon/x.png` -> the entity sprite `cobblemon:entity/pokemon/x`.
fn sprite(t: &str) -> Option<String> {
    let (ns, path) = t.split_once(':')?;
    Some(format!("{ns}:entity/{}", path.strip_prefix("textures/")?.strip_suffix(".png")?))
}

impl Tex {
    fn read(v: &Value) -> Option<Tex> {
        if let Some(s) = v.as_str() {
            return sprite(s).map(Tex::One);
        }
        let frames: Vec<String> = v["frames"].as_array()?.iter().filter_map(Value::as_str).filter_map(sprite).collect();
        (!frames.is_empty()).then(|| Tex::Frames(frames, v["fps"].as_f64().unwrap_or(1.0), v["loop"] == true))
    }
    fn at(&self, secs: f64) -> &str {
        match self {
            Tex::One(s) => s,
            Tex::Frames(f, fps, looping) => {
                let i = (secs * fps).max(0.0) as usize;
                &f[if *looping { i % f.len() } else { i.min(f.len() - 1) }]
            }
        }
    }
}

/// ModelLayer.
struct Layer {
    name: String,
    enabled: bool,
    texture: Option<Arc<Tex>>,
    /// RGBA, 0..1.
    tint: [f32; 4],
    emissive: bool,
    translucent: bool,
}

/// A layer's tint: `[r, g, b, a]` or `{x, y, z, w}` (Vector4f), white when absent.
fn tint4(v: &Value) -> [f32; 4] {
    let f = |x: Option<&Value>| x.and_then(Value::as_f64).unwrap_or(1.0) as f32;
    match v {
        Value::Array(a) => [f(a.first()), f(a.get(1)), f(a.get(2)), f(a.get(3))],
        Value::Object(o) => [f(o.get("x")), f(o.get("y")), f(o.get("z")), f(o.get("w"))],
        _ => [1.0; 4],
    }
}

fn truthy(v: &Value) -> bool {
    v == true || v == "true"
}

struct Variation {
    aspects: Vec<String>,
    poser: Option<String>,
    model: Option<String>,
    texture: Option<Arc<Tex>>,
    layers: Vec<Layer>,
}

impl Variation {
    fn read(v: &Value) -> Variation {
        let layers = v["layers"].as_array().into_iter().flatten().map(|l| Layer {
            name: l["name"].as_str().unwrap_or("").to_string(),
            enabled: l["enabled"] != false && l["enabled"] != "false",
            texture: Tex::read(&l["texture"]).map(Arc::new),
            tint: tint4(&l["tint"]),
            emissive: truthy(&l["emissive"]),
            translucent: truthy(&l["translucent"]),
        }).collect();
        Variation {
            aspects: v["aspects"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect(),
            poser: v["poser"].as_str().map(|s| base_name(s).to_string()),
            model: v["model"].as_str().map(|s| base_name(s).to_string()),
            texture: Tex::read(&v["texture"]).map(Arc::new),
            layers,
        }
    }
}

struct Model {
    part: Mutex<ModelPart>,
    paths: Paths,
}

/// What one set of aspects resolves to.
struct Look {
    model: Arc<Model>,
    poser: Arc<Poser>,
    texture: Arc<Tex>,
    /// Texture, emissive and 0xRRGGBB tint, translucent ones last (PosableModel sorts currentLayers by translucent).
    /// shortcut: engine-blocked: the draw API has no translucent entity layer, alpha or UV scroll, so translucent layers draw as cutout
    /// (half-clear pixels opaque), the tint's alpha only hides a layer at 0, and `scrolling` is ignored; switch
    /// once model_part takes a render type and an ARGB colour.
    layers: Vec<(Arc<Tex>, bool, u32)>,
}

struct Loaded {
    variations: HashMap<String, Vec<Variation>>,
    models: HashMap<String, Arc<Model>>,
    posers: HashMap<String, Arc<Poser>>,
    looks: Mutex<HashMap<String, Option<Arc<Look>>>>,
    /// FossilModel's maxScale, yTranslation and yGrowthPoint by poser, from the poser JSON (fossils only).
    fossil_dims: HashMap<String, [f32; 3]>,
}

impl Loaded {
    /// The variations whose aspects are all present, in order: the last with a model, poser or texture gives it,
    /// layers merge by name.
    fn look(&self, species: &str, aspects: &[String]) -> Option<Arc<Look>> {
        let key = format!("{species}|{}", aspects.join(","));
        let mut cache = self.looks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = cache.get(&key) {
            return l.clone();
        }
        let (mut model, mut poser, mut texture, mut layers) = (None, None, None, Vec::<&Layer>::new());
        for v in self.variations.get(species).into_iter().flatten().filter(|v| v.aspects.iter().all(|a| aspects.contains(a))) {
            model = v.model.as_ref().or(model);
            poser = v.poser.as_ref().or(poser);
            texture = v.texture.as_ref().or(texture);
            for l in &v.layers {
                layers.retain(|x| x.name != l.name);
                layers.push(l);
            }
        }
        let look = (|| Some(Arc::new(Look {
            model: self.models.get(model?)?.clone(),
            poser: self.posers.get(poser?)?.clone(),
            texture: texture?.clone(),
            layers: {
                let mut ls: Vec<&&Layer> = layers.iter().filter(|l| l.enabled && l.tint[3] > 0.0).collect();
                ls.sort_by_key(|l| l.translucent); // stable, as sortedBy
                ls.iter().filter_map(|l| Some((l.texture.clone()?, l.emissive, rgb(l.tint)))).collect()
            },
        })))();
        cache.insert(key, look.clone());
        look
    }
}

static LOADED: RwLock<Option<Arc<Loaded>>> = RwLock::new(None);
/// VaryingModelRepository's fossil models (bedrock/fossils): the embryos and fetuses in the restoration tank.
static FOSSILS: RwLock<Option<Arc<Loaded>>> = RwLock::new(None);

/// Reads assets/*/bedrock/fossils/**.json (models, animations, posers, variations) at each resource reload.
pub struct FossilListener;

impl ClientReloadListener for FossilListener {
    fn prepare(&self, cx: &ClientReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let out = load_assets(cx, "variations", "Fossil");
        Ok(<dyn ReloadApply>::new(move || *FOSSILS.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(out))))
    }
}

/// Reads assets/*/bedrock/pokemon/**.json (models, animations, posers, resolvers) at each resource reload.
pub struct Listener;

/// 0..1 RGB to 0xRRGGBB, as PosableModel packs a layer's tint (alpha dropped: see Look.layers).
fn rgb(t: [f32; 4]) -> u32 {
    let c = |x: f32| ((x.clamp(0.0, 1.0) * 255.0) as u32) & 0xFF;
    c(t[0]) << 16 | c(t[1]) << 8 | c(t[2])
}

/// The listener's files as (path, bytes): each `bundle/<kind>_<n>.json` (tools/bundle_bedrock.py) split back into
/// the files it packs, keyed by the path the loose file had, then the loose files, so a resource pack's loose file
/// of the same name still wins. The launcher rereads every file of an installed mod, so the ~4,300 loose files are
/// shipped as a few bundles.
fn listed_files(cx: &ClientReloadContext) -> Vec<(String, &[u8])> {
    let (mut bundled, mut loose) = (Vec::new(), Vec::new());
    for id in cx.list() {
        let Some(bytes) = cx.read(id) else { continue };
        if !id.path().starts_with("bundle/") {
            loose.push((id.path().to_string(), bytes));
            continue;
        }
        match serde_json::from_slice::<std::collections::BTreeMap<String, &serde_json::value::RawValue>>(bytes) {
            Ok(m) => bundled.extend(m.into_iter().map(|(k, v)| (k, v.get().as_bytes()))),
            Err(e) => eprintln!("[cobblemon] bedrock bundle {} unreadable: {e}", id.path()),
        }
    }
    bundled.extend(loose);
    bundled
}

fn base_name(id: &str) -> &str {
    id.rsplit(['/', ':']).next().unwrap_or(id)
}

impl ClientReloadListener for Listener {
    fn prepare(&self, cx: &ClientReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let out = load_assets(cx, "resolvers", "Pokémon");
        Ok(<dyn ReloadApply>::new(move || {
            crate::items::display::reset_models();
            *LOADED.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(out));
        }))
    }
}

/// The models, animations and posers the resolvers (or the fossils' variations, `resolver_kind`) name, read from
/// the listener's folder; `label` names the set in the summary.
// Resolvers are enumerated, unlike models and posers which are looked up by name.
// Only a loose file at the same path should override a bundled resolver.
fn asset_key<'a>(path: &'a str, kind: &str, resolver_kind: &str) -> &'a str {
    if kind == resolver_kind { path } else { base_name(path) }
}

#[test]
fn all_species_keep_their_resolvers() {
    use std::collections::HashSet;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/cobblemon/bedrock/pokemon/bundle/resolvers_0.json");
    let data: HashMap<String, Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let indexed: HashMap<_, _> = data.iter().map(|(k, v)| (asset_key(k, "resolvers", "resolvers"), v)).collect();
    let species: HashSet<_> = indexed.values().map(|v| base_name(v["species"].as_str().unwrap())).collect();
    assert_eq!(species, crate::species::SPECIES.iter().map(|s| s.0).collect());
}

/// The parsed bone/keyframe tree can dwarf the source bundle. Once an animation has
/// been compiled, only its Arc is needed, even if other posers use the same group.
#[derive(Default)]
struct AnimationGroup {
    pending: serde_json::Map<String, Value>,
    compiled: HashMap<String, Arc<Animation>>,
}

impl AnimationGroup {
    fn read(file: Option<Value>) -> Self {
        let mut out = Self::default();
        if let Some(Value::Object(mut root)) = file {
            if let Some(Value::Object(values)) = root.remove("animations") {
                out.pending = values;
            }
        }
        out
    }

    fn resolve(&mut self, group: &str, name: &str) -> Option<Arc<Animation>> {
        if let Some(a) = self.compiled.get(name) {
            return Some(a.clone());
        }
        let raw = self.pending.remove(&format!("animation.{group}.{name}"))?;
        let a = Arc::new(load_animation(&raw));
        self.compiled.insert(name.to_owned(), a.clone());
        Some(a)
    }
}

#[test]
fn animation_groups_release_keyframes_and_share_compiled_clips() {
    let mut group = AnimationGroup::read(Some(serde_json::json!({"animations": {
        "animation.test.walk": {"bones":{"head":{"rotation":[1,2,3]}}, "animation_length": 2.5},
        "animation.test.other": {"loop": true}
    }})));
    assert!(group.resolve("test", "missing").is_none());
    assert_eq!(group.pending.len(), 2);
    let walk = group.resolve("test", "walk").unwrap();
    assert_eq!(walk.length, 2.5);
    assert_eq!(walk.bones.len(), 1);
    assert_eq!(group.pending.len(), 1);
    assert!(Arc::ptr_eq(&walk, &group.resolve("test", "walk").unwrap()));
    assert!(group.resolve("test", "other").unwrap().looping);
    assert!(group.pending.is_empty());
    assert!(AnimationGroup::read(None).resolve("test", "walk").is_none());
}

fn load_assets(cx: &ClientReloadContext, resolver_kind: &str, label: &str) -> Loaded {
    {
        let started = Instant::now();
        BAD_MOLANG.store(0, Ordering::Relaxed);
        SKIPPED.store(0, Ordering::Relaxed);
        let json = |b: &[u8]| serde_json::from_slice::<Value>(b).ok();
        // paths look like models/0001_bulbasaur/bulbasaur_male.geo, keyed here by the last part
        let files = listed_files(cx);
        let mut by_kind: HashMap<&str, HashMap<&str, &[u8]>> = HashMap::new();
        for (path, bytes) in &files {
            let kind = path.split('/').next().unwrap_or("");
            by_kind.entry(kind).or_default().insert(asset_key(path, kind, resolver_kind), *bytes);
        }
        let get = |kind: &str, name: &str| by_kind.get(kind).and_then(|m| m.get(name)).copied();

        // SpeciesAssetResolver: a species' resolvers by order, their variations one after another
        let mut resolvers: HashMap<String, Vec<(i64, Value)>> = HashMap::new();
        for bytes in by_kind.get(resolver_kind).into_iter().flat_map(|m| m.values()) {
            let Some(r) = json(bytes) else { continue };
            // a fossil's variation set names itself (`name`) where a resolver names its species
            let Some(sp) = r["species"].as_str().or(r["name"].as_str()).map(|s| base_name(s).to_string()) else { continue };
            resolvers.entry(sp).or_default().push((r["order"].as_i64().unwrap_or(0), r));
        }
        let mut variations = HashMap::new();
        for (sp, mut rs) in resolvers {
            rs.sort_by_key(|r| r.0);
            variations.insert(sp, rs.iter().flat_map(|r| r.1["variations"].as_array().into_iter().flatten().map(Variation::read)).collect::<Vec<_>>());
        }

        let indexed = started.elapsed();
        let mut groups: HashMap<String, AnimationGroup> = HashMap::new();
        let mut anim = |group: &str, name: &str| -> Option<Arc<Animation>> {
            if let Some(g) = groups.get_mut(group) {
                return g.resolve(group, name);
            }
            let mut g = AnimationGroup::read(get("animations", &format!("{group}.animation")).and_then(&json));
            let result = g.resolve(group, name);
            groups.insert(group.to_owned(), g);
            result
        };
        let (mut models, mut posers, mut failed, mut json_posers) = (HashMap::new(), HashMap::new(), Vec::new(), 0);
        let mut fossil_dims = HashMap::new();
        for v in variations.values().flatten() {
            if let Some(m) = &v.model {
                if !models.contains_key(m) && !failed.iter().any(|f: &String| f.starts_with(&format!("{m} ("))) {
                    match get("models", m).and_then(&json).ok_or("missing".to_string()).and_then(|g| load_model(&g)) {
                        Ok((part, paths)) => { models.insert(m.clone(), Arc::new(Model { part: Mutex::new(part), paths })); }
                        Err(e) => failed.push(format!("{m} ({e})")),
                    }
                }
            }
            if let Some(p) = v.poser.as_ref().filter(|p| !posers.contains_key(*p)) {
                let raw = get("posers", p).map(String::from_utf8_lossy);
                let poser = match raw.as_ref().and_then(|r| serde_json::from_str::<Value>(r).ok().map(|v| (r, v))) {
                    Some((r, v)) => {
                        json_posers += 1;
                        if resolver_kind == "variations" {
                            let f = |k: &str, d: f64| v[k].as_f64().unwrap_or(d) as f32;
                            fossil_dims.insert(p.clone(), [f("maxScale", 1.0), f("yTranslation", 0.0), f("yGrowthPoint", 0.0)]);
                        }
                        Poser::read(&v, r, &mut anim)
                    }
                    None => Poser::default(p, &mut anim),
                };
                posers.insert(p.clone(), Arc::new(poser));
            }
        }
        failed.sort();
        let clips: usize = groups.values().map(|g| g.compiled.len()).sum();
        drop(groups);
        let elapsed = started.elapsed();
        let summary = format!(
            "[cobblemon] {label} assets: {} species, {} models ({} failed {failed:?}), {} posers ({json_posers} JSON); {} Molang strings unparsed, {} poser animations skipped; {clips} animation trees released, {} ms indexing and resolving, {} ms total",
            variations.len(), models.len(), failed.len(), posers.len(), BAD_MOLANG.load(Ordering::Relaxed), SKIPPED.load(Ordering::Relaxed),
            indexed.as_millis(), elapsed.as_millis(),
        );
        eprintln!("{summary}");
        // shortcut: engine-blocked: no mod logging API and stderr is dropped when an agent launches the game, so the
        // summary also goes next to latest.log (the game runs in its own folder); use a log API once one exists.
        let file = format!("logs/cobblemon-{}models.txt", if resolver_kind == "variations" { "fossil-" } else { "" });
        if let Err(err) = std::fs::create_dir_all("logs").and_then(|_| std::fs::write(&file, summary + "\n")) {
            eprintln!("[cobblemon] cannot save {file}: {err}");
        }
        Loaded { variations, models, posers, looks: Mutex::new(HashMap::new()), fossil_dims }
    }
}

// ---- what the server tells the client about each Pokémon entity ----

static RENDER: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "render",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: true,
};

/// Gives a Pokémon entity its look: aspects, level and whether it is someone's (for its cry on send-out),
/// and the form's size (for `entity_size`).
pub fn publish(host: &mut dyn ServerHost, entity: u32, p: &crate::party::Pokemon, owned: bool) {
    crate::cosmetics::worn::publish(host, entity, p, owned);
    let aspects = p.all_aspects();
    let mut c = Compound::new();
    c.insert("a".into(), Tag::String(aspects.join(",").as_str().into()));
    c.insert("l".into(), Tag::Int(p.level as i32));
    c.insert("m".into(), Tag::String(p.active_mark.as_str().into()));
    c.insert("o".into(), Tag::Byte(owned as i8));
    // Pokemon.effectiveScale (intrinsic, baby or alpha size), for the hitbox and the model.
    let size = p.effective_scale();
    c.insert("z".into(), Tag::Float(size.to_bits()));
    // Nameplate categories and the scanner both use the unadjusted scale.
    c.insert("i".into(), Tag::Float(p.scale_modifier.to_bits()));
    let old = RENDER.get_existing(host, Holder::Entity(entity)).ok().flatten();
    c.insert("h".into(), Tag::Byte((p.hp > 0) as i8));
    let status = old.as_ref().map_or(0, display_status);
    for k in ["f", "s", "b", "v"] {
        if let Some(v) = old.as_ref().and_then(|old| old.get(&k.into()).cloned()) {
            c.insert(k.into(), v);
        }
    }
    if let Err(e) = RENDER.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] entity look not saved: {e:?}");
    }
    if let Some(form) = crate::aspects::form(&p.species, &aspects) {
        let state = match old.as_ref().and_then(|c| c.get(&"s".into())) { Some(Tag::Byte(b)) => *b as u8, _ => 0 };
        let mut sizes = SIZES.lock().unwrap_or_else(|e| e.into_inner());
        let entries = sizes.get_or_insert_with(HashMap::new);
        let ride = entries.get(&entity).and_then(|d| d.ride);
        entries.insert(entity, SizeInfo { form, scale: size, state, ride, status });
    }
}

#[derive(Clone, Copy)]
struct SizeInfo {
    form: &'static crate::aspects::Form,
    scale: f32,
    state: u8,
    ride: Option<usize>,
    status: u8,
}

static SIZES: Mutex<Option<HashMap<u32, SizeInfo>>> = Mutex::new(None);

fn eye_index(ride: Option<usize>, state: u8, submerged: bool) -> usize {
    ride.unwrap_or(if state & 1 != 0 { 0 } else if submerged { 2 } else { (state >> 1 & 1) as usize })
}

pub(crate) fn riding_eye_pose(entity: u32, pose: Option<&str>) {
    if let Some(d) = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.get_mut(&entity)) {
        d.ride = pose.map(ride_eye_index);
    }
}

fn ride_eye_index(pose: &str) -> usize {
    match pose { "FLY" | "HOVER" => 1, "SWIM" | "FLOAT" => 2, _ => 0 }
}

fn dimensions(species: &str, aspects: &[String], effective_scale: f32) -> Option<[f32; 3]> {
    Some(form_dimensions(species, crate::aspects::form(species, aspects)?, effective_scale, 0))
}

fn form_dimensions(species: &str, f: &crate::aspects::Form, effective_scale: f32, which: usize) -> [f32; 3] {
    let (w, h, scale) = crate::commands::dev::size(species).map_or((f.hitbox[0], f.hitbox[1], f.base_scale), |d| (d.width, d.height, d.scale));
    let s = scale * effective_scale;
    // All explicit flying/swimming ratios in 1.8.4 equal the standing ratio.
    let eye = crate::commands::dev::eye_height(species, which)
        .or_else(|| if which == 0 { None } else { crate::commands::dev::eye_height(species, 0) }).unwrap_or(f.eye);
    [w * s, h * s, eye * h * s]
}

/// Horizon caches the result until the next vanilla refreshDimensions.
pub fn entity_size(host: &dyn mod_api::Host, ev: &mut mod_api::EntitySizeEvent<'_>) {
    let id = ev.entity.id();
    let Some(kind) = ev.entity.kind(host) else { return };
    let key = kind.id(host);
    let Some(species) = key.strip_prefix("cobblemon:") else { return };
    let known = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&id).copied());
    let d = known.or_else(|| {
        let guard = ENTS.try_lock().ok()?;
        let info = guard.as_ref()?.get(&id)?.info.as_ref()?;
        Some(SizeInfo { form: crate::aspects::form(species, &info.aspects)?, scale: info.size, state: info.state, ride: None, status: 0 })
    });
    let (form, scale, state, ride) = match d {
        Some(d) => (d.form, d.scale, d.state, d.ride),
        None => {
            let Some(form) = crate::aspects::form(species, &[]) else { return };
            (form, 1.0, 0, None)
        }
    };
    let wet = matches!(ev.entity.eye_fluid(host).flatten().as_deref(), Some("minecraft:water" | "minecraft:lava"));
    *ev.size = form_dimensions(species, form, scale, eye_index(ride, state, wet));
}

#[test]
fn eye_pose_priority() {
    assert_eq!(eye_index(None, 2, false), 1);
    assert_eq!(eye_index(None, 2, true), 2);
    assert_eq!(eye_index(None, 3, true), 0);
    assert_eq!(eye_index(Some(ride_eye_index("HOVER")), 1, true), 1);
    assert_eq!(eye_index(Some(ride_eye_index("FLOAT")), 0, false), 2);
}

/// Forgets an entity's size once it leaves the level.
pub fn left(entity: u32) {
    if let Some(m) = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&entity);
    }
}

/// PokemonEntity.FREEZE_FRAME (/freezepokemon): the animation time in seconds the entity is held at; -1 runs free.
pub fn set_freeze(host: &mut dyn ServerHost, entity: u32, seconds: f32) {
    let mut c = RENDER.get_existing(host, Holder::Entity(entity)).ok().flatten().unwrap_or_default();
    c.insert("f".into(), Tag::Float(seconds.to_bits()));
    if let Err(e) = RENDER.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] freeze frame not saved: {e:?}");
    }
}

pub(crate) const IN_RAIN: u8 = 4;

/// The brain's state for the poses (ai/mod.rs): 1 asleep, 2 flying, 4 exposed to rain.
pub fn set_state(host: &mut dyn ServerHost, entity: u32, bits: u8) {
    if let Some(d) = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.get_mut(&entity)) {
        d.state = bits;
    }
    let mut c = RENDER.get_existing(host, Holder::Entity(entity)).ok().flatten().unwrap_or_default();
    c.insert("s".into(), Tag::Byte(bits as i8));
    if let Err(e) = RENDER.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] pokemon state not saved: {e:?}");
    }
}

const HIDDEN: u8 = 1;
const CAPTURING: u8 = 2;

fn display_status(c: &Compound) -> u8 {
    match c.get(&"v".into()) { Some(Tag::Byte(b)) => *b as u8, _ => 0 }
}

fn challenge_allowed(c: &Compound) -> bool {
    matches!(c.get(&"h".into()), Some(Tag::Byte(1)))
        && !matches!(c.get(&"o".into()), Some(Tag::Byte(1)))
        && !matches!(c.get(&"b".into()), Some(Tag::Byte(1)))
        && display_status(c) & (HIDDEN | CAPTURING) == 0
}

/// EntityRef::is_invisible and captures are server-only. Spread the checks
/// across five ticks. No attachment read, write or packet for unchanged flags.
fn sync_status(host: &mut dyn ServerHost, bucket: u32) {
    let ids: Vec<_> = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().into_iter()
        .flat_map(|m| m.iter()).filter(|(id, _)| **id % 5 == bucket).map(|(&id, d)| (id, d.status)).collect();
    for (id, previous) in ids {
        let Some(hidden) = host.entity(id).and_then(|e| e.is_invisible(&*host)) else { continue };
        let status = (hidden as u8) * HIDDEN | (crate::capture::busy(id) as u8) * CAPTURING;
        if status == previous { continue; }
        let Some(mut c) = RENDER.get_existing(host, Holder::Entity(id)).ok().flatten() else { continue };
        c.insert("v".into(), Tag::Byte(status as i8));
        if RENDER.set(host, Holder::Entity(id), c).is_ok() {
            if let Some(d) = SIZES.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.get_mut(&id)) {
                d.status = status;
            }
        }
    }
}

pub(crate) fn source_hidden(host: &mut dyn ClientHost, id: u32) -> bool {
    RENDER.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten()
        .is_some_and(|c| display_status(&c) & HIDDEN != 0)
}

/// PokemonEntity.isBattling (synced entity data) for every Pokémon in a battle (wild, sent out by a player or an
/// NPC): "b" in the look, set and cleared as battles start and end, checked every 5 ticks.
pub fn server_tick(host: &mut dyn ServerHost) {
    static TICK: AtomicU32 = AtomicU32::new(0);
    static PREV: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    let bucket = TICK.fetch_add(1, Ordering::Relaxed) % 5;
    sync_status(host, bucket);
    if bucket != 0 {
        return;
    }
    let mut now = crate::battle::wild::battle_entities();
    now.extend(crate::npc::battle::foe_entities());
    for v in crate::battle::script::views() {
        for a in v.actors {
            if let crate::battle::script::Who::Player(p) = a.who {
                now.extend(crate::party::sendout::out_uuids(p).iter().filter_map(|u| crate::party::sendout::entity_of(p, u)));
            }
        }
    }
    let prev = std::mem::replace(&mut *PREV.lock().unwrap_or_else(|e| e.into_inner()), now.clone());
    let changed = now.iter().filter(|id| !prev.contains(id)).map(|id| (*id, true))
        .chain(prev.iter().filter(|id| !now.contains(id)).map(|id| (*id, false)));
    for (id, on) in changed.collect::<Vec<_>>() {
        let Some(mut c) = RENDER.get_existing(host, Holder::Entity(id)).ok().flatten() else { continue };
        c.insert("b".into(), Tag::Byte(on as i8));
        let _ = RENDER.set(host, Holder::Entity(id), c);
    }
}

/// The aspects and level `publish` gave an entity (none and 0 before it).
pub fn published(host: &mut dyn ServerHost, entity: u32) -> (Vec<String>, i32) {
    let Some(c) = RENDER.get_existing(host, Holder::Entity(entity)).ok().flatten() else { return (vec![], 0) };
    let aspects = match c.get(&"a".into()) {
        Some(Tag::String(s)) => s.to_string_lossy().split(',').filter(|a| !a.is_empty()).map(String::from).collect(),
        _ => vec![],
    };
    (aspects, match c.get(&"l".into()) { Some(Tag::Int(l)) => *l, _ => 0 })
}

struct Info {
    /// set_state's bits.
    state: u8,
    aspects: Vec<String>,
    level: i32,
    /// The active mark's id (PokemonEntity.MARK), for the name tag's title.
    mark: String,
    owned: bool,
    /// FREEZE_FRAME when it is >= 0.
    freeze: Option<f32>,
    /// Entity.getIsSubmerged (eyes in water or lava) and isUnderWater (eyes in water).
    submerged: bool,
    under: bool,
    /// PokemonEntity.MOVING: it moved over 0.005 * 1/0.6 blocks a tick (walkDist, or flyDist in a flying pose).
    walking: bool,
    flying_move: bool,
    /// getDeltaMovement as the server last sent it, for q.pitch_tilt.
    velocity: [f64; 3],
    /// Pokemon.effectiveScale.
    size: f32,
    /// Pokemon.scaleModifier before baby and alpha adjustments.
    intrinsic: f32,
    /// PokemonEntity.isBattling (server_tick).
    battling: bool,
    below: Vec<Below>,
}

#[derive(Clone, Copy)]
struct QuirkState {
    next: f64,
    anim: usize,
    start: f64,
    end: f64,
}

/// One Pokémon entity's animation state (PosableState).
struct Ent {
    species: String,
    info: Option<Info>,
    seen: Instant,
    cry_pending: bool,
    cry_at: Option<f64>,
    poser: usize,
    pose: Option<usize>,
    /// The pose being left: index, start and length of the crossfade, in seconds.
    prev: Option<(usize, f64, f64)>,
    quirks: Vec<QuirkState>,
    /// The primary quirk animation playing (PosableState.primaryAnimation): it, its start and its curve.
    primary: Option<(Arc<Animation>, f64, u8)>,
    /// The q.bedrock_stateful animations play_animation started (activeAnimations), with their start.
    active: Vec<(Arc<Animation>, f64)>,
    /// The animation seconds effect keyframes last ran up to.
    fx_t: Option<f64>,
    /// PosableState.poseParticles: the particle keyframes running, each storm living while its flag holds.
    pfx: Vec<(FxKey, Arc<AtomicBool>)>,
    /// PitchTiltAnimation's PREVIOUS_ANGLE.
    tilt: f32,
    /// Where it was at the last look-up, and the client tick then, for MOVING.
    last_pos: Option<([f64; 3], u32)>,
}

impl Drop for Ent {
    /// Its pose particles end with it, so a later frame doesn't start them twice.
    fn drop(&mut self) {
        for (_, alive) in &self.pfx {
            alive.store(false, Ordering::Relaxed);
        }
    }
}

/// BedrockParticleKeyframe.isSameAs: the effect, locator and seconds.
type FxKey = (String, String, u64);

/// Runs effect keyframe `fx` at `secs` for entity `id` (BedrockParticleKeyframe.run, BedrockSoundKeyframe.run):
/// a particle effect not already running starts, a sound plays at the entity on the next client tick.
fn run_fx(id: u32, secs: f64, fx: &Fx, pfx: &mut Vec<(FxKey, Arc<AtomicBool>)>) {
    match fx {
        Fx::Sound(s) => FX_SOUNDS.lock().unwrap_or_else(|e| e.into_inner()).push((id, s.clone())),
        Fx::Particle(e, l) => {
            let key = (e.clone(), l.clone(), secs.to_bits());
            if pfx.iter().any(|p| p.0 == key) {
                return;
            }
            let alive = Arc::new(AtomicBool::new(true));
            crate::particles::play_kept(id, e, l, alive.clone());
            pfx.push((key, alive));
        }
    }
}

/// Animation sound keyframes waiting for the client tick: the entity and the sound.
static FX_SOUNDS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

/// PokemonLuminance.getLuminance's form light (extractFormLightLevel): the matching form's lightingData, else the
/// species'; LAND glows out of water, UNDERWATER only under it, BOTH either way.
fn light_level(species: &str, aspects: &[String], under: bool) -> (u8, u32) {
    let Some((_, base, forms, colours)) = lighting::LIGHTING.iter().find(|l| l.0 == species) else { return (0, 0) };
    let light = forms.iter().find(|f| f.0.iter().any(|a| aspects.iter().any(|x| x == a))).map_or(*base, |f| f.1);
    // the colour of the glowing layer the look resolves to: the most specific variation whose aspects all hold
    let rgb = colours
        .iter()
        .filter(|c| c.0.iter().all(|a| aspects.iter().any(|x| x == a)))
        .max_by_key(|c| c.0.len())
        .map_or(0xFFFFFF, |c| c.1);
    match light {
        Some((level, mode)) if (mode == 2 || (mode == 1) == under) => (level, rgb),
        _ => (0, rgb),
    }
}

/// The `visuals` hook: Pokémon whose form gives light light their surroundings, as Cobblemon does with
/// LambDynamicLights, tinted by the glowing layer's colour. Horizon takes 8 lights per mod, so the nearest 8.
pub fn visuals(host: &dyn ClientHost, lights: &mut Vec<mod_api::ColoredLight>) {
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let Some(me) = player.position(host) else { return };
    let level = player.level(host);
    let darken = level.and_then(|l| l.get_sky_darken(host)).unwrap_or(0);
    let mut found: Vec<(f64, [f64; 3], u8, u32, f32)> = ents(|m| {
        m.iter()
            .filter(|(_, e)| e.seen.elapsed().as_millis() < 500)
            .filter_map(|(id, e)| {
                let i = e.info.as_ref()?;
                let (level, rgb) = light_level(&e.species, &i.aspects, i.under);
                (level > 0).then_some((*id, level, rgb, i.size))
            })
            .collect::<Vec<_>>()
    })
    .into_iter()
    .filter_map(|(id, level, rgb, size)| {
        let p = host.entity(id)?.position(host)?;
        let at = [p[0], p[1] + 0.5 * size.max(0.5) as f64, p[2]];
        let d = (0..3).map(|k| (at[k] - me[k]).powi(2)).sum::<f64>();
        (d < 31.0 * 31.0).then_some((d, at, level, rgb, size))
    })
    .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    lights.extend(visible_lights(found.into_iter().map(|(_, at, glow, rgb, _)| {
        // LambDynamicLights raises the block light to `glow`, so it only shows where the world is darker: under the
        // daytime sky (sky light less the sky darkening) it adds nothing. Horizon's lights add on top of the world's,
        // so the strength is the part of `glow` above that ambient light (radius = glow, as a held torch).
        let pos = [at[0].floor() as i32, at[1].floor() as i32, at[2].floor() as i32];
        let read = |layer| level.and_then(|l| l.brightness(host, layer, pos)).unwrap_or(0);
        let ambient = (read(mod_api::LightLayer::Sky) - darken).max(read(mod_api::LightLayer::Block)).clamp(0, 15);
        (at, glow, rgb, ambient)
    })));
}

// Budget only the lights we actually submit. Keep the brightness reads lazy.
fn visible_lights(candidates: impl Iterator<Item = ([f64; 3], u8, u32, i32)>) -> impl Iterator<Item = mod_api::ColoredLight> {
    candidates.filter_map(|(at, glow, rgb, ambient)| {
        if i32::from(glow) <= ambient || glow == 0 { return None; }
        let strength = (i32::from(glow) - ambient) as f32 / f32::from(glow);
        Some(mod_api::ColoredLight::new(at, rgb, f32::from(glow).clamp(1.0, 16.0), strength))
    }).take(8)
}

#[test]
fn daylight_does_not_consume_a_light_slot() {
    let candidates = (0..20).map(|i| {
        assert!(i < 16, "stop looking after eight active lights");
        ([0.0; 3], 11, 0xFF8309, if i < 8 { 11 } else { 0 })
    });
    assert_eq!(visible_lights(candidates).count(), 8);
}

static ENTS: Mutex<Option<HashMap<u32, Ent>>> = Mutex::new(None);

fn ents<R>(f: impl FnOnce(&mut HashMap<u32, Ent>) -> R) -> R {
    f(ENTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// The camera and the Pokémon under the crosshair, with its squared distance.
#[derive(Clone)]
struct View {
    yaw: f32,
    pitch: f32,
    challenge: Option<Text>,
    backdrop: Option<mod_api::RenderTypeRef>,
    ball: Option<mod_api::RenderTypeRef>,
    target: Option<(u32, f64)>,
    range2: f64,
    nearby: Option<Arc<HashMap<u32, (f64, Option<mod_api::RenderTypeRef>)>>>,
    /// Battle plates by entity: the squared distance and the fighter's battle view.
    plates: Option<Arc<HashMap<u32, (f64, Value)>>>,
    white: Option<mod_api::RenderTypeRef>,
}

/// A white pixel, tinted into the plates' bars.
fn white_pixel(host: &mut dyn ClientHost) -> Option<mod_api::RenderTypeRef> {
    static CACHE: Mutex<Option<mod_api::RenderTypeRef>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.is_none() {
        let id = mod_api::Identifier::parse("cobblemon:plate_pixel").ok()?;
        host.create_dynamic_texture(&id, 1, 1, &[255; 4]).ok()?;
        *cache = Some(host.render_assets().entity_translucent(&id));
    }
    *cache
}

fn battle_plates(eye: [f64; 3]) -> HashMap<u32, (f64, Value)> {
    if !crate::config::settings().battleExtras || crate::config::get().battlePlates == 0 { return HashMap::new(); }
    let fighters = crate::battle::ui::fighters();
    ents(|m| fighters.into_iter().filter_map(|(id, mon)| {
        let (p, _) = m.get(&id)?.last_pos?;
        let d2 = (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>();
        (d2 <= 4096.0).then_some((id, (d2, mon)))
    }).collect())
}

static VIEW: Mutex<Option<View>> = Mutex::new(None);

pub(crate) fn indicator_ball(style: i32) -> &'static str {
    crate::essentials_api::hooks().map_or("poke_ball", |api| (api.style)(style))
}

pub(crate) fn species_of(entity: u32) -> Option<String> {
    ents(|m| m.get(&entity).map(|e| e.species.to_string()))
}

/// The label distance in blocks as a squared range; 0 has no limit.
fn label_range2(distance: i32) -> f64 {
    if distance <= 0 { f64::INFINITY } else { (distance.min(64) as f64).powi(2) }
}

fn plate_range(enabled: bool, aimed_only: bool, distance: i32, aimed: bool, d2: f64) -> bool {
    (aimed || (enabled && !aimed_only))
        && d2 <= if enabled { label_range2(distance) } else { 4096.0 }
}

#[test]
fn catch_plate_range_keeps_default_target_behavior_and_includes_boundary() {
    assert!(plate_range(false, false, 5, true, 4096.0));
    assert!(!plate_range(false, false, 5, false, 1.0));
    assert!(!plate_range(true, true, 5, false, 1.0));
    assert!(!plate_range(true, false, 5, true, 25.01));
    assert!(plate_range(true, false, 5, false, 25.0));
    assert!(!plate_range(true, false, 5, false, f64::NAN));
    assert!(plate_range(true, false, 0, false, 1.0e6));
}

fn label_ball(host: &mut dyn ClientHost, target: u32) -> Option<mod_api::RenderTypeRef> {
    let config = crate::config::get();
    if !config.catchIndicator || !crate::config::settings().displayEntityNameLabel { return None; }
    let species = ents(|m| m.get(&target).map(|e| e.species.clone()))?;
    let team = if config.indicatorPartyBall { crate::party::client::mons() } else { Vec::new() };
    let api = crate::essentials_api::hooks()?;
    let path = (api.icon_path)(config.indicatorStyle, &species, &team);
    (api.icon)(host, &path)
}

/// A single black pixel at the user's background opacity. Dynamic textures
/// and their render types survive reloads. A refused upload leaves plain text.
fn label_background(host: &mut dyn ClientHost) -> Option<mod_api::RenderTypeRef> {
    static CACHE: Mutex<Option<(u8, mod_api::RenderTypeRef)>> = Mutex::new(None);
    let alpha = (host.gui_options().background_color(0.25) >> 24) as u8;
    if alpha == 0 { return None; }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((a, ty)) = *cache {
        if a == alpha { return Some(ty); }
    }
    let id = mod_api::Identifier::parse("cobblemon:nametag_background").ok()?;
    let pixel = [0, 0, 0, alpha];
    if cache.is_some() {
        host.update_dynamic_texture(&id, 1, 1, &pixel).ok()?;
    } else {
        host.create_dynamic_texture(&id, 1, 1, &pixel).ok()?;
    }
    let ty = host.render_assets().entity_translucent(&id);
    *cache = Some((alpha, ty));
    Some(ty)
}

fn label_corners(width: f32, y: f32) -> [[f32; 3]; 4] {
    let x = width * 0.5 + 1.0;
    let (top, bottom) = (y - 1.0, y + 9.0);
    [[-x, top, -0.01], [-x, bottom, -0.01], [x, bottom, -0.01], [x, top, -0.01]]
}

/// Parameters belonging to exactly one DrawContext::entity call.
pub(crate) enum GuiRequest {
    Pokemon { species: String, aspects: Vec<String>, tint: u32, place: Option<GuiPlace> },
    Npc { resource: String, aspects: Vec<String>, place: GuiPlace },
}

/// How Cobblemon's GUI code puts a Pokémon on a screen.
#[derive(Clone, Copy)]
pub(crate) enum GuiFrame {
    /// `drawPosablePortrait(scale)`: the PORTRAIT pose, turned 32° (the other way when `reversed`), placed by the
    /// poser's portrait transform.
    Portrait { scale: f32, reversed: bool },
    /// `drawProfilePokemon(scale, rotation, profileTransformType)`: `rot` is the rotation's Euler XYZ degrees
    /// (`fromEulerXYZDegrees`), `pose` the pose type (PROFILE).
    Profile { scale: f32, rot: [f32; 3], kind: ProfileKind, pose: &'static str },
}

/// ProfileTransformType: which of the poser's profile transforms places the model; `None` only moves it back,
/// sized by the form's baseScale when `base_scale` (applyBaseScale).
#[derive(Clone, Copy)]
pub(crate) enum ProfileKind {
    Profile,
    Pokedex,
    Summary,
    None { base_scale: bool },
}

/// A Cobblemon GUI draw: the scissor box `clip` (GUI pixels), the pose stack's origin `at` when the draw function
/// is called (the caller's translate), `frame`, and whether its animations play (a non-zero partialTicks).
#[derive(Clone, Copy)]
pub(crate) struct GuiPlace {
    pub clip: [f32; 4],
    pub at: [f32; 2],
    pub frame: GuiFrame,
    pub animate: bool,
}

impl GuiPlace {
    /// Where the picture-in-picture box puts the entity's feet: its centre.
    fn delta(&self) -> [f32; 2] {
        [self.at[0] - (self.clip[0] + self.clip[2]) / 2.0, self.at[1] - (self.clip[1] + self.clip[3]) / 2.0]
    }
}

// Native Horizon c666da0 calls EntityRenderer::submit synchronously inside
// native_draw_entity. All temporary GuiEntity::Kind mobs share u32::MAX, so
// the invocation, not the mob ID or its age, identifies this preview.
thread_local! {
    static GUI: std::cell::RefCell<Option<GuiRequest>> = const { std::cell::RefCell::new(None) };
}

fn in_gui<R>(request: GuiRequest, draw: impl FnOnce() -> R) -> R {
    struct Restore(Option<GuiRequest>);
    impl Drop for Restore {
        fn drop(&mut self) {
            GUI.set(self.0.take());
        }
    }

    // Release the borrow before calling into the engine. A failed, clipped
    // or nested draw always restores its caller's scope, even during unwind.
    let _restore = Restore(GUI.replace(Some(request)));
    draw()
}

pub(crate) fn draw_gui(d: &mut dyn mod_api::DrawContext, request: GuiRequest, view: mod_api::GuiEntityView) {
    let kind = match &request {
        GuiRequest::Pokemon { species, .. } => format!("cobblemon:{species}"),
        GuiRequest::Npc { .. } => crate::npc::KIND.to_owned(),
    };
    let entity = mod_api::GuiEntity::Kind { kind, data: Compound::new() };
    let _ = in_gui(request, || d.entity(&entity, view));
}

/// Draws `species` with `aspects`, every texture multiplied by `tint` (0x000000 is SizeWidget's black silhouette).
pub(crate) fn gui_model(d: &mut dyn mod_api::DrawContext, species: &str, aspects: &[String], tint: u32, view: mod_api::GuiEntityView) {
    draw_gui(d, GuiRequest::Pokemon { species: species.into(), aspects: aspects.to_vec(), tint, place: None }, view);
}

/// Draws `species` with `aspects` as Cobblemon's GUI code does (drawPosablePortrait / drawProfilePokemon), cut off
/// at `place.clip`, every texture times `tint`.
pub(crate) fn gui_pokemon(d: &mut dyn mod_api::DrawContext, species: &str, aspects: &[String], tint: u32, place: GuiPlace) {
    let c = place.clip;
    if c[2] <= c[0] || c[3] <= c[1] {
        return;
    }
    // One GUI pixel to a block with the feet at the box's centre (a wolf-sized box: GuiEntity::Kind's template is
    // 0.85 high), so submit can redo Cobblemon's GUI matrices in GUI pixels from there.
    let view = mod_api::GuiEntityView::new(c, 1.0, -0.425, mod_api::GuiEntityLook::Turned { yaw: 0.0, pitch: 0.0 });
    draw_gui(d, GuiRequest::Pokemon { species: species.into(), aspects: aspects.to_vec(), tint, place: Some(place) }, view);
}

/// PoseType, in its order.
const POSE_TYPES: [&str; 14] = ["STAND", "WALK", "SLEEP", "HOVER", "FLY", "FLOAT", "SWIM", "GLIDE", "SHOULDER_LEFT", "SHOULDER_RIGHT", "PROFILE", "PORTRAIT", "OPEN", "NONE"];

/// PokemonInfoWidget's poseList: each pose's first type, shoulder poses left out, in PoseType's order.
pub(crate) fn gui_poses(species: &str, aspects: &[String]) -> Vec<&'static str> {
    let Some(all) = LOADED.read().ok().and_then(|l| l.clone()) else { return vec!["PROFILE"] };
    let Some(look) = all.look(species, aspects) else { return vec!["PROFILE"] };
    let mut list: Vec<usize> = look.poser.poses.iter().filter_map(|p| p.types.iter().filter_map(|t| POSE_TYPES.iter().position(|x| x == t)).min()).filter(|&i| !(8..=9).contains(&i)).collect();
    list.sort_unstable();
    list.dedup();
    if list.is_empty() {
        return vec!["PROFILE"];
    }
    list.into_iter().map(|i| POSE_TYPES[i]).collect()
}

/// A screen's cry (PokemonInfoWidget.playCry): the species and when, on the GUI clock.
static GUI_CRY: Mutex<Option<(String, f64)>> = Mutex::new(None);

/// Plays `species`' cry animation on the animated screen model showing it.
pub(crate) fn gui_cry(species: &str) {
    let now = GUI_CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64();
    *GUI_CRY.lock().unwrap_or_else(|e| e.into_inner()) = Some((species.to_string(), now));
}

/// PokemonGUIAnimationStyle: whether a screen animates a Pokémon, `selected` counting for ANIMATE_SELECTED.
pub(crate) fn gui_animates(style: &str, selected: bool) -> bool {
    match style {
        "ALWAYS_ANIMATE" => true,
        "ANIMATE_SELECTED" => selected,
        _ => false,
    }
}

fn take_gui(species: &str) -> Option<(Vec<String>, u32, Option<GuiPlace>)> {
    GUI.with_borrow_mut(|slot| {
        if !matches!(slot.as_ref(), Some(GuiRequest::Pokemon { species: s, .. }) if s == species) {
            return None;
        }
        let GuiRequest::Pokemon { aspects, tint, place, .. } = slot.take()? else { return None };
        Some((aspects, tint, place))
    })
}

pub(crate) fn take_gui_npc() -> Option<(String, Vec<String>, GuiPlace)> {
    GUI.with_borrow_mut(|slot| {
        if !matches!(slot.as_ref(), Some(GuiRequest::Npc { .. })) {
            return None;
        }
        let GuiRequest::Npc { resource, aspects, place } = slot.take()? else { return None };
        Some((resource, aspects, place))
    })
}

/// The clock GUI animations run on (a screen entity is never ticked).
pub(crate) static GUI_CLOCK: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// DebugKeybindings' edits of each species' portraitScale / portraitTranslation (Cobblemon edits the loaded model).
static PORTRAIT_EDITS: Mutex<Option<HashMap<String, (f32, [f32; 3])>>> = Mutex::new(None);

/// Applies `f` to the species' portrait scale and translation, starting from its poser file's; returns the new ones.
pub(crate) fn edit_portrait(species: &str, f: impl FnOnce(&mut (f32, [f32; 3]))) -> (f32, [f32; 3]) {
    let base = LOADED.read().ok().and_then(|l| l.clone()).and_then(|all| all.look(species, &[])).map_or(Frames::DEFAULT.portrait, |l| l.poser.frames.portrait);
    let mut edits = PORTRAIT_EDITS.lock().unwrap();
    let v = edits.get_or_insert_with(HashMap::new).entry(species.into()).or_insert(base);
    f(v);
    *v
}

/// Cobblemon's GUI matrices from the picture-in-picture box's centre to the model's own frame, `frames` being the
/// poser's placings and `base_scale` the form's.
pub(crate) fn gui_place(draw: &mut dyn BlockEntityDrawContext, place: &GuiPlace, frames: &Frames, base_scale: f32) {
    // The box draws the entity at its centre turned to face the viewer (feet at -y): turning it back gives GUI
    // space (+x right, +y down, +z towards the viewer), then the caller's origin.
    let [dx, dy] = place.delta();
    draw.scale([-1.0, -1.0, -1.0]);
    draw.translate([dx, dy, 0.0]);
    // The box lights with Lighting.ENTITY_IN_UI where Cobblemon sets its own lights, which leave every face
    // turned at all towards the viewer at full brightness. A depth-only shear (z' = 0.268y + 0.1z, nothing moves
    // on screen) turns those faces' normals into ENTITY_IN_UI's fully lit cone instead.
    draw.rotate_about([1.0, 0.0, 0.0], 15.134732, [0.0; 3]);
    draw.scale([1.0, 1.0356025, 0.09656215]);
    draw.rotate_about([1.0, 0.0, 0.0], -1.444659, [0.0; 3]);
    match place.frame {
        GuiFrame::Portrait { scale, reversed } => {
            const PORTRAIT_DIAMETER: f32 = 28.0; // BattleOverlay.PORTRAIT_DIAMETER, whoever calls
            let r = if reversed { -1.0 } else { 1.0 };
            let (ps, t) = frames.portrait;
            draw.translate([0.0, PORTRAIT_DIAMETER + 2.0, 0.0]);
            draw.scale([scale, scale, -scale]);
            draw.translate([0.0, -PORTRAIT_DIAMETER / 18.0, 0.0]);
            draw.translate([t[0] * r, t[1] + 1.5 * ps, t[2] - 4.0]);
            draw.scale([ps, ps, 1.0 / ps]);
            draw.rotate_about([0.0, 1.0, 0.0], -32.0 * r, [0.0; 3]);
            draw.rotate_about([1.0, 0.0, 0.0], 5.0, [0.0; 3]);
        }
        GuiFrame::Profile { scale, rot, kind, pose } => {
            draw.scale([scale, scale, -scale]);
            let placing = match kind {
                ProfileKind::Profile => Some(frames.profile),
                ProfileKind::Pokedex => Some(frames.pokedex),
                ProfileKind::Summary => Some(frames.summary),
                ProfileKind::None { base_scale: b } => {
                    draw.translate([0.0, 0.0, -4.0]);
                    if b {
                        draw.scale([base_scale, base_scale, 1.0 / base_scale]);
                    }
                    None
                }
            };
            if let Some((ps, t)) = placing {
                draw.translate([t[0], t[1] + 1.5 * ps, t[2] - 4.0]);
                draw.scale([ps, ps, 1.0 / ps]);
            }
            // NPC drawProfile uses portrait rotation order. Pokémon drawProfilePokemon uses Euler XYZ.
            if pose == "PORTRAIT" {
                draw.rotate_about([0.0, 1.0, 0.0], rot[1], [0.0; 3]);
                draw.rotate_about([1.0, 0.0, 0.0], rot[0], [0.0; 3]);
            } else {
                draw.rotate_about([1.0, 0.0, 0.0], rot[0], [0.0; 3]);
                draw.rotate_about([0.0, 1.0, 0.0], rot[1], [0.0; 3]);
            }
            draw.rotate_about([0.0, 0.0, 1.0], rot[2], [0.0; 3]);
        }
    }
    // Cobblemon's models have their root at the feet; this port's sit 24 texels down, for LivingEntityRenderer.
    draw.translate([0.0, -1.5, 0.0]);
}
/// Entity.isDusk for the client's level, set each tick.
static DUSK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The shiny Pokémon entities the client draws, each with whether it is someone's, and the one under the
/// crosshair (for the shiny sparkles, particles::shiny_tick).
pub fn shinies() -> (Vec<(u32, bool)>, Option<u32>) {
    let list = ents(|m| m.iter().filter_map(|(id, e)| e.info.as_ref().filter(|i| i.aspects.iter().any(|a| a == "shiny")).map(|i| (*id, i.owned))).collect());
    (list, VIEW.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|v| v.target).map(|t| t.0))
}

/// The Pokémon entities drawn lately with their aspects (for the aspect particles, particles::honey).
pub fn drawn_aspects() -> Vec<(u32, Vec<String>)> {
    ents(|m| m.iter().filter_map(|(id, e)| e.info.as_ref().map(|i| (*id, i.aspects.clone()))).collect())
}

/// Whether render.rs draws entity `id` as a Pokémon (so particles wait for its posed locators).
pub fn known(id: u32) -> bool {
    ents(|m| m.contains_key(&id))
}

/// Whether the client knows entity `id` to be battling (PokemonEntity.isBattling).
pub fn battling(id: u32) -> bool {
    ents(|m| m.get(&id).and_then(|e| e.info.as_ref()).is_some_and(|i| i.battling))
}

pub fn client_tick(host: &mut dyn ClientHost) {
    crate::ball::client_tick(host);
    // BedrockSoundKeyframe: entity.level().playLocalSound(entity, sound, NEUTRAL, 1, 1)
    for (id, sound) in std::mem::take(&mut *FX_SOUNDS.lock().unwrap_or_else(|e| e.into_inner())) {
        if let Some(at) = host.entity(id).and_then(|e| e.position(&*host)) {
            host.play_local_sound(&mod_api::SoundPlay::at(&sound, mod_api::SoundSource::Neutral, at), 0);
        }
    }
    static TICK: AtomicU32 = AtomicU32::new(0);
    // every 5 ticks, so a Pokémon falls asleep or takes off within a quarter second
    let tick = TICK.fetch_add(1, Ordering::Relaxed);
    let every = tick % 5 == 0;
    // Entity.isDusk: dayTime % 24000 in 12000..=13000
    let dusk = host.clock().is_some_and(|c| (12000..=13000).contains(&c.day_time.rem_euclid(24000)));
    DUSK.store(dusk, Ordering::Relaxed);
    let ids: Vec<u32> = ents(|m| {
        m.retain(|_, e| e.seen.elapsed().as_secs() < 5);
        m.iter().filter(|(_, e)| every || e.info.is_none()).map(|(id, _)| *id).collect()
    });
    for id in ids {
        let Some(c) = RENDER.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten() else { continue };
        let aspects = match c.get(&"a".into()) {
            Some(Tag::String(s)) => s.to_string_lossy().split(',').filter(|a| !a.is_empty()).map(String::from).collect(),
            _ => vec![],
        };
        let level = match c.get(&"l".into()) { Some(Tag::Int(l)) => *l, _ => 0 };
        let mark = match c.get(&"m".into()) { Some(Tag::String(s)) => s.to_string_lossy().to_string(), _ => String::new() };
        let owned = matches!(c.get(&"o".into()), Some(Tag::Byte(1)));
        let freeze = match c.get(&"f".into()) { Some(Tag::Float(f)) if f32::from_bits(*f) >= 0.0 => Some(f32::from_bits(*f)), _ => None };
        let state = match c.get(&"s".into()) { Some(Tag::Byte(b)) => *b as u8, _ => 0 };
        let size = match c.get(&"z".into()) { Some(Tag::Float(z)) if f32::from_bits(*z) > 0.0 => f32::from_bits(*z), _ => 1.0 };
        let intrinsic = match c.get(&"i".into()) {
            Some(Tag::Float(i)) if f32::from_bits(*i).is_finite() && f32::from_bits(*i) > 0.0 => f32::from_bits(*i),
            _ => size, // Older attachments only have effective scale.
        };
        let battling = matches!(c.get(&"b".into()), Some(Tag::Byte(1)));
        let ent = host.entity(id);
        let eye = ent.and_then(|e| e.eye_fluid(&*host)).flatten();
        let (under, submerged) = (eye.as_deref() == Some("minecraft:water"), matches!(eye.as_deref(), Some("minecraft:water" | "minecraft:lava")));
        let pos = ent.and_then(|e| e.position(&*host));
        let velocity = ent.and_then(|e| e.velocity(&*host)).unwrap_or([0.0; 3]);
        let below = below(host, ent, pos);
        ents(|m| if let Some(e) = m.get_mut(&id) {
            e.cry_pending |= e.info.is_none() && owned;
            // Entity.move adds 0.6 of each step to walkDist (horizontal) and flyDist (3D); MOVING when that grew over 0.005 a tick
            let (mut walking, mut flying_move) = e.info.as_ref().map_or((false, false), |i| (i.walking, i.flying_move));
            if let (Some(p), Some((old, at))) = (pos, e.last_pos) {
                let ticks = tick.wrapping_sub(at).max(1) as f64;
                let d = [p[0] - old[0], p[1] - old[1], p[2] - old[2]];
                let h = (d[0] * d[0] + d[2] * d[2]).sqrt();
                walking = h * 0.6 / ticks > 0.005;
                flying_move = (h * h + d[1] * d[1]).sqrt() * 0.6 / ticks > 0.005;
            }
            e.last_pos = pos.map(|p| (p, tick));
            e.info = Some(Info { state, aspects, level, mark, owned, freeze, submerged, under, walking, flying_move, velocity, size, intrinsic, battling, below });
        });
    }
    let view = host.camera().map(|cam| {
        let eye = [cam.position[0], cam.position[1] + cam.eye_height as f64, cam.position[2]];
        let target = match host.crosshair_target() {
            Some(CrosshairTarget::Entity { entity, .. }) => entity.position(&*host).map(|p| {
                (entity.id(), (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>())
            }),
            _ => None,
        };
        let status = target.and_then(|(id, _)| RENDER.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten());
        let target = target.filter(|_| !status.as_ref().is_some_and(|c| display_status(c) & HIDDEN != 0));
        let challenge = (status.as_ref().is_some_and(challenge_allowed) && !crate::battle::ui::battle_active())
            .then(|| Text::translate("cobblemon.challenge_label", vec![crate::battle::ui::key_name(&*host)]));
        let cfg = crate::config::get();
        let range2 = if cfg.catchIndicator { label_range2(cfg.indicatorDistance) } else { 4096.0 };
        // Extra plates never become interaction targets. Use the most recent
        // entity tick for candidate positions, then recheck server visibility.
        let nearby = if let Some(api) = crate::essentials_api::hooks()
            && cfg.catchIndicator && !cfg.indicatorTargetOnly && crate::config::settings().displayEntityNameLabel {
            let candidates: Vec<_> = ents(|m| m.iter().filter_map(|(&id, e)| {
                if target.is_some_and(|t| t.0 == id) { return None; }
                let (p, at) = e.last_pos?;
                if tick.wrapping_sub(at) > 5 { return None; }
                let d2 = (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>();
                plate_range(true, false, cfg.indicatorDistance, false, d2).then_some((id, d2, e.species.clone()))
            }).collect());
            let team = if cfg.indicatorPartyBall { crate::party::client::mons() } else { Vec::new() };
            let mut sprites = HashMap::new();
            let mut labels = HashMap::new();
            for (id, d2, species) in candidates {
                let Some(data) = RENDER.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten() else { continue };
                if display_status(&data) & HIDDEN != 0 { continue; }
                let path = (api.icon_path)(cfg.indicatorStyle, &species, &team);
                let sprite = *sprites.entry(path.clone()).or_insert_with(|| (api.icon)(host, &path));
                labels.insert(id, (d2, sprite));
            }
            Some(Arc::new(labels))
        } else { None };
        let plates = battle_plates(eye);
        let white = (!plates.is_empty()).then(|| white_pixel(host)).flatten();
        let backdrop = (!plates.is_empty() || status.as_ref().and(target).is_some() || nearby.as_ref().is_some_and(|m| !m.is_empty()))
            .then(|| label_background(host)).flatten();
        let ball = status.as_ref().and(target).and_then(|(id, _)| label_ball(host, id));
        View { yaw: cam.yaw, pitch: cam.pitch, target, challenge, backdrop, ball, nearby, range2, plates: (!plates.is_empty()).then(|| Arc::new(plates)), white }
    });
    *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = view;
}

/// The blocks at blockPosition().below(1..=DEPTH) that isStandingOn counts: not air and a full collision cube.
fn below(host: &dyn ClientHost, ent: Option<mod_api::EntityRef>, pos: Option<[f64; 3]>) -> Vec<Below> {
    let (Some(level), Some(p)) = (ent.and_then(|e| e.level(host)), pos) else { return vec![] };
    let tags = TAGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (1..=DEPTH.load(Ordering::Relaxed) as i32).map(|d| {
        let at = [p[0].floor() as i32, p[1].floor() as i32 - d, p[2].floor() as i32];
        let cube = at.map(f64::from);
        let cube = [cube[0], cube[1], cube[2], cube[0] + 1.0, cube[1] + 1.0, cube[2] + 1.0];
        let probe = [cube[0] + 0.25, cube[1] + 0.25, cube[2] + 0.25, cube[0] + 0.75, cube[1] + 0.75, cube[2] + 0.75];
        let full = level.collision_boxes(host, probe).is_some_and(|b| b.contains(&cube));
        let block = level.block_state(host, at)?.block();
        full.then(|| (block.id(host).to_string(), tags.iter().filter(|t| host.block_in_tag(block, t) == Some(true)).cloned().collect()))
    }).collect()
}

// ---- one-shot animations (PlayPosableAnimationPacket) ----

pub const ANIM: &str = "cobblemon:pokemon_animation";

/// Server: every player sees entity `entity` play the evolution animation (Evolution.evolutionAnimation, sent to
/// the players within 128 blocks). Its own particle effect (`cobblemon:evo_particles` at `middle`) starts with it on
/// the client; the server plays its sound (`evolution.full`).
pub fn play_evolution(host: &mut dyn ServerHost, entity: u32) {
    send_anim(host, entity, &format!("{entity} evolution"));
}

fn send_anim(host: &mut dyn ServerHost, entity: u32, text: &str) {
    let at = host.entity(entity).and_then(|e| e.position(&*host));
    for p in host.players().server_players() {
        let near = match (at, p.entity().position(&*host)) {
            (Some(a), Some(b)) => (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>() <= 128.0 * 128.0,
            _ => true,
        };
        if near {
            let _ = p.send_payload(host, &mod_api::PayloadId(ANIM.into()), mod_api::PayloadBytes(text.as_bytes().to_vec()));
        }
    }
}

/// Server: the players within 128 blocks see entity `entity` play the first of `names` its poser has
/// (PlayPosableAnimationPacket, PosableState.addFirstAnimation).
pub fn play_animation(host: &mut dyn ServerHost, entity: u32, names: &[&str]) {
    send_anim(host, entity, &format!("{entity} anim {}", names.join(",")));
}

/// bedrock/generic/animations/evolution.animation.json (animation.evolution.evolution, 12 s): spins, lifts and
/// shrinks root_part.
/// Its timeline's q.evo_glow_time is a no-op in Cobblemon too.
fn evolution_animation() -> &'static Animation {
    static A: std::sync::OnceLock<Animation> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let v: Value = serde_json::from_str(include_str!("../assets/cobblemon/bedrock/generic/animations/evolution.animation.json")).unwrap_or_default();
        load_animation(&v["animations"]["animation.evolution.evolution"])
    })
}

/// bedrock/generic/animations/moves and Body Slam's squish in the parent folder: action effects' animations, by
/// `animation.<group>.<name>`, played as stateful ones.
fn move_animation(name: &str) -> Option<Arc<Animation>> {
    static A: std::sync::OnceLock<HashMap<String, Arc<Animation>>> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        [
            include_str!("../assets/cobblemon/bedrock/generic/animations/squish.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/aerialace.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/amnesia.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/bodyslam.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/bulldoze.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/closecombat.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/doubleteam.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/flamecharge.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/flamewheel.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/growl.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/minimize.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/nastyplot.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/playrough.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/psychic.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/quickattack.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/seismictoss.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/stomp.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/stringshot.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/tackle.animation.json"),
            include_str!("../assets/cobblemon/bedrock/generic/animations/moves/tailwhip.animation.json"),
        ]
        .iter()
        .filter_map(|f| serde_json::from_str::<Value>(f).ok())
        .flat_map(|v| v["animations"].as_object().cloned().unwrap_or_default())
        .map(|(n, a)| (n, Arc::new(load_animation(&a))))
        .collect()
    })
    .get(name)
    .cloned()
}

/// Entities told to play the evolution, with the animation seconds of their first frame (None until it is drawn).
static EVOLVING: Mutex<Vec<(u32, Option<f64>, Instant)>> = Mutex::new(Vec::new());

/// The animation seconds `entity` started evolving at, set at its first frame (`now`).
fn evolving(entity: u32, now: f64) -> Option<f64> {
    let mut all = EVOLVING.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|e| e.2.elapsed().as_secs() < 15);
    all.iter_mut().find(|e| e.0 == entity).map(|e| *e.1.get_or_insert(now))
}

fn take_playing(id: u32) -> Option<Vec<String>> {
    let mut all = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
    let i = all.iter().position(|e| e.0 == id)?;
    Some(all.remove(i).1)
}

/// PosableState.setPose's particles: those in neither the new pose nor an active animation stop, and the new
/// pose's at 0 s start now.
fn set_pose_fx(id: u32, pose: &Pose, active: &[(Arc<Animation>, f64)], pfx: &mut Vec<(FxKey, Arc<AtomicBool>)>) {
    let bedrock = || pose.motions.iter().filter_map(|(_, m)| match m { Motion::Bedrock(a) => Some(a), _ => None });
    let kept: Vec<FxKey> = bedrock().chain(active.iter().map(|a| &a.0)).flat_map(|a| &a.effects)
        .filter_map(|(s, fx)| match fx { Fx::Particle(e, l) => Some((e.clone(), l.clone(), s.to_bits())), Fx::Sound(_) => None })
        .collect();
    pfx.retain(|(k, alive)| {
        let keep = kept.contains(k);
        if !keep {
            alive.store(false, Ordering::Relaxed);
        }
        keep
    });
    for (s, fx) in bedrock().flat_map(|a| &a.effects).filter(|(s, fx)| *s == 0.0 && matches!(fx, Fx::Particle(..))) {
        run_fx(id, *s, fx, pfx);
    }
}

/// Animations the server asked entities to play (play_animation), taken at the entity's next frame.
static PLAYING: Mutex<Vec<(u32, Vec<String>, Instant)>> = Mutex::new(Vec::new());

pub struct AnimHandler;

impl mod_api::IPayloadHandler for AnimHandler {
    fn handle(&self, payload: mod_api::PayloadBytes, _: &mut dyn mod_api::IPayloadContext) -> Result<(), mod_api::PayloadHandleError> {
        let text = String::from_utf8_lossy(&payload.0);
        let mut w = text.split(' ');
        let (id, kind) = (w.next().map(str::parse::<u32>), w.next());
        if let (Some(Ok(id)), Some("anim"), Some(names)) = (&id, kind, w.next()) {
            let mut all = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|e| e.2.elapsed().as_secs() < 5);
            all.push((*id, names.split(',').map(String::from).collect(), Instant::now()));
        }
        if let (Some(Ok(id)), Some("evolution")) = (id, kind) {
            let mut all = EVOLVING.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|e| e.0 != id);
            all.push((id, None, Instant::now()));
            drop(all);
            // the animation's particle_effects at 0.0
            crate::particles::play_local(id, "cobblemon:evo_particles", "middle");
        }
        Ok(())
    }
}

// ---- renderer ----

/// One per species; draws it as its entity's aspects resolve.
pub struct Pokemon {
    pub species: String,
    /// The species' baseScale, for when its form isn't known.
    pub scale: f32,
}

fn smooth(x: f64) -> f32 {
    (0.5 * (PI as f64 * (x.clamp(0.0, 1.0) - 0.5)).sin() + 0.5) as f32
}

fn secs_between(min: f32, max: f32) -> f64 {
    (min + (max - min) * crate::party::rand(1001) as f32 / 1000.0) as f64
}

/// PitchTiltAnimation's state for one frame: the motion, PREVIOUS_ANGLE and the PITCHED_TILT render marker.
struct Tilt {
    velocity: [f64; 3],
    prev: f32,
    pitched: bool,
}

impl Tilt {
    /// PitchTiltAnimation.setupAnim: the radians to add to the bone's pitch.
    fn step(&mut self, max_change: f32, min: f32, max: f32, w: f32) -> f32 {
        let [x, y, z] = self.velocity;
        let horizontal = (x * x + z * z).sqrt();
        let motion = if horizontal == 0.0 {
            if y > 0.0 { max } else if y < 0.0 { min } else { 0.0 }
        } else {
            (y.atan2(horizontal) as f32).to_degrees()
        };
        let angle = motion.clamp(min, max) * -1.0;
        let change = (angle - self.prev).clamp(-max_change, max_change);
        let add = if !self.pitched {
            let corrected = (self.prev + change) * w;
            self.prev = corrected;
            corrected
        } else {
            // already pitched by another pose this frame: only the change
            self.prev += change * w;
            change * w
        };
        self.pitched = true;
        add.to_radians()
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_pose(pose: &Pose, m: &mut ModelPart, paths: &Paths, l: Option<&LivingRenderState>, age: f32, c: &Ctx, w: f32, tilt: &mut Tilt) {
    if w <= 0.0 {
        return;
    }
    let now = age as f64 / 20.0;
    let (ls, lsa) = l.map_or((0.0, 0.0), |l| (l.walk_animation_pos, l.walk_animation_speed));
    for (cond, mo) in &pose.motions {
        if cond.as_ref().is_some_and(|e| !c.test(e)) {
            continue;
        }
        match mo {
            Motion::Bedrock(a) => a.apply(m, paths, now, w),
            Motion::Look { bone, pm, ym, max_p, min_p, max_y, min_y } => {
                if let (Some(l), Some(p)) = (l, paths.get(bone).and_then(|path| part(m, path))) {
                    p.x_rot += pm * l.x_rot.clamp(*min_p, *max_p).to_radians() * w;
                    p.y_rot += ym * l.y_rot.clamp(*min_y, *max_y).to_radians() * w;
                }
            }
            Motion::Walk { p: per, a, legs } => {
                for (bone, phase) in legs {
                    if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                        p.x_rot += (ls * per + phase).cos() * lsa * a * w;
                    }
                }
            }
            Motion::Swing { p: per, a, left, right } => {
                let swing = (ls * per).cos() * lsa * a * w;
                let (z, y) = (((age * 0.09).cos() * 0.05 + 0.05) * w, (age * 0.067).sin() * 0.05 * w);
                for (bone, sign) in [(right, 1.0), (left, -1.0)] {
                    if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                        p.y_rot += swing + sign * y;
                        p.z_rot += sign * z;
                    }
                }
            }
            Motion::PitchTilt { bone, max_change, min, max } => {
                // a ridden Pokémon isn't tilted (the riding behaviour turns it)
                if c.ridden {
                    continue;
                }
                let add = tilt.step(*max_change, *min, *max, w);
                if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                    p.x_rot += add;
                }
            }
            Motion::LimbWave { amplitude, period, scalar, head, segments } => {
                limb_wave_y(ls, *amplitude, *period, *scalar, *head, segments, |bone, angle| {
                    if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                        p.y_rot += angle * w;
                    }
                });
            }
            Motion::SineY { bone, amplitude, period } => {
                if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                    p.y += (2.0 * PI / period * now as f32).sin() * amplitude * w;
                }
            }
            Motion::WingFlap { amplitude, period, shift, axis, left, right, triangle_offset } => {
                let angle = wing_angle(now as f32, *amplitude, *period, *shift, *triangle_offset);
                for (bone, sign) in [(left, 1.0), (right, -1.0)] {
                    if let Some(p) = paths.get(bone).and_then(|path| part(m, path)) {
                        match axis {
                            0 => p.x_rot += sign * angle,
                            1 => p.y_rot += sign * angle,
                            _ => p.z_rot += sign * angle,
                        }
                    }
                }
            }
        }
    }
    for t in &pose.parts {
        if let Some(p) = paths.get(&t.bone).and_then(|path| part(m, path)) {
            p.x += t.pos[0] * w;
            p.y += t.pos[1] * w;
            p.z += t.pos[2] * w;
            p.x_rot += t.rot[0].to_radians() * w;
            p.y_rot += t.rot[1].to_radians() * w;
            p.z_rot += t.rot[2].to_radians() * w;
        }
    }
}

impl EntityRenderer for Pokemon {
    fn submit(&self, e: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let Some(all) = LOADED.read().map_err(|_| "pokemon models lock poisoned")?.clone() else { return Ok(()) };
        let l = e.living.as_ref();
        let gui = take_gui(&self.species);
        let (look, level, freeze, state) = ents(|m| {
            let st = m.entry(e.id).or_insert_with(|| Ent {
                species: self.species.clone(), info: None, seen: Instant::now(), cry_pending: false, cry_at: None, poser: 0, pose: None, prev: None, quirks: vec![], primary: None, active: vec![], fx_t: None, pfx: vec![], tilt: 0.0, last_pos: None,
            });
            st.seen = Instant::now();
            let aspects = gui.as_ref().map(|g| &g.0[..]).or(st.info.as_ref().map(|i| &i.aspects[..])).unwrap_or(&[]);
            let i = st.info.as_ref();
            (all.look(&self.species, aspects), i.map(|i| i.level), i.and_then(|i| i.freeze), i.map_or(0, |i| i.state))
        });
        let place = gui.as_ref().and_then(|g| g.2);
        // PokemonRenderer: a frozen entity's animations run at FREEZE_FRAME * 20 ticks; a GUI one's on the GUI clock,
        // held at its first frame when it doesn't animate (partialTicks 0).
        let age = match place {
            Some(p) if p.animate => GUI_CLOCK.get_or_init(Instant::now).elapsed().as_secs_f32() * 20.0,
            Some(_) => 0.0,
            None => freeze.map_or(e.age, |f| f * 20.0),
        };
        let now = age as f64 / 20.0;
        let Some(look) = look else { return Ok(()) }; // failed to load: logged at reload

        let in_water = l.is_some_and(|l| l.is_in_water);
        let sleeping_pose = l.is_some_and(|l| matches!(l.pose, EntityPose::Sleeping));
        let mut m = look.model.part.lock().map_err(|_| "pokemon model lock poisoned".to_string())?;
        let paths = &look.model.paths;
        m.reset_all_poses();
        for b in &look.poser.toggled {
            if let Some(p) = paths.get(b).and_then(|path| part(&mut m, path)) {
                p.visible = true;
            }
        }
        let poser = &look.poser;
        // effect keyframes and server-sent animations are the world entity's, not a screen's
        let world = place.is_none() && gui.is_none();
        ents(|map| {
            let Some(st) = map.get_mut(&e.id) else { return };
            let aspects = gui.as_ref().map(|g| g.0.clone()).or(st.info.as_ref().map(|i| i.aspects.clone())).unwrap_or_default();
            let info = st.info.as_ref();
            let flag = |f: fn(&Info) -> bool| info.is_some_and(f);
            let (flying, sleeping) = (state & 2 != 0, state & 1 != 0 || sleeping_pose);
            let ridden = crate::riding::client::pose_types(e.id).is_some();
            // PokemonServerDelegate.updatePoseType: MOVING counts flyDist in a flying pose, walkDist otherwise.
            let moving = if flying { flag(|i| i.flying_move) } else { flag(|i| i.walking) };
            let submerged = flag(|i| i.submerged);
            // A ridden Pokémon's pose comes from its riding behaviour (riding/client.rs); else updatePoseType's one type,
            // and getFirstSuitablePose falls back to the first pose when the model has none of that type.
            let gui_pose = place.map(|p| match p.frame { GuiFrame::Portrait { .. } => "PORTRAIT", GuiFrame::Profile { pose, .. } => pose });
            let gui_types = gui_pose.map(|t| [t]);
            let types: &[&str] = if let Some(t) = &gui_types { t } else if let Some(t) = crate::riding::client::pose_types(e.id) { t } else { match () {
                _ if sleeping => &["SLEEP"],
                _ if moving && submerged => &["SWIM"],
                _ if submerged => &["FLOAT"],
                _ if moving && flying => &["FLY"],
                _ if flying => &["HOVER"],
                _ if moving => &["WALK"],
                _ => &["STAND"],
            } };
            let c = Ctx {
                battle: flag(|i| i.battling),
                touching: in_water,
                raining: world && state & IN_RAIN != 0,
                under: flag(|i| i.under),
                dusk: DUSK.load(Ordering::Relaxed),
                flying,
                sleeping,
                ridden,
                owned: flag(|i| i.owned),
                aspects: &aspects,
                entity: e.id,
                below: info.map_or(&[], |i| &i.below),
            };
            let velocity = info.map_or([0.0; 3], |i| i.velocity);
            let key = Arc::as_ptr(poser) as usize;
            if st.poser != key {
                (st.poser, st.pose, st.prev, st.quirks) = (key, None, None, vec![]);
            }
            // validatePose: change when there is none, it no longer fits, or it isn't of the wanted type
            let keep = st.pose.is_some_and(|i| poser.poses[i].suitable(&c) && poser.poses[i].types.iter().any(|t| t == types[0]));
            if !keep {
                let new = poser.pick(types, &c);
                if new != st.pose {
                    // a screen sets its pose outright (setPoseToFirstSuitable), with no transition
                    if let (Some(old), Some(n), None) = (st.pose, new, place) {
                        let (o, nw) = (&poser.poses[old], &poser.poses[n]);
                        st.prev = (o.ticks > 0.0).then(|| (old, now, (nw.to_ticks.unwrap_or(o.ticks) / 20.0) as f64));
                    }
                    st.pose = new;
                    if let Some(n) = new.filter(|_| world) {
                        set_pose_fx(e.id, &poser.poses[n], &st.active, &mut st.pfx);
                    }
                    st.quirks = new.map_or(vec![], |n| {
                        poser.poses[n].quirks.iter().map(|q| QuirkState { next: now + secs_between(q.min, q.max), anim: 0, start: 0.0, end: 0.0 }).collect()
                    });
                }
            }
            let Some(cur) = st.pose else { return };
            let pose = &poser.poses[cur];
            if place.is_some() {
                st.prev = None;
            }

            // a primary animation (faint) lowers the pose by its curve
            let dying = l.filter(|l| l.death_time > 0.0).zip(poser.faint.as_ref());
            let pi = dying.map_or(1.0, |(l, f)| if f.one { 0.0 } else { 1.0 - (l.death_time / 20.0).min(1.0) });
            let w = match st.prev {
                Some((_, start, dur)) if dur > 0.0 && now - start < dur => smooth((now - start) / dur),
                _ => { st.prev = None; 1.0 }
            };
            // PosableModel: a primary animation playing gives the pose 1 - its curve (poseIntensity)
            if st.primary.as_ref().is_some_and(|(a, start, _)| now - start >= a.length) {
                st.primary = None;
            }
            let pf = st.primary.as_ref().map_or(1.0, |(a, start, c)| 1.0 - wave(*c, (now - start) / a.length.max(1e-3)));
            let mut tilt = Tilt { velocity, prev: st.tilt, pitched: false };
            apply_pose(pose, &mut m, paths, l, age, &c, w * pi * pf, &mut tilt);
            if let Some((old, _, _)) = st.prev {
                apply_pose(&poser.poses[old], &mut m, paths, l, age, &c, (1.0 - w) * pi, &mut tilt);
            }
            st.tilt = tilt.prev;
            for t in &pose.parts {
                if let (Some(v), Some(p)) = (t.visible.as_ref(), paths.get(&t.bone).and_then(|path| part(&mut m, path))) {
                    p.visible = c.test(v);
                }
            }
            for (bone, t) in crate::commands::dev::part_transforms(&self.species) {
                if let Some(p) = paths.get(&bone).and_then(|path| part(&mut m, path)) { t.apply(p) }
            }
            if let Some((l, f)) = dying {
                f.anim.apply(&mut m, paths, (l.death_time / 20.0) as f64, 1.0);
            }
            // quirks: now and then, one of their animations, `loops` times
            // doQuirks is false on the screens this port draws
            // no quirks while a primary animation plays; one that starts clears the others (addPrimaryAnimation)
            // play_animation: the first of the names this poser has, a primary one as a primary animation
            let mut fired = None;
            if let Some((a, curve)) = world.then(|| take_playing(e.id)).flatten().iter().flatten().find_map(|n| poser.action(pose, n)) {
                match curve {
                    Some(c) => fired = Some((a.clone(), now, c)),
                    None => st.active.push((a.clone(), now)),
                }
            }
            for (q, s) in pose.quirks.iter().zip(st.quirks.iter_mut()).filter(|_| place.is_none() && st.primary.is_none()) {
                if fired.is_some() {
                    break;
                }
                if now >= s.next && now >= s.end {
                    s.anim = crate::party::rand(q.anims.len() as u32) as usize;
                    if let Some(c) = q.curve {
                        fired = Some((q.anims[s.anim].clone(), now, c));
                        continue;
                    }
                    s.start = now;
                    s.end = now + q.anims[s.anim].length * q.loops as f64;
                    s.next = s.end + secs_between(q.min, q.max);
                }
                if now < s.end {
                    let a = &q.anims[s.anim];
                    a.apply(&mut m, paths, (now - s.start) % a.length.max(1e-3), pi);
                }
            }
            if fired.is_some() {
                st.primary = fired;
                st.active.clear();
                for (q, s) in pose.quirks.iter().zip(st.quirks.iter_mut()) {
                    *s = QuirkState { next: now + secs_between(q.min, q.max), anim: 0, start: 0.0, end: 0.0 };
                }
            }
            if let Some((a, start, _)) = &st.primary {
                a.apply(&mut m, paths, now - start, 1.0 - pf);
            }
            st.active.retain(|(a, start)| now - start < a.length);
            for (a, start) in &st.active {
                a.apply(&mut m, paths, now - start, 1.0);
            }
            // Evolution.evolutionAnimation: q.bedrock_stateful('evolution', 'evolution', 'endures_primary_animations')
            // over the pose, from its first frame on this client.
            if let Some(start) = evolving(e.id, now) {
                let a = evolution_animation();
                if now - start < a.length {
                    // ParticleStorm.spawn adds entity_size to the shared query when evo_particles starts.
                    let size = dimensions(&self.species, &aspects, st.info.as_ref().map_or(1.0, |i| i.size))
                        .map(|[w, h, _]| w.max(h) as f64);
                    a.apply_sized(&mut m, paths, now - start, 1.0, size);
                }
            }
            // the cry when sent out (PokemonEntity's cry on spawn): the pose's own, else the poser's
            if std::mem::take(&mut st.cry_pending) {
                st.cry_at = Some(now);
            }
            if place.is_some_and(|p| p.animate) {
                // kept, not taken: a screen entity's state may not outlive its frame
                if let Some((_, at)) = GUI_CRY.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|c| c.0 == self.species) {
                    st.cry_at = Some(*at);
                }
            }
            let cry_animation = pose.named.get("cry").map(|(a, _)| a).or(poser.cry.as_ref());
            if let (Some(at), Some(cry)) = (st.cry_at, cry_animation) {
                if now - at < cry.length {
                    cry.apply(&mut m, paths, now - at, 1.0);
                } else {
                    st.cry_at = None;
                }
            }
            if world {
                // PosableState.runEffects over the seconds since the last frame
                let prev = st.fx_t.filter(|p| *p <= now).unwrap_or(now);
                st.fx_t = Some(now);
                st.pfx.retain(|p| Arc::strong_count(&p.1) > 1);
                let mut fx: Vec<(f64, Fx)> = vec![];
                let mut from = |a: &Animation, start: f64| fx.extend(a.effects_in(prev - start, now - start).cloned());
                if let Some((a, start, _)) = &st.primary {
                    from(a, *start);
                }
                for (a, start) in &st.active {
                    from(a, *start);
                }
                if let (Some(at), Some(cry)) = (st.cry_at, cry_animation) {
                    from(cry, at);
                }
                if let Some((l, f)) = dying {
                    from(&f.anim, now - (l.death_time / 20.0) as f64);
                }
                for (q, s) in pose.quirks.iter().zip(&st.quirks).filter(|(_, s)| now < s.end) {
                    let a = &q.anims[s.anim];
                    let len = a.length.max(1e-3);
                    fx.extend(a.effects_in((prev - s.start).max(0.0) % len, (now - s.start) % len).cloned());
                }
                // the pose's animations while the primary animation leaves it over half (shouldIdleRun)
                for (cond, mo) in pose.motions.iter().filter(|_| pf > 0.5) {
                    if let (Motion::Bedrock(a), true) = (mo, cond.as_ref().is_none_or(|x| c.test(x))) {
                        fx.extend(a.pose_effects_in(prev, now).cloned());
                    }
                }
                for (secs, f) in &fx {
                    run_fx(e.id, *secs, f, &mut st.pfx);
                }
            }
        });

        let body = l.map_or(e.yaw, |l| l.body_rot);
        let tint = gui.as_ref().map_or(if l.is_some_and(|l| l.has_red_overlay) { 0xFF9999 } else { 0xFFFFFF }, |g| g.1);
        let aspects = match &gui {
            Some(g) => g.0.clone(),
            None => ents(|map| map.get(&e.id).and_then(|s| s.info.as_ref()).map(|i| i.aspects.clone())).unwrap_or_default(),
        };
        let scale = crate::commands::dev::size(&self.species).map(|d| d.scale).or(crate::aspects::form(&self.species, &aspects).map(|f| f.base_scale)).unwrap_or(self.scale);
        // In the world the model also takes Pokemon.effectiveScale; GUI portraits keep the form's size.
        let scale = scale * if gui.is_some() { 1.0 } else { ents(|map| map.get(&e.id).and_then(|s| s.info.as_ref()).map_or(1.0, |i| i.size)) };
        let pre = scale;
        let (scale, tint) = crate::party::sendout::recall_frame(e, draw, scale, tint);
        let secs = now;
        draw.push();
        if let Some(p) = &place {
            let mut frames = look.poser.frames;
            if let Some(v) = PORTRAIT_EDITS.lock().unwrap().as_ref().and_then(|m| m.get(&self.species)) {
                frames.portrait = *v;
            }
            gui_place(draw, p, &frames, crate::aspects::form(&self.species, &aspects).map_or(1.0, |f| f.base_scale));
        } else {
            // LivingEntityRenderer: turn by 180 - bodyRot, scale (PokemonRenderer: the form's baseScale),
            // then scale(-1, -1, 1) and move down 1.501. PokemonRenderer.renderRiding: with an active orientation
            // the model turns by the render orientation about the middle of its height instead of by its yaw.
            crate::riding::client::camera_offsets(e.id, || look.poser.cams.clone());
            // the seats as posed, facing +z and before baseScale (Props.locs' frame)
            crate::riding::client::seat_locators(e.id, || {
                (1..=8)
                    .map_while(|i| crate::particles::locator_point(&m, 0.0, [1.0, -1.0, -1.0], [0.0; 3], &format!("seat_{i}"), [0.0; 3]))
                    .map(|p| Some(p.map(|x| x as f64)))
                    .collect()
            });
            match crate::riding::client::render_rotation(e.id, e.partial) {
                Some((q, h)) => {
                    let (axis, deg) = crate::riding::math::axis_angle_deg(q);
                    draw.rotate_about(axis, deg, [0.0, h as f32, 0.0]);
                    draw.rotate_about([0.0, 1.0, 0.0], 180.0, [0.0; 3]);
                }
                None => draw.rotate_about([0.0, 1.0, 0.0], -body, [0.0; 3]),
            }
            draw.scale([scale; 3]);
            draw.scale([1.0, -1.0, -1.0]);
            draw.translate([0.0, -1.501, 0.0]);
        }
        let base = look.texture.at(secs).to_string();
        let mut failed = (!draw.model_part(&m, &base, tint)).then(|| base.clone());
        let light = draw.light();
        for (tex, emissive, layer_tint) in &look.layers {
            if *emissive {
                draw.set_light(crate::FULL_BRIGHT);
            }
            // the layer's tint times the model's colour (the hurt overlay), channel by channel
            let mul = |sh: u32| (((tint >> sh) & 0xFF) * ((layer_tint >> sh) & 0xFF) / 255) << sh;
            if !draw.model_part(&m, tex.at(secs), mul(16) | mul(8) | mul(0)) {
                failed.get_or_insert_with(|| tex.at(secs).to_string());
            }
            draw.set_light(light);
        }
        crate::cosmetics::worn::draw_entity(draw, &m, e.id);
        draw.pop();
        if place.is_none() && gui.is_none() {
            let attr = l.map_or(1.0, |l| l.scale);
            crate::particles::set_pose(e.id, body, scale, pre * attr, attr, &m);
        }
        drop(m);

        let view = VIEW.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|v| {
            if gui.is_some() || place.is_some() { return None; }
            if let Some((d2, _)) = v.plates.as_ref().filter(|_| v.white.is_some()).and_then(|p| p.get(&e.id)) { return Some((v.clone(), *d2)); }
            if let Some((_, d2)) = v.target.filter(|t| t.0 == e.id && t.1 <= v.range2) {
                return Some((v.clone(), d2));
            }
            let &(d2, ball) = v.nearby.as_ref()?.get(&e.id)?;
            Some((View { challenge: None, ball, ..v.clone() }, d2))
        });
        if let (Some((v, d2)), Some(level)) = (view, level) {
            if d2.is_finite() {
                if l.is_some_and(|l| l.death_time > 0.0) { return Ok(()); }
                let height = l.map_or(0.85, |l| l.scale * 0.85);
                if let (Some((_, mon)), Some(white)) = (v.plates.as_ref().and_then(|p| p.get(&e.id)), v.white) {
                    draw.push();
                    face_camera(draw, &v, d2, height);
                    let light = draw.light();
                    draw.set_light(crate::FULL_BRIGHT);
                    let result = crate::battle::extras::plate(draw, mon, v.backdrop, white);
                    draw.set_light(light);
                    draw.pop();
                    return result;
                }
                let (mark, intrinsic) = ents(|map| map.get(&e.id).and_then(|s| s.info.as_ref()).map(|i| (i.mark.clone(), i.intrinsic))).unwrap_or_default();
                self.name_tag(draw, v, d2, height, level, &mark, &aspects, intrinsic)?;
            }
        }
        match failed { None => Ok(()), Some(t) => Err(format!("unknown sprite {t}")) }
    }
}

impl Pokemon {
    /// PokemonRenderer.renderNameTag: the name and level over the head, facing the camera, larger further away.
    /// shortcut: engine-blocked: BlockEntityDrawContext::text has no see-through pass.
    /// The battle hint uses the upstream default showChallengeLabel=true.
    fn name_tag(&self, draw: &mut dyn BlockEntityDrawContext, v: View, d2: f64, height: f32, level: i32, mark: &str, aspects: &[String], intrinsic: f32) -> Result<(), String> {
        // PokemonEntity.getTitledName: the active mark's title around the name.
        let name = Text::translate(format!("cobblemon.species.{}.name", self.species), vec![]);
        // ServerSettings.displayEntityNameLabel / displayEntityLevelLabel.
        let set = crate::config::settings();
        let mut label = if set.displayEntityNameLabel { crate::party::marks::get(mark).map_or_else(|| name.clone(), |m| m.title(name.clone())) } else { Text::literal("") };
        let mut before_icon = None;
        if set.displayEntityNameLabel && crate::config::get().catchIndicator {
            if let Some((enhanced, prefix)) = crate::pokedex::client::catch_indicator(
                &self.species, aspects, intrinsic, label.clone(), v.ball.is_some()
            ) {
                label = enhanced;
                before_icon = prefix;
            }
        }
        if set.displayEntityLevelLabel && level > 0 {
            if set.displayEntityNameLabel {
                label = label.append(Text::literal(" "));
            }
            label = label.append(Text::translate("cobblemon.label.lv", vec![Text::literal(level.to_string())]));
        }
        draw.push();
        face_camera(draw, &v, d2, height);
        let light = draw.light();
        draw.set_light(crate::FULL_BRIGHT);
        let mut line = |text: &Text, y| -> Result<(), String> {
            let w = draw.text_width(text).map_err(|e| format!("{e:?}"))?;
            if w > 0.0 && let Some(ty) = v.backdrop {
                let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
                draw.textured_quad(ty, label_corners(w, y), uv, 0xFFFFFF);
            }
            if y == 0.0 && let (Some(ty), Some(prefix)) = (v.ball, before_icon.as_ref()) {
                let x = draw.text_width(prefix).map_err(|e| format!("{e:?}"))? - w / 2.0;
                let rect = [[x, y, 0.0], [x, y + 8.0, 0.0], [x + 8.0, y + 8.0, 0.0], [x + 8.0, y, 0.0]];
                draw.textured_quad(ty, rect, [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]], 0xFFFFFF);
            }
            draw.text(text, [-w / 2.0, y], 0xFFFFFF, false, None).map(|_| ()).map_err(|e| format!("{e:?}"))
        };
        let result = line(&label, 0.0).and_then(|_| match &v.challenge {
            Some(prompt) => line(prompt, 10.0),
            None => Ok(()),
        });
        draw.set_light(light);
        draw.pop();
        result
    }
}

/// The label's pose over the head: facing the camera, in font pixels, larger further away.
fn face_camera(draw: &mut dyn BlockEntityDrawContext, v: &View, d2: f64, height: f32) {
    let remap = |x: f32, a: f32, b: f32| (x - a) / (b - a);
    let scale = remap(d2.sqrt() as f32, -16.0, 96.0).clamp(0.65, 1.5);
    let t = remap(scale, 0.65, 1.5);
    let (size, off) = (0.5 + 0.5 * t, t);
    draw.translate([0.0, height + 0.5, 0.0]);
    draw.rotate_about([0.0, 1.0, 0.0], 180.0 - v.yaw, [0.0; 3]);
    draw.rotate_about([1.0, 0.0, 0.0], -v.pitch, [0.0; 3]);
    draw.translate([0.0, off / 2.0, -(scale + off)]);
    draw.scale([0.025 * size, -0.025 * size, size]);
}

/// A Pokémon drawn away from its entity (PokemonOnShoulderRenderer's FloatingState, shoulder.rs): `species` with
/// `aspects` in the first suitable pose of `types` at `age` ticks, under `draw`'s pose in model space (y down, the
/// 24-texel root offset still to come), with `held` drawn at its locator (HeldItemRenderer). False when not loaded.
/// shortcut: no quirks, transitions or look motion, as a floating state on a shoulder rarely shows them.
pub(crate) fn draw_floating(draw: &mut dyn BlockEntityDrawContext, species: &str, aspects: &[String], types: &[&str], age: f32, held: &str) -> bool {
    let Some(all) = LOADED.read().ok().and_then(|l| l.clone()) else { return false };
    let Some(look) = all.look(species, aspects) else { return false };
    draw_look(draw, &look, aspects, types, age, held)
}

/// A fossil model of the restoration tank (`embryo_stage1`, `kabuto_fetus`): its FossilModel maxScale, yTranslation
/// and yGrowthPoint, when loaded.
pub(crate) fn fossil_dims(name: &str) -> Option<[f32; 3]> {
    let all = FOSSILS.read().ok().and_then(|l| l.clone())?;
    let poser = all.variations.get(name)?.iter().rev().find_map(|v| v.poser.as_ref())?;
    Some(all.fossil_dims.get(poser).copied().unwrap_or([1.0, 0.0, 0.0]))
}

/// Draws fossil model `name` in its first suitable pose (setPoseToFirstSuitable) at `age` ticks under `draw`'s pose,
/// as FossilModel.render does: the model space as is, no root offset. False when not loaded.
/// shortcut: no quirks (the fetuses' occasional quirk animation), as for draw_floating.
pub(crate) fn draw_fossil(draw: &mut dyn BlockEntityDrawContext, name: &str, aspects: &[String], age: f32) -> bool {
    let Some(all) = FOSSILS.read().ok().and_then(|l| l.clone()) else { return false };
    let Some(look) = all.look(name, aspects) else { return false };
    let types: Vec<&str> = look.poser.poses.first().map(|p| p.types.iter().map(String::as_str).collect()).unwrap_or_default();
    draw_look(draw, &look, aspects, &types, age, "")
}

fn draw_look(draw: &mut dyn BlockEntityDrawContext, look: &Look, aspects: &[String], types: &[&str], age: f32, held: &str) -> bool {
    let Ok(mut m) = look.model.part.lock() else { return false };
    let paths = &look.model.paths;
    m.reset_all_poses();
    for b in &look.poser.toggled {
        if let Some(p) = paths.get(b).and_then(|path| part(&mut m, path)) {
            p.visible = true;
        }
    }
    let c = Ctx { owned: true, aspects, ..Default::default() };
    if let Some(i) = look.poser.pick(types, &c) {
        let pose = &look.poser.poses[i];
        let mut tilt = Tilt { velocity: [0.0, 1.0, 0.0], prev: 0.0, pitched: false };
        apply_pose(pose, &mut m, paths, None, age, &c, 1.0, &mut tilt);
        for t in &pose.parts {
            if let (Some(v), Some(p)) = (t.visible.as_ref(), paths.get(&t.bone).and_then(|path| part(&mut m, path))) {
                p.visible = c.test(v);
            }
        }
    }
    let secs = age as f64 / 20.0;
    let mut ok = draw.model_part(&m, look.texture.at(secs), 0xFFFFFF);
    let light = draw.light();
    for (tex, emissive, tint) in &look.layers {
        if *emissive {
            draw.set_light(crate::FULL_BRIGHT);
        }
        ok &= draw.model_part(&m, tex.at(secs), *tint & 0xFFFFFF);
        draw.set_light(light);
    }
    crate::cosmetics::worn::draw_item(draw, &m, held);
    ok
}

/// GildedChestBlockRenderer's model (bedrock/block_entities/gilded_chest) and its poser's opening, open and closing
/// animations.
struct GildedModel {
    part: Mutex<ModelPart>,
    paths: Paths,
    anims: [Animation; 3],
}

fn gilded_model() -> Option<&'static GildedModel> {
    static M: std::sync::OnceLock<Option<GildedModel>> = std::sync::OnceLock::new();
    M.get_or_init(|| {
        let geo: Value = serde_json::from_str(include_str!("../assets/cobblemon/bedrock/block_entities/models/gilded_chest.geo.json")).ok()?;
        let a: Value = serde_json::from_str(include_str!("../assets/cobblemon/bedrock/block_entities/animations/gilded_chest.animation.json")).ok()?;
        let (part, paths) = load_model(&geo).ok()?;
        let anim = |n: &str| load_animation(&a["animations"][format!("animation.gilded_chest.{n}")]);
        Some(GildedModel { part: Mutex::new(part), paths, anims: [anim("opening"), anim("open"), anim("closing")] })
    })
    .as_ref()
}

/// The gilded chest's pose `secs` after it last opened (`open`) or closed: the poser's opening transition then the
/// open loop, or the closing transition then the closed pose (no animation). Index into GildedModel::anims.
pub(crate) fn gilded_anim(open: bool, secs: f64) -> Option<usize> {
    match (open, secs < 0.25) {
        (true, true) => Some(0),
        (true, false) => Some(1),
        (false, true) => Some(2),
        (false, false) => None,
    }
}

/// Draws the gilded chest in `texture` (a `textures/...png` path), `secs` after it last opened or closed, under
/// `draw`'s pose. False when the model or sprite is missing.
pub(crate) fn draw_gilded(draw: &mut dyn BlockEntityDrawContext, texture: &str, open: bool, secs: f64) -> bool {
    let (Some(g), Some(tex)) = (gilded_model(), sprite(texture)) else { return false };
    let Ok(mut m) = g.part.lock() else { return false };
    m.reset_all_poses();
    if let Some(i) = gilded_anim(open, secs) {
        g.anims[i].apply(&mut m, &g.paths, secs, 1.0);
    }
    draw.model_part(&m, &tex, 0xFFFFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One file out of a bedrock bundle (tools/bundle_bedrock.py), as the listener reads it.
    fn bundled(bundle: &str, path: &str) -> String {
        let m: std::collections::BTreeMap<String, &serde_json::value::RawValue> = serde_json::from_str(bundle).unwrap();
        m[path].get().to_string()
    }

    #[test]
    fn challenge_and_name_backdrops_touch_without_overlapping() {
        let name = label_corners(42.0, 0.0);
        let hint = label_corners(81.0, 10.0);
        assert_eq!(name[0], [-22.0, -1.0, -0.01]);
        assert_eq!(hint[2], [41.5, 19.0, -0.01]);
        assert_eq!(name[1][1], hint[0][1]);
    }

    #[test]
    fn only_available_wild_pokemon_offer_a_battle() {
        let mut c = Compound::new();
        assert!(!challenge_allowed(&c));
        c.insert("h".into(), Tag::Byte(1));
        assert!(challenge_allowed(&c));
        for (key, flag) in [("o", 1), ("b", 1), ("v", HIDDEN), ("v", CAPTURING), ("v", HIDDEN | CAPTURING)] {
            let mut blocked = c.clone();
            blocked.insert(key.into(), Tag::Byte(flag as i8));
            assert!(!challenge_allowed(&blocked));
        }
    }

    #[test]
    fn same_species_portraits_are_scoped_to_each_draw() {
        let portrait = |aspect: &str, tint| GuiRequest::Pokemon {
            species: "fuecoco".into(), aspects: vec![aspect.into()], tint, place: None,
        };
        assert!(take_gui("fuecoco").is_none());
        in_gui(portrait("shiny", 0xFFFFFF), || {
            let failed: Result<(), ()> = in_gui(portrait("clipped", 1), || Err(()));
            assert!(failed.is_err());
            in_gui(portrait("normal", 0), || {
                assert!(take_gui("sprigatito").is_none());
                assert!(take_gui_npc().is_none());
                let (aspects, tint, _) = take_gui("fuecoco").unwrap();
                assert_eq!(aspects, ["normal"]);
                assert_eq!(tint, 0);
                assert!(take_gui("fuecoco").is_none());
            });
            let (aspects, tint, _) = take_gui("fuecoco").unwrap();
            assert_eq!(aspects, ["shiny"]);
            assert_eq!(tint, 0xFFFFFF);
        });
        in_gui(portrait("skipped", 1), || ());
        assert!(take_gui("fuecoco").is_none());
    }

    #[test]
    fn npc_portrait_cannot_be_taken_by_pokemon() {
        let place = GuiPlace {
            clip: [0.0, 0.0, 16.0, 16.0], at: [8.0, 8.0],
            frame: GuiFrame::Portrait { scale: 1.0, reversed: false }, animate: false,
        };
        let request = GuiRequest::Npc { resource: "trainer".into(), aspects: vec!["test".into()], place };
        in_gui(request, || {
            assert!(take_gui("trainer").is_none());
            let (resource, aspects, view) = take_gui_npc().unwrap();
            assert_eq!(resource, "trainer");
            assert_eq!(aspects, ["test"]);
            assert_eq!(view.clip, place.clip);
        });
        assert!(take_gui_npc().is_none());
    }

    #[test]
    fn starter_ui_uses_the_registered_kotlin_frames() {
        let bundle = include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json");
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        for name in ["fuecoco", "crocalor", "skeledirge", "chimchar", "turtwig"] {
            let raw = bundled(bundle, &format!("posers/kotlin/{name}"));
            let p = Poser::read(&serde_json::from_str(&raw).unwrap(), &raw, &mut none);
            let frames = Frames::kotlin(name);
            assert_eq!(p.frames.portrait, frames.portrait, "{name}");
            assert_eq!(p.frames.profile, frames.profile, "{name}");
            for pose in ["PORTRAIT", "PROFILE"] {
                let i = p.pick(&[pose], &Ctx::default()).unwrap();
                assert!(p.poses[i].types.iter().any(|t| t == pose), "{name} {pose}");
            }
        }
        assert_eq!(Frames::kotlin("fuecoco").portrait, (1.6, [-0.2, -0.2, 0.0]));
    }

    #[test]
    fn turtle_portraits_use_standing_instead_of_sleep() {
        let bundle = include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json");
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        for name in ["squirtle", "wartortle"] {
            let raw = bundled(bundle, &format!("posers/kotlin/{name}"));
            let p = Poser::read(&serde_json::from_str(&raw).unwrap(), &raw, &mut none);
            let land = Ctx::default();
            for pose in ["STAND", "PORTRAIT", "PROFILE"] {
                assert_eq!(p.pick(&[pose], &land), Some(1), "{name} {pose}");
            }
            assert_eq!(p.pick(&["SLEEP"], &land), Some(0));
            assert_eq!(p.pick(&["STAND"], &Ctx { battle: true, ..Ctx::default() }), Some(2));
        }
    }

    #[test]
    fn form_light_levels() {
        assert_eq!(light_level("charmander", &[], false).0, 11);
        assert_eq!(light_level("charmander", &[], true).0, 0);
        assert_eq!(light_level("charizard", &["gmax".into()], false).0, 0);
        assert_eq!(light_level("bulbasaur", &[], false).0, 0);
        assert_ne!(light_level("ponyta", &["galarian".into()], false).1, light_level("ponyta", &[], false).1);
        assert!(lighting::LIGHTING.iter().any(|l| matches!(l.1, Some((_, 1 | 2)))));
    }

    #[test]
    fn battle_pose_overrides_and_body_slam() {
        let raw = bundled(include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json"), "posers/0006_charizard/charizard");
        let json: Value = serde_json::from_str(&raw).unwrap();
        let mut load = |_: &str, name: &str| Some(Arc::new(Animation {
            length: if name.starts_with("air_") { 2.0 } else { 1.0 },
            looping: false, bones: vec![], stated: None, effects: vec![],
        }));
        let poser = Poser::read(&json, &raw, &mut load);
        let flying = Pose::read(&json["poses"]["battle-flying"], &mut load);
        let grounded = Pose::read(&Value::Null, &mut load);
        assert_eq!(poser.action(&flying, "recoil").unwrap().0.length, 2.0);
        assert_eq!(poser.action(&flying, "physical").unwrap().1, Some(1));
        assert_eq!(poser.action(&grounded, "physical").unwrap().1, Some(2));
        let (squish, curve) = poser.action(&grounded, "animation.squish.actor").unwrap();
        assert_eq!((squish.length, curve), (2.0, None));
        let scale = squish.bones.iter().find(|b| b.name == "root_part").unwrap().scale.as_ref().unwrap();
        assert!((scale.at(0.2083)[1] - 0.13).abs() < 1e-6);
        assert_eq!(scale.at(1.9583), [1.0; 3]);
    }

    #[test]
    fn random_idle_poses() {
        let poses: Value = serde_json::from_str(include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json")).unwrap();
        let mut one = |_: &str, _: &str| Some(Arc::new(Animation { length: 1.0, looping: false, bones: vec![], stated: None, effects: vec![] }));
        for (path, pose, first, last) in [
            ("posers/0076_golem/golem", "wild_sleep", "wild_sleep3", "wild_sleep1"),
            ("posers/0076_golem/golem_alolan", "wild_sleep", "wild_sleep3", "wild_sleep1"),
            ("posers/0658_greninja/greninja", "standing", "ground_idle_alt", "ground_idle"),
            ("posers/0906_sprigatito/sprigatito", "battle-standing", "battle_idle2", "battle_idle"),
            ("posers/0906_sprigatito/sprigatito", "standing", "ground_idle2", "ground_idle"),
            ("posers/0906_sprigatito/sprigatito", "sleep", "sleep2", "sleep"),
        ] {
            let animations = poses[path]["poses"][pose]["animations"].as_array().unwrap();
            let s = animations.iter().filter_map(Value::as_str).find(|a| a.contains("math.random(")).unwrap();
            let choice = s.split_once(',').unwrap().1;
            let pick = |rolls: &[f64]| {
                let mut rolls = rolls.iter();
                idle_choice(choice, || *rolls.next().unwrap()).unwrap()
            };
            assert_eq!(pick(&[0.39]), first);
            assert_eq!(pick(&[0.4, 0.5]), last);
            if pose == "wild_sleep" { assert_eq!(pick(&[0.4, 0.49]), "wild_sleep2") }
            assert!(matches!(motion(s, &mut one), Some(Motion::Bedrock(_))));
        }
        let sleep = Pose::read(&poses["posers/0952_scovillain/scovillain"]["poses"]["sleep"], &mut one);
        assert_eq!(sleep.motions.len(), 1);
    }

    #[test]
    fn nested_pose_references_do_not_change_pose_order() {
        let raw = r#"{"poses":{"first":{"poseTypes":["WALK"],"nested":"last"},"second":{"poseTypes":["STAND"]},"last":{"poseTypes":["SLEEP"]}}}"#;
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        let p = Poser::read(&serde_json::from_str(raw).unwrap(), raw, &mut none);
        assert_eq!(p.pick(&["STAND"], &Ctx::default()), Some(1));
        assert_eq!(p.pick(&["SLEEP"], &Ctx::default()), Some(2));
    }

    #[test]
    fn rain_changes_standing_poses_without_simulating_swimming() {
        let bundle = include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json");
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        for name in ["krabby", "quaquaval"] {
            let raw = bundled(bundle, &format!("posers/kotlin/{name}"));
            let p = Poser::read(&serde_json::from_str(&raw).unwrap(), &raw, &mut none);
            let dry = Ctx { dusk: true, ..Ctx::default() };
            let rain = Ctx { dusk: true, raining: true, ..Ctx::default() };
            let water = Ctx { dusk: true, touching: true, ..Ctx::default() };
            assert_eq!(p.pick(&["STAND"], &dry), Some(1), "{name}");
            assert_eq!(p.pick(&["STAND"], &rain), Some(2), "{name}");
            assert_eq!(p.pick(&["STAND"], &water), Some(2), "{name}");
        }
        let raw = bundled(bundle, "posers/0099_kingler/kingler");
        let kingler: Value = serde_json::from_str(&raw).unwrap();
        let bubbles = Pose::read(&kingler["poses"]["standing_bubbles"], &mut none);
        assert!(bubbles.suitable(&Ctx { dusk: true, ..Ctx::default() }));
        assert!(!bubbles.suitable(&Ctx { dusk: true, raining: true, ..Ctx::default() }));
    }

    #[test]
    fn evolution_height_tracks_scaled_hitbox() {
        let root = evolution_animation().bones.iter().find(|b| b.name == "root_part").unwrap();
        let position = root.position.as_ref().unwrap();
        for (size, lift) in [(0.5, 20.0), (1.1, 22.0), (3.0, 24.0)] {
            assert!((position.at_size(7.125, size)[1] - lift).abs() < 1e-5);
            assert!((position.at_size(10.7083, size)[1] - size / 2.0).abs() < 1e-5);
        }
    }

    #[test]
    fn triangle_wing_pairs_use_their_own_clocks() {
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        let s = "q.triangle_wing_flap(0.4, 0.1, 0, 'z', 'wing_left2', 'wing_right2', 0.01)";
        let Some(Motion::WingFlap { triangle_offset, axis: 2, .. }) = motion(s, &mut none) else { panic!() };
        assert!((wing_angle(0.0, 0.4, 0.1, 0.0, triangle_offset) - 0.16).abs() < 1e-5);
        for (t, expected) in [(0.0, 0.0), (0.125, 0.5), (0.25, 1.0), (0.75, -1.0), (1.125, 0.5)] {
            assert!((wing_angle(t, 1.0, 1.0, 0.0, Some(0.0)) - expected).abs() < 1e-5);
        }
        assert!((wing_angle(0.125, 1.0, 1.0, 0.0, None) - 0.5_f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn wool_returns_after_grazing_in_every_kotlin_pose() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/cobblemon/bedrock/pokemon/bundle/posers_0.json");
        let posers: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let aspects = ["sheared".to_string()];
        let sheared = Ctx { aspects: &aspects, ..Default::default() };
        let mut checked = 0;
        for species in ["wooloo", "dubwool", "mareep"] {
            let poses = posers[format!("posers/kotlin/{species}")]["poses"].as_object().unwrap();
            let mut found = false;
            for pose in poses.values() {
                let visibility = serde_json::json!({"transformedParts": pose["transformedParts"]});
                let pose = Pose::read(&visibility, &mut |_, _| None);
                for part in pose.parts.iter().filter(|t| matches!(t.bone.as_str(), "wool" | "wool_shearable" | "neck_wool_shearable")) {
                    let expression = part.visible.as_ref().unwrap();
                    assert!(!sheared.test(expression), "{species}");
                    assert!(Ctx::default().test(expression), "{species}");
                    checked += 1;
                    found = true;
                }
            }
            assert!(found, "{species}");
        }
        assert_eq!(checked, 12);
    }

    #[test]
    fn kotlin_wave_and_translation() {
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        let wave = "q.limb_wave_y(0.8, 8.0, 5.0, 5.0, 'tail', 5.0, 'tail2', 5.0)";
        let Some(Motion::LimbWave { amplitude, period, scalar, head, segments }) = motion(wave, &mut none) else { panic!() };
        let mut angles = Vec::new();
        limb_wave_y(1.0, amplitude, period, scalar, head, &segments, |bone, angle| angles.push((bone.to_owned(), angle)));
        assert_eq!(angles.len(), 2);
        assert_eq!(angles[0].0, "tail");
        let first = (0.8 * ((5.0 * PI / 8.0).sin() - (7.0 * PI / 8.0).sin())).atan();
        assert!((angles[0].1 - first).abs() < 1e-6);
        assert!((angles[1].1 + first).abs() < 1e-6);
        assert!(motion("q.limb_wave_y(0.8, 8, 0, 5, 'tail', 5)", &mut none).is_none());
        assert!(matches!(motion("q.sine_translation_y('naganadel', -3, 0.9)", &mut none),
            Some(Motion::SineY { bone, amplitude, period }) if bone == "naganadel" && amplitude == -3.0 && period == 0.9));
    }

    #[test]
    fn poser_and_model() {
        // gilded chest: opening for a quarter second, then open; closing, then at rest
        assert_eq!((gilded_anim(true, 0.1), gilded_anim(true, 0.3), gilded_anim(false, 0.1), gilded_anim(false, 9.0)), (Some(0), Some(1), Some(2), None));
        assert!(gilded_model().is_some_and(|g| g.paths.contains_key("lid") && (g.anims[0].length - 0.25).abs() < 1e-9));
        let s = |x: &str| Arg::S(x.into());
        assert_eq!(call("q.bedrock('bulbasaur', 'ground_idle')"), Some(("bedrock".into(), vec![s("bulbasaur"), s("ground_idle")])));
        assert_eq!(call("bedrock(bulbasaur, ground_walk)"), Some(("bedrock".into(), vec![s("bulbasaur"), s("ground_walk")])));
        assert_eq!(
            call("q.bedrock_quirk('p', q.array('a','b'), 20, 60, 1))"),
            Some(("bedrock_quirk".into(), vec![s("p"), Arg::F("array".into(), vec![s("a"), s("b")]), Arg::N(20.0), Arg::N(60.0), Arg::N(1.0)]))
        );
        // primary quirk curves (WaveFunctions), as charizard's and vileplume's posers name them
        assert!((wave(1, 0.95) - 0.5).abs() < 1e-5 && (wave(2, 0.1) - 0.5).abs() < 1e-5 && wave(2, 0.5) == 1.0 && (wave(0, 0.05) - 0.5).abs() < 1e-5);
        let mut one = |_: &str, _: &str| -> Option<Arc<Animation>> { Some(Arc::new(Animation { length: 1.0, looping: false, bones: vec![], stated: None, effects: vec![] })) };
        let q = quirk("q.bedrock_primary_quirk('vileplume', 'quirk', 20, 40, 1, q.curve('symmetrical_wide'))", &mut one).unwrap();
        assert_eq!((q.curve, q.min, q.loops), (Some(2), 20.0, 1));
        assert_eq!(quirk("q.bedrock_quirk('p', 'blink')", &mut one).unwrap().curve, None);
        let pose = Pose::read(&serde_json::json!({"animations":["q.bedrock_quirk('beldum', 'quirk_spin')"]}), &mut one);
        assert_eq!(pose.quirks.len(), 1);
        let aspects = ["regrown-tail-1".to_string()];
        let c = Ctx { battle: true, aspects: &aspects, ..Ctx::default() };
        assert!(c.test(&cond("q.has_aspect('regrown-tail-1') && q.is_in_battle")) && !c.test(&cond("q.has_aspect('x')")));
        assert!(c.test(&cond("!q.is_standing_on_blocks(2, 'minecraft:sand', 'minecraft:red_sand')")));
        // air above sand: depth 2 finds it, depth 1 doesn't; a #tag matches by the tags the tick recorded
        let below = [None, Some(("minecraft:sand".to_string(), vec!["minecraft:sand".to_string()]))];
        let sand = Ctx { below: &below, ..Ctx::default() };
        assert!(sand.test(&cond("q.is_standing_on_blocks(2, 'minecraft:sand', 'minecraft:red_sand')")));
        assert!(!sand.test(&cond("q.is_standing_on_blocks(1, 'minecraft:dirt', 'minecraft:sand')")));
        assert!(sand.test(&cond("q.is_standing_on_blocks(2, '#minecraft:sand')")));
        assert!(!c.test(&cond("q.has_entity ? q.is_ridden && q.riding_style == 'AIR' : 0.0")));
        let ridden = Ctx { ridden: true, ..Ctx::default() };
        assert!(ridden.test(&cond("q.is_ridden && q.has_entity")) && !ridden.test(&cond("q.is_wild == 0")));

        let raw = &bundled(include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json"), "posers/0025_pikachu/pikachu");
        let mut none = |_: &str, _: &str| -> Option<Arc<Animation>> { None };
        let p = Poser::read(&serde_json::from_str(raw).unwrap(), raw, &mut none);
        assert_eq!(p.poses[0].types[0], "STAND");
        assert_eq!(p.poses[0].battle, Some(true));
        assert_eq!(p.poses[2].types, ["WALK"]);
        assert_eq!(p.poses[3].types, ["SLEEP"]);
        let land = Ctx::default();
        assert_eq!(p.pick(&["STAND"], &land), Some(1));
        assert_eq!(p.pick(&["SLEEP", "STAND"], &land), Some(3));
        assert!(matches!(p.poses[1].motions[0].1, Motion::Look { .. }));

        let geo: Value = serde_json::from_str(&bundled(include_str!("../assets/cobblemon/bedrock/pokemon/bundle/models_0.json"), "models/0001_bulbasaur/bulbasaur_male.geo")).unwrap();
        let (_, paths) = load_model(&geo).unwrap();
        assert_eq!(paths["head"].first().map(String::as_str), Some("bulbasaur"));
        // seaking: underwater FLOAT/SWIM poses, surface ones when touching water only
        let raw = &bundled(include_str!("../assets/cobblemon/bedrock/pokemon/bundle/posers_0.json"), "posers/0119_seaking/seaking");
        let p = Poser::read(&serde_json::from_str(raw).unwrap(), raw, &mut none);
        let name = |c: &Ctx, t: &str| p.pick(&[t], c).map(|i| p.poses[i].types.clone());
        let under = Ctx { touching: true, under: true, ..Ctx::default() };
        let surface = Ctx { touching: true, ..Ctx::default() };
        assert_eq!(name(&under, "SWIM"), Some(vec!["SWIM".to_string()]));
        assert_eq!(name(&under, "FLOAT"), Some(vec!["PORTRAIT".to_string(), "PROFILE".into(), "FLOAT".into()]));
        assert_eq!(name(&surface, "FLOAT"), Some(vec!["STAND".to_string(), "FLOAT".into()]));
        assert_eq!(name(&land, "SWIM"), Some(vec!["WALK".to_string(), "SWIM".into()]));

        // pitch tilt: climbing pitches the bone up (negative x), at most max_change a frame; a second pose adds only the change
        let mut t = Tilt { velocity: [0.0, 1.0, 0.0], prev: 0.0, pitched: false };
        assert!((t.step(1.5, -45.0, 45.0, 1.0) - (-1.5f32).to_radians()).abs() < 1e-6);
        assert!((t.step(1.5, -45.0, 45.0, 1.0) - (-1.5f32).to_radians()).abs() < 1e-6 && (t.prev + 3.0).abs() < 1e-5);
        assert!(matches!(motion("q.sine_wing_flap(0.2, 0.35, 12.5, '-x', 'a', 'b')", &mut none), Some(Motion::WingFlap { axis: 1, .. })));
        assert_eq!(rgb([1.0, 0.5, 0.0, 1.0]), 0xFF7F00);
        assert_eq!(tint4(&serde_json::json!({"x": 0.5, "w": 0.0})), [0.5, 1.0, 1.0, 0.0]);

        let t = Tex::Frames(vec!["a".into(), "b".into()], 10.0, true);
        assert_eq!((t.at(0.05), t.at(0.15), t.at(0.25)), ("a", "b", "a"));
    }
}

#[cfg(test)]
#[test]
fn pokemon_dimensions() {
    // Lapras: 2.4 x 2.8 hitbox, baseScale 1.1, no standingEyeHeight (0.85).
    let [w, h, eye] = dimensions("lapras", &[], 1.0).unwrap();
    assert!((w - 2.64).abs() < 1e-4 && (h - 3.08).abs() < 1e-4 && (eye - 2.618).abs() < 1e-4, "{w} {h} {eye}");
    let [_, h, eye] = dimensions("arbok", &[], 2.0).unwrap();
    assert!((eye / h - 0.9).abs() < 1e-5);
    assert!(dimensions("seat", &[], 1.0).is_none());
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("render::TAGS", TAGS.lock().map_or(0, |g| g.len())));
    out.push(("render::SIZES", SIZES.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("render::FX_SOUNDS", FX_SOUNDS.lock().map_or(0, |g| g.len())));
    out.push(("render::ENTS", ENTS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("render::GUI", GUI.with_borrow(|g| g.is_some() as usize)));
    out.push(("render::PORTRAIT_EDITS", PORTRAIT_EDITS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("render::EVOLVING", EVOLVING.lock().map_or(0, |g| g.len())));
    out.push(("render::PLAYING", PLAYING.lock().map_or(0, |g| g.len())));
}
