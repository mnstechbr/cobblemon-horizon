//! Cobblemon's Snowstorm (Bedrock) particle effects (client/particle/ParticleStorm, client/render/SnowstormParticle).
//! tools/convert_snowstorm.py turns each effect into a particle type `cobblemon:ss_<name>` with its sprite set, and
//! its emitter/particle data into effects.rs.
//!
//! The server names an effect for an entity's locators (SpawnSnowstormEntityParticlePacket) or for a position
//! (SpawnSnowstormParticlePacket) through `PLAY`. The client runs each storm every client tick as ParticleStorm.tick
//! does (attachment, timeline, lifetime, rate, shapes, events) and spawns particles of the effect's type, which its
//! provider runs as SnowstormParticle.tick (curves, expressions, kill, motion, collision, particle events).
//! Locators are the posed model's `internal_locator__*` parts, which render.rs hands over each frame (set_pose),
//! with PosableState's defaults (root, middle, top, target, special_attack) from the root bone and the hitbox.
//! shortcut: engine-blocked: no ModParticle roll. Pokémon visibility is synced in render.rs, but
//! other entities lack a client invisibility flag. Collision reads the blocks found around the particle a
//! tick earlier (ParticleProvider::tick gets no level). Upgrade when the API gains them.
mod effects;
pub mod honey;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use mod_api::{
    ClientHost, IPayloadContext, IPayloadHandler, LevelRef, ModParticle, ModelPart, ParticleBlend, ParticleGroup,
    ParticleKey, ParticleOptions, ParticleProvider, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, SoundPlay,
    SoundSource,
};
use serde_json::Value;

use crate::molang::{self, Expr, Query, Scope, Val};

pub const PLAY: &str = "cobblemon:snowstorm";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- server ----

/// Every client plays `effect` (`cobblemon:sleep_actor`) on entity `entity` at the first of `locators`
/// (comma-separated) it has, after `delay` ticks (SpawnSnowstormEntityParticlePacket).
pub fn play(host: &mut dyn ServerHost, entity: u32, effect: &str, locators: &str, delay: u32) {
    play_aimed(host, entity, effect, locators, delay, None);
}

/// `play` aimed at entity `target`'s first of its locators (comma-separated), else its position: the storm's
/// v.target_delta* and v.target_distance (an action effect's entity_particles targetLocators).
pub fn play_aimed(host: &mut dyn ServerHost, entity: u32, effect: &str, locators: &str, delay: u32, target: Option<(u32, &str)>) {
    let mut msg = format!("{entity} {delay} {effect} {locators}");
    if let Some((t, locs)) = target {
        msg += &format!(" {t} {locs}");
    }
    for p in host.players().server_players() {
        let _ = p.send_payload(host, &PayloadId(PLAY.into()), PayloadBytes(msg.clone().into_bytes()));
    }
}

/// SpawnSnowstormParticlePacket: the players of `level` that `near` accepts (by their position) play `effect` at `pos`.
pub fn play_at(host: &mut dyn ServerHost, level: &LevelRef, pos: [f64; 3], effect: &str, near: &dyn Fn([f64; 3]) -> bool) {
    let msg = format!("pos {} {} {} {effect}", pos[0], pos[1], pos[2]);
    for p in host.players().server_players() {
        let here = p.entity().level(&*host).is_some_and(|l| l.dimension() == level.dimension());
        if here && p.entity().position(&*host).is_some_and(near) {
            let _ = p.send_payload(host, &PayloadId(PLAY.into()), PayloadBytes(msg.clone().into_bytes()));
        }
    }
}

/// NetworkPacket.sendToPlayersAround's test, its unsquared z difference included.
pub fn around(c: [f64; 3], d: f64) -> impl Fn([f64; 3]) -> bool {
    move |p| {
        let (x, y, z) = (c[0] - p[0], c[1] - p[1], c[2] - p[2]);
        x * x + y * y + z < d * d
    }
}

/// PokemonClientDelegate's send-out (beamMode 1): `<ball>/<casual|battle>/sendflash`, a tick later its ballsparks
/// and ballsendsparkle, 0.4 s after those `<ball>/ballsparkle`; Pokemon.sendOut adds the shiny ring.
/// `ball` is the ball's item path (`poke_ball`), which the effects name without underscores.
/// Recall (beamMode 3) plays no particles.
pub fn send_out(host: &mut dyn ServerHost, entity: u32, ball: &str, battle: bool, shiny: bool) {
    let ball = ball.replace('_', "");
    let mode = if battle { "battle" } else { "casual" };
    play(host, entity, &format!("cobblemon:{ball}/{mode}/sendflash"), "root", 0);
    play(host, entity, &format!("cobblemon:{ball}/{mode}/ballsparks"), "root", 1);
    play(host, entity, &format!("cobblemon:{ball}/{mode}/ballsendsparkle"), "root", 1);
    play(host, entity, &format!("cobblemon:{ball}/ballsparkle"), "root", 9);
    if shiny {
        play(host, entity, "cobblemon:shiny_ring", "shiny_particles,middle", 0);
    }
}

// ---- math: emitter spaces as an origin and a 3x3 matrix (MatrixWrapper) ----

type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];

const I3: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul(a: V3, k: f64) -> V3 {
    a.map(|x| x * k)
}

fn len(a: V3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn norm(v: V3) -> V3 {
    let l = len(v);
    if l < 1e-9 { [0.0; 3] } else { mul(v, 1.0 / l) }
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn mv(m: &M3, v: V3) -> V3 {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

fn mm(a: &M3, b: &M3) -> M3 {
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]))
}

fn diag(d: V3) -> M3 {
    [[d[0], 0.0, 0.0], [0.0, d[1], 0.0], [0.0, 0.0, d[2]]]
}

/// Matrix4f.getScale: the columns' lengths.
fn det(m: &M3) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn lens(m: &M3) -> V3 {
    [0, 1, 2].map(|c| len([m[0][c], m[1][c], m[2][c]]))
}

/// The rotation in `m` (getRotation): its columns normalized.
fn inv(m: &M3) -> M3 {
    let d = det(m);
    if d.abs() < 1e-12 {
        return I3;
    }
    let k = |a: usize, b: usize, c: usize, e: usize| (m[a][b] * m[c][e] - m[a][e] * m[c][b]) / d;
    [
        [k(1, 1, 2, 2), k(0, 2, 2, 1), k(0, 1, 1, 2)],
        [k(1, 2, 2, 0), k(0, 0, 2, 2), k(0, 2, 1, 0)],
        [k(1, 0, 2, 1), k(0, 1, 2, 0), k(0, 0, 1, 1)],
    ]
}

/// ParticleStorm.addAttackingFunctions: the target's place from the storm at `pos`, in emitter space `space`.
fn set_aim(sc: &mut Scope, space: &Frame, pos: V3, aim: Option<&Link>) {
    let Some(a) = aim else { return };
    let to = lock(a).o;
    let d = mv(&inv(&space.m), sub(pos, to));
    sc.set("v.target_deltax", d[0]);
    sc.set("v.target_deltay", -d[1]);
    sc.set("v.target_deltaz", d[2]);
    sc.set("v.target_distance", len(d));
}

fn rotation(m: &M3) -> M3 {
    let l = lens(m).map(|x| if x < 1e-12 { 1.0 } else { x });
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| m[r][c] / l[c]))
}

/// A counter-clockwise turn of `a` radians about axis 0 (x), 1 (y) or 2 (z).
fn rot(axis: usize, a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    match axis {
        0 => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
        1 => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        _ => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    o: V3,
    m: M3,
}

impl Frame {
    fn at(&self, p: V3) -> V3 {
        add(self.o, mv(&self.m, p))
    }
    fn then(&self, t: &Frame) -> Frame {
        Frame { o: self.at(t.o), m: mm(&self.m, &t.m) }
    }
    fn of(m: M3) -> Frame {
        Frame { o: [0.0; 3], m }
    }
}

/// A shared, live emitter space (a locator's, which the client tick moves).
type Link = Arc<Mutex<Frame>>;

fn link(f: Frame) -> Link {
    Arc::new(Mutex::new(f))
}

// ---- effects ----

fn ex(v: &Value) -> Expr {
    match v {
        Value::Number(n) => Expr::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => molang::parse(s).unwrap_or(Expr::Num(0.0)),
        Value::Bool(b) => Expr::Num(*b as u8 as f64),
        _ => Expr::Num(0.0),
    }
}

fn opt(v: &Value) -> Option<Expr> {
    (!v.is_null()).then(|| ex(v))
}

fn ex3(v: &Value) -> [Expr; 3] {
    [ex(&v[0]), ex(&v[1]), ex(&v[2])]
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

enum Life {
    Once(Expr),
    Looping(Expr, Expr),
    Expression(Expr, Expr),
}

enum Dir {
    Out,
    In,
    Vec([Expr; 3]),
}

enum Uv {
    Flip { base: [Expr; 2], step: [f64; 2], fps: f64, max: f64, stretch: bool, looping: bool },
    Expr([Expr; 2]),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Emitter,
    Bound,
    Particle,
    WithVelocity,
}

/// One ParticleEvent: a child effect, a sound_effect at the emitter, a q.sound(...) at the listener or an expression.
#[derive(Clone)]
enum Event {
    Particle(String, Kind),
    Sound(String),
    Ui(String, Expr, Expr),
    Expr(Expr),
}

fn event_list(v: &Value) -> Vec<Event> {
    v.as_array().into_iter().flatten().filter_map(|e| match e[0].as_str()? {
        "p" => {
            let kind = match e[2].as_str() {
                Some("emitter_bound") => Kind::Bound,
                Some("particle") => Kind::Particle,
                Some("particle_with_velocity") => Kind::WithVelocity,
                _ => Kind::Emitter,
            };
            Some(Event::Particle(e[1].as_str()?.into(), kind))
        }
        "s" => Some(Event::Sound(e[1].as_str()?.into())),
        "q" => Some(Event::Ui(e[1].as_str()?.into(), ex(&e[2]), ex(&e[3]))),
        "x" => Some(Event::Expr(ex(&e[1]))),
        _ => None,
    }).collect()
}

/// Lifetime events: on creation, on expiration and at seconds into the life.
#[derive(Default)]
struct Events {
    c: Vec<Event>,
    x: Vec<Event>,
    tl: Vec<(f64, Vec<Event>)>,
}

fn events(v: &Value) -> Events {
    Events {
        c: event_list(&v["c"]),
        x: event_list(&v["x"]),
        tl: v["tl"].as_array().into_iter().flatten().map(|t| (f(&t[0]), event_list(&t[1]))).collect(),
    }
}

/// EventTriggerTimeline.check: the events whose time is in `from..=to`.
fn timeline(tl: &[(f64, Vec<Event>)], from: f64, to: f64) -> Vec<Event> {
    tl.iter().filter(|(t, _)| (from..=to).contains(t)).flat_map(|(_, e)| e.iter().cloned()).collect()
}

enum Tint {
    None,
    Const([f32; 4]),
    Gradient(Expr, Vec<(f64, [f32; 4])>),
}

/// particle_motion_collision (ParticleCollision): radius, friction (collision_drag), bounciness, expire on contact.
struct Collision {
    enabled: Expr,
    radius: Expr,
    friction: Expr,
    bounce: Expr,
    expire: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Dynamic,
    Parametric,
    Static,
}

enum CurveKind {
    Linear(Vec<f64>),
    Bezier([f64; 4]),
    /// [time, value, slope], by time
    Chain(Vec<[f64; 3]>),
}

/// MoLangCurve: `name` set to the curve at `input` before each particle tick.
struct Curve {
    name: String,
    input: Expr,
    range: Expr,
    kind: CurveKind,
}

/// CubedBezierCurve.getY
fn bezier(v: [f64; 4], t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * v[0] + 3.0 * u * u * t * v[1] + 3.0 * u * t * t * v[2] + t * t * t * v[3]
}

/// The curve's value at `x` with horizontal range `range` (LinearMoLangCurve, BezierMoLangCurve,
/// BezierChainMoLangCurve.resolve).
fn curve_value(kind: &CurveKind, x: f64, range: f64) -> f64 {
    match kind {
        CurveKind::Linear(n) if !n.is_empty() => {
            let space = range / (n.len() - 1) as f64;
            let i = (x / space).floor();
            if i < 0.0 {
                n[0]
            } else if i as usize + 1 >= n.len() {
                n[n.len() - 1]
            } else {
                let i = i as usize;
                n[i] + (n[i + 1] - n[i]) * (x.rem_euclid(space) / space)
            }
        }
        CurveKind::Linear(_) => 0.0,
        CurveKind::Bezier(v) => bezier(*v, x / range),
        CurveKind::Chain(n) if n.len() >= 2 => {
            let p = x.clamp(0.0, 1.0);
            let i = (0..n.len() - 1).rev().find(|&i| p >= n[i][0]).unwrap_or(0);
            let (a, b) = (n[i], n[i + 1]);
            bezier([a[1], a[1] + a[2] / 3.0, b[1] - b[2] / 3.0, b[1]], (p - a[0]) / (b[0] - a[0]))
        }
        CurveKind::Chain(_) => 0.0,
    }
}

/// One effect of effects.rs, its Molang parsed.
struct Fx {
    kind: String,
    instant: bool,
    rate: Expr,
    max: Expr,
    life: Life,
    shape: String,
    offset: [Expr; 3],
    radius: Expr,
    half: [Expr; 3],
    surface: bool,
    dir: Dir,
    normal: [Expr; 3],
    lifetime: Expr,
    speed: Expr,
    accel: [Expr; 3],
    drag: Expr,
    motion: Motion,
    parametric: [Expr; 3],
    size: [Expr; 2],
    /// cols, rows, cell w, cell h, origin u, origin v
    grid: [f64; 6],
    uv: Uv,
    tint: Tint,
    ev: Events,
    pev: Events,
    /// emitter_initialization (creation, per update), particle_initialization (per update, per render)
    ei: [Option<Expr>; 2],
    pi: [Option<Expr>; 2],
    kill: Option<Expr>,
    curves: Vec<Curve>,
    /// emitter_local_space position, rotation and velocity (ParticleSpace).
    local: bool,
    local_rot: bool,
    local_vel: bool,
    /// cobblemon:emitter_space scaling "entity"
    entity_scale: bool,
    /// the shape's attachment options: position, rotation, scale
    attach: [bool; 3],
    collision: Option<Collision>,
}

fn rgba(v: &Value) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| v[i].as_f64().unwrap_or(1.0) as f32)
}

fn fx(e: &Value) -> Fx {
    let s = &e["shape"];
    let life = match e["life"][0].as_str() {
        Some("looping") => Life::Looping(ex(&e["life"][1]), ex(&e["life"][2])),
        Some("expression") => Life::Expression(ex(&e["life"][1]), ex(&e["life"][2])),
        _ => Life::Once(ex(&e["life"][1])),
    };
    let uv = &e["uv"];
    let g = &uv["g"];
    let fb = &uv["fb"];
    let b = |v: &Value| v.as_bool().unwrap_or(false);
    Fx {
        kind: e["t"].as_str().unwrap_or_default().into(),
        instant: e["rate"][0] == "instant",
        rate: ex(&e["rate"][1]),
        max: ex(&e["rate"][2]),
        life,
        shape: s["k"].as_str().unwrap_or("point").into(),
        offset: ex3(&s["o"]),
        radius: ex(&s["r"]),
        half: ex3(&s["h"]),
        surface: b(&s["s"]),
        dir: match s["d"].as_str() {
            Some("outwards") => Dir::Out,
            Some("inwards") => Dir::In,
            _ => Dir::Vec(ex3(&s["d"])),
        },
        normal: ex3(&s["n"]),
        lifetime: ex(&e["pl"]),
        speed: ex(&e["sp"]),
        accel: ex3(&e["ac"]),
        drag: ex(&e["dr"]),
        motion: match e["mo"].as_str() {
            Some("p") => Motion::Parametric,
            Some("s") => Motion::Static,
            _ => Motion::Dynamic,
        },
        parametric: ex3(&e["pm"]),
        size: [ex(&e["sz"][0]), ex(&e["sz"][1])],
        grid: [0, 1, 2, 3, 4, 5].map(|i| f(&g[i]).max(if i < 4 { 1.0 } else { 0.0 })),
        uv: if fb.is_object() {
            Uv::Flip {
                base: [ex(&fb["b"][0]), ex(&fb["b"][1])],
                step: [f(&fb["s"][0]), f(&fb["s"][1])],
                fps: f(&fb["f"]),
                max: f(&fb["m"]).max(1.0),
                stretch: b(&fb["st"]),
                looping: b(&fb["l"]),
            }
        } else {
            Uv::Expr([ex(&uv["e"][0]), ex(&uv["e"][1])])
        },
        tint: match &e["tint"] {
            Value::Array(_) => Tint::Const(rgba(&e["tint"])),
            Value::Object(o) => Tint::Gradient(
                ex(&o["i"]),
                o["g"].as_array().map(|g| g.iter().map(|s| (f(&s[0]), rgba(&s[1]))).collect()).unwrap_or_default(),
            ),
            _ => Tint::None,
        },
        ev: events(&e["ev"]),
        pev: events(&e["pev"]),
        ei: [opt(&e["ei"][0]), opt(&e["ei"][1])],
        pi: [opt(&e["pi"][0]), opt(&e["pi"][1])],
        kill: opt(&e["kill"]),
        curves: e["cv"].as_array().into_iter().flatten().map(|c| Curve {
            name: c[0].as_str().unwrap_or_default().into(),
            input: ex(&c[2]),
            range: ex(&c[3]),
            kind: match c[1].as_str() {
                Some("bezier") => CurveKind::Bezier([0, 1, 2, 3].map(|i| f(&c[4][i]))),
                Some("bezier_chain") => CurveKind::Chain(c[4].as_array().into_iter().flatten().map(|n| [f(&n[0]), f(&n[1]), f(&n[2])]).collect()),
                _ => CurveKind::Linear(c[4].as_array().into_iter().flatten().map(f).collect()),
            },
        }).collect(),
        local: b(&e["local"]),
        local_rot: b(&e["lr"]),
        local_vel: b(&e["lv"]),
        entity_scale: b(&e["es"]),
        attach: [0, 1, 2].map(|i| e["at"][i].as_bool().unwrap_or(i == 0)),
        collision: e["co"].is_object().then(|| Collision {
            enabled: ex(&e["co"]["e"]),
            radius: ex(&e["co"]["r"]),
            friction: ex(&e["co"]["dr"]),
            bounce: ex(&e["co"]["b"]),
            expire: b(&e["co"]["x"]),
        }),
    }
}

fn effects() -> &'static HashMap<String, Arc<Fx>> {
    static ALL: OnceLock<HashMap<String, Arc<Fx>>> = OnceLock::new();
    ALL.get_or_init(|| {
        let v: Value = serde_json::from_str(effects::EFFECTS).unwrap_or_default();
        v.as_object().map(|m| m.iter().map(|(k, e)| (k.clone(), Arc::new(fx(e)))).collect()).unwrap_or_default()
    })
}

// ---- sources: the entity a storm plays on ----

#[derive(Clone, Copy, Default)]
struct SrcSt {
    alive: bool,
    hidden: bool,
    /// ParticleStorm.getParticleColor: overrides the effect's tint (the campfire pot's bubble colour).
    color: Option<[f32; 4]>,
    /// A block source's tick refreshed it since the last client tick (else it is gone and so not alive).
    seen: bool,
    /// blocks a tick (deltaMovement)
    vel: V3,
    w: f64,
    h: f64,
    /// q.entity_scale: baseScale * effectiveScale * the scale attribute; and the attribute alone (v.entity_scale)
    qscale: f64,
    vscale: f64,
}

struct Src {
    id: u32,
    st: Mutex<SrcSt>,
    /// A block source (the campfire pot): its state is set by its block entity's tick, not read from an entity.
    block: bool,
}

/// Every source alive, refreshed each client tick.
static SRCS: Mutex<Vec<Weak<Src>>> = Mutex::new(Vec::new());

/// The q.* a storm's MoLang reads of its entity (ParticleStorm.spawn's entity_* query functions); a storm at a
/// position has none.
struct Q(Option<SrcSt>);

impl Query for Q {
    fn var(&self, name: &str) -> Val {
        let Some(s) = self.0 else { return Val::N(0.0) };
        Val::N(match name {
            "q.entity_width" => s.w,
            "q.entity_height" => s.h,
            "q.entity_size" => s.w.max(s.h),
            "q.entity_radius" => s.w.max(s.h) / 2.0,
            "q.entity_scale" => s.qscale,
            _ => 0.0,
        })
    }
}

fn q(src: &Option<Arc<Src>>) -> Q {
    Q(src.as_ref().map(|s| *lock(&s.st)))
}

// ---- locators ----

/// A Pokémon's locators as render.rs last posed them, relative to its position: by name, with its root's frame and
/// the scale it was drawn at.
struct Pose {
    locs: HashMap<String, Frame>,
    s: f64,
    qscale: f64,
    vscale: f64,
}

static POSES: Mutex<Option<HashMap<u32, Pose>>> = Mutex::new(None);
/// The entities whose poses are wanted: a request waits on them, or a storm follows their locators.
static WANT: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
/// The links following a locator of an entity, moved each client tick.
static FOLLOW: Mutex<Vec<(Weak<Mutex<Frame>>, u32, String)>> = Mutex::new(Vec::new());

/// ModelPart.translateAndRotate as a frame: move by the pivot in pixels, turn z, y, x, then scale.
fn part_frame(p: &ModelPart) -> Frame {
    let r = mm(&mm(&rot(2, p.z_rot as f64), &rot(1, p.y_rot as f64)), &rot(0, p.x_rot as f64));
    Frame { o: [p.x as f64 / 16.0, p.y as f64 / 16.0, p.z as f64 / 16.0], m: mm(&r, &diag([p.x_scale as f64, p.y_scale as f64, p.z_scale as f64])) }
}

/// `local` in locator `name`'s frame (set_pose's flip included) of posed model `m`, drawn turned `yaw` degrees about
/// y, scaled by `scale` and moved by `shift` (a renderer's pose stack, in that order).
pub fn locator_point(m: &ModelPart, yaw: f32, scale: [f32; 3], shift: [f32; 3], name: &str, local: [f32; 3]) -> Option<[f32; 3]> {
    let f3 = |v: [f32; 3]| v.map(|x| x as f64);
    let base = Frame::of(mm(&rot(1, (yaw as f64).to_radians()), &diag(f3(scale)))).then(&Frame { o: f3(shift), m: I3 });
    fn find(p: &ModelPart, at: Frame, name: &str) -> Option<Frame> {
        p.children().find_map(|(n, c)| {
            let f = at.then(&part_frame(c));
            if n.strip_prefix(crate::cosmetics::worn::PREFIX) == Some(name) { Some(f) } else { find(c, f, name) }
        })
    }
    let f = find(m, base, name)?.then(&Frame::of(diag([-1.0, -1.0, 1.0])));
    Some(f.at(f3(local)).map(|x| x as f32))
}

/// render.rs, as it draws Pokémon `id` (turned by `body` degrees, scaled by `s`) with its posed model `m`:
/// PosableState.updateLocatorPosition, every `internal_locator__` part's frame and the root bone's, kept while wanted.
/// `qscale`/`vscale` are q.entity_scale and the scale attribute.
pub fn set_pose(id: u32, body: f32, s: f32, qscale: f32, vscale: f32, m: &ModelPart) {
    if !lock(&WANT).as_ref().is_some_and(|w| w.contains(&id)) {
        return;
    }
    // LivingEntityRenderer: turn by 180 - bodyRot as render.rs does, scale, flip y and z (the -1.501 cancels the
    // model root's own 24 pixels)
    let base = Frame::of(mm(&mm(&rot(1, -(body as f64).to_radians()), &diag([s as f64; 3])), &diag([1.0, -1.0, -1.0])));
    let flip = Frame::of(diag([-1.0, -1.0, 1.0]));
    let mut locs = HashMap::new();
    fn walk(p: &ModelPart, at: Frame, flip: &Frame, locs: &mut HashMap<String, Frame>) {
        for (name, c) in p.children() {
            let f = at.then(&part_frame(c));
            match name.strip_prefix(crate::cosmetics::worn::PREFIX) {
                Some(l) => {
                    locs.insert(l.to_string(), f.then(flip));
                }
                None => walk(c, f, flip, locs),
            }
        }
    }
    walk(m, base, &flip, &mut locs);
    if let Some((_, root)) = m.children().find(|(n, _)| !n.starts_with('%') && !n.starts_with(crate::cosmetics::worn::PREFIX)) {
        locs.insert("root".into(), base.then(&part_frame(root)).then(&flip));
    }
    let pose = Pose { locs, s: s as f64, qscale: qscale as f64, vscale: vscale as f64 };
    lock(&POSES).get_or_insert_with(HashMap::new).insert(id, pose);
}

/// PosableState.getMatchingLocators: `name` itself, or `name` and a number (`hand1`, `hand2`).
fn matching(keys: &[String], name: &str) -> Vec<String> {
    let mut out: Vec<String> = keys.iter().filter(|k| k.strip_prefix(name).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()))).cloned().collect();
    out.sort();
    out
}

/// The locator frames of an entity, relative to its position: the posed ones, else PosableState's defaults from the
/// root (the yaw's turn when it hasn't been drawn) and the hitbox (`w` wide, `h` high).
fn locators(pose: Option<&Pose>, yaw: f64, w: f64, h: f64) -> HashMap<String, Frame> {
    let mut locs = pose.map(|p| p.locs.clone()).unwrap_or_default();
    let s = pose.map_or(1.0, |p| p.s).max(1e-6);
    let root = *locs.entry("root".into()).or_insert(Frame::of(rot(1, (180.0 - yaw).to_radians())));
    let at = |o: V3| root.then(&Frame { o, m: I3 });
    locs.entry("target".into()).or_insert(at([0.0, h / 2.0 / s, -w * 0.6 / s]));
    locs.entry("special_attack".into()).or_insert(at([0.0, h / 2.0 / s, -w * 0.6 / s]));
    locs.entry("middle".into()).or_insert(at([0.0, h / 2.0 / s, 0.0]));
    locs.entry("top".into()).or_insert(at([0.0, h / s, 0.0]));
    locs
}

/// An entity's position, yaw and box size on this client.
fn body(host: &dyn ClientHost, id: u32) -> Option<(V3, f64, f64, f64)> {
    let e = host.entity(id)?;
    let pos = e.position(host)?;
    let yaw = e.rotation(host).map_or(0.0, |r| r[0] as f64);
    let bb = e.bounding_box(host).unwrap_or([pos, pos]);
    Some((pos, yaw, bb[1][0] - bb[0][0], bb[1][1] - bb[0][1]))
}

// ---- storms ----

#[derive(Clone)]
enum SrcVel {
    Const(V3),
    Live,
}

/// One ParticleStorm.
struct Storm {
    fx: Arc<Fx>,
    space: Link,
    attached: Link,
    src: Option<Arc<Src>>,
    svel: SrcVel,
    scope: Arc<Mutex<Scope>>,
    age: u32,
    overflow: f64,
    started: bool,
    stopped: bool,
    /// One clone per live particle (the rate's particle count).
    token: Arc<()>,
    depth: u8,
    /// An animation keyframe's storm lives while this holds (render.rs's poseParticles).
    keep: Option<Arc<AtomicBool>>,
    /// The attack target's live place (ParticleStorm.targetPos), which child storms inherit.
    aim: Option<Link>,
}

const MAX_STORMS: usize = 256;
static STORMS: Mutex<Vec<Storm>> = Mutex::new(Vec::new());

/// Where a ParticleEvent runs: its storm (space, attachment, source, runtime) and the particle that fired it, if any.
struct EvCtx {
    space: Frame,
    attached: Link,
    src: Option<Arc<Src>>,
    svel: V3,
    scope: Arc<Mutex<Scope>>,
    depth: u8,
    /// the particle's position and velocity, else the storm's position
    at: V3,
    pvel: Option<V3>,
    aim: Option<Link>,
}

/// Particle events fired by the providers, run by the next client tick.
static EVENTS: Mutex<Vec<(Vec<Event>, EvCtx)>> = Mutex::new(Vec::new());

/// ParticleEvent.run.
fn run_events(host: &mut dyn ClientHost, evs: &[Event], c: &EvCtx, out: &mut Vec<Storm>) {
    for ev in evs {
        match ev {
            Event::Particle(id, kind) => {
                let Some(fx) = effects().get(id) else { continue };
                if c.depth >= 8 {
                    continue;
                }
                let (space, attached, svel) = match kind {
                    Kind::Emitter => {
                        let l = link(c.space);
                        (l.clone(), l, SrcVel::Const(c.svel))
                    }
                    Kind::Bound => (link(c.space), c.attached.clone(), SrcVel::Live),
                    Kind::Particle | Kind::WithVelocity => {
                        let l = link(Frame { o: c.at, m: c.space.m });
                        let v = if *kind == Kind::WithVelocity { c.pvel.unwrap_or([0.0; 3]) } else { [0.0; 3] };
                        (l.clone(), l, SrcVel::Const(v))
                    }
                };
                let s = Storm::new(host, fx.clone(), space, attached, c.src.clone(), svel, c.depth + 1, c.aim.clone(), out);
                out.push(s);
            }
            // world.playLocalSound(..., SoundSource.NEUTRAL, 1, 1)
            Event::Sound(id) => {
                host.play_local_sound(&SoundPlay::at(id, SoundSource::Neutral, c.at), 0);
            }
            // ClientMoLangFunctions "sound": SimpleSoundInstance.forUI(sound, pitch, volume)
            Event::Ui(id, volume, pitch) => {
                let (qq, mut s) = (q(&c.src), lock(&c.scope));
                let (v, p) = (volume.num(0.0, &qq, &mut s), pitch.num(0.0, &qq, &mut s));
                drop(s);
                host.play_local_sound(&SoundPlay::ui(id).with_volume(v as f32).with_pitch(p as f32), 0);
            }
            Event::Expr(x) => {
                x.run(0.0, &q(&c.src), &mut lock(&c.scope));
            }
        }
    }
}

impl Storm {
    /// ParticleStorm's init (creation expression and events), then spawn() (the entity variables).
    #[allow(clippy::too_many_arguments)]
    fn new(host: &mut dyn ClientHost, fx: Arc<Fx>, space: Link, attached: Link, src: Option<Arc<Src>>, svel: SrcVel, depth: u8, aim: Option<Link>, out: &mut Vec<Storm>) -> Storm {
        let s = Storm { fx, space, attached, src, svel, scope: Arc::default(), age: 0, overflow: 0.0, started: false, stopped: false, token: Arc::new(()), depth, keep: None, aim };
        // separate statements: space and attached can be the same Arc (see ctx)
        let sp = *lock(&s.space);
        let at = lock(&s.attached).o;
        set_aim(&mut lock(&s.scope), &sp, at, s.aim.as_ref());
        if let Some(e) = &s.fx.ei[0] {
            e.run(0.0, &q(&s.src), &mut lock(&s.scope));
        }
        let evs = s.fx.ev.c.clone();
        if !evs.is_empty() {
            run_events(host, &evs, &s.ctx(None), out);
        }
        if let Some(st) = s.src.as_ref().map(|x| *lock(&x.st)) {
            let mut sc = lock(&s.scope);
            for (k, v) in [("width", st.w), ("height", st.h), ("size", st.w.max(st.h)), ("radius", st.w.max(st.h) / 2.0), ("scale", st.vscale)] {
                sc.set(&format!("v.entity_{k}"), v);
            }
        }
        s
    }

    fn src_vel(&self) -> V3 {
        match &self.svel {
            SrcVel::Const(v) => *v,
            SrcVel::Live => self.src.as_ref().map_or([0.0; 3], |s| lock(&s.st).vel),
        }
    }

    /// The event context with this storm's position, or a particle's position and velocity.
    fn ctx(&self, particle: Option<(V3, V3)>) -> EvCtx {
        // separate statements: space and attached can be the same Arc, and struct-literal guards live to the end
        let space = *lock(&self.space);
        let at = particle.map_or_else(|| lock(&self.attached).o, |p| p.0);
        EvCtx {
            space,
            attached: self.attached.clone(),
            src: self.src.clone(),
            svel: self.src_vel(),
            scope: self.scope.clone(),
            depth: self.depth,
            at,
            pvel: particle.map(|p| p.1),
            aim: self.aim.clone(),
        }
    }

    /// ParticleStorm.tick: false once it is gone (its expiration events run then).
    fn tick(&mut self, host: &mut dyn ClientHost, out: &mut Vec<Storm>) -> bool {
        let fx = self.fx.clone();
        // stopped: a lifetime of 0, so removed now; a source removed stops and removes it
        let dead = self.src.as_ref().is_some_and(|s| !lock(&s.st).alive) || self.keep.as_ref().is_some_and(|k| !k.load(Ordering::Relaxed));
        if self.stopped || dead {
            let evs = fx.ev.x.clone();
            run_events(host, &evs, &self.ctx(None), out);
            return false;
        }
        // ParticleStorm.tick suspends emission while the source is invisible.
        if self.src.as_ref().is_some_and(|s| lock(&s.st).hidden) {
            return true;
        }
        let att = *lock(&self.attached);
        if !Arc::ptr_eq(&self.space, &self.attached) {
            let mut sp = lock(&self.space);
            if fx.attach[0] {
                sp.o = att.o;
            }
            if fx.attach[1] || fx.attach[2] {
                let r = rotation(if fx.attach[1] { &att.m } else { &sp.m });
                let s = lens(if fx.attach[2] { &att.m } else { &sp.m });
                sp.m = mm(&r, &diag(s));
            }
        }
        let age = self.age as f64;
        let evs = timeline(&fx.ev.tl, (age - 1.0) / 20.0, age / 20.0);
        if !evs.is_empty() {
            run_events(host, &evs, &self.ctx(None), out);
        }
        let qq = q(&self.src);
        let sp = *lock(&self.space);
        let mut sc = lock(&self.scope);
        set_aim(&mut sc, &sp, att.o, self.aim.as_ref());
        for i in 1..=4 {
            sc.set(&format!("v.emitter_random_{i}"), molang::random());
        }
        sc.set("v.emitter_age", age / 20.0);
        if let Some(e) = &fx.ei[1] {
            e.run(0.0, &qq, &mut sc);
        }
        // ParticleEmitterLifetime.getAction: GO, NOTHING, STOP or RESET
        let secs = age / 20.0;
        let go = match &fx.life {
            Life::Once(a) => {
                let a = a.num(0.0, &qq, &mut sc);
                sc.set("v.emitter_lifetime", a);
                if secs > a { None } else { Some(true) }
            }
            Life::Looping(a, s) => {
                let (a, s) = (a.num(0.0, &qq, &mut sc), s.num(0.0, &qq, &mut sc));
                if secs > a && s == 0.0 {
                    None
                } else if secs % (a + s) < a {
                    Some(true)
                } else {
                    self.started = false;
                    Some(false)
                }
            }
            Life::Expression(a, x) => {
                if self.started {
                    if x.num(0.0, &qq, &mut sc) != 0.0 { None } else { Some(true) }
                } else {
                    Some(a.num(0.0, &qq, &mut sc) != 0.0)
                }
            }
        };
        match go {
            None => self.stopped = true,
            Some(true) => {
                apply_curves(&fx, &qq, &mut sc);
                // ParticleEmitterRate.getEmitCount
                let n = if fx.instant {
                    if self.started { 0 } else { fx.rate.num(0.0, &qq, &mut sc) as i64 }
                } else {
                    let max = fx.max.num(0.0, &qq, &mut sc) as i64;
                    let active = Arc::strong_count(&self.token) as i64 - 1;
                    if active >= max {
                        0
                    } else {
                        let t = fx.rate.num(0.0, &qq, &mut sc) / 20.0 + self.overflow;
                        let n = t as i64;
                        self.overflow = t - n as f64;
                        n.min(max - active)
                    }
                };
                self.started = true;
                drop(sc);
                for _ in 0..n.max(0) {
                    self.spawn(host, att.o, out);
                }
            }
            Some(false) => {}
        }
        self.age += 1;
        true
    }

    /// ParticleStorm.spawnParticle: a place from the shape in emitter space, a velocity from the motion.
    fn spawn(&mut self, host: &mut dyn ClientHost, storm_pos: V3, out: &mut Vec<Storm>) {
        let fx = self.fx.clone();
        let Some(key) = KEYS.get().and_then(|k| k.get(&fx.kind)) else { return };
        let qq = q(&self.src);
        let mut sc = lock(&self.scope);
        for i in 1..=4 {
            sc.set(&format!("v.particle_random_{i}"), molang::random());
        }
        let (rel, center) = shape_pos(&fx, &qq, &mut sc);
        let space = *lock(&self.space);
        let xf = |p: V3| if fx.attach[2] { space.at(p) } else { add(space.o, mv(&rotation(&space.m), p)) };
        let (pos, center) = (xf(rel), xf(center));
        let mut vel = if fx.motion == Motion::Dynamic {
            let dir = match &fx.dir {
                Dir::Out => {
                    let d = sub(pos, center);
                    if d == [0.0; 3] { [0; 3].map(|_| molang::random() * 2.0 - 1.0) } else { d }
                }
                Dir::In => sub(center, pos),
                Dir::Vec(d) => mv(&space.m, [0, 1, 2].map(|i| d[i].num(0.0, &qq, &mut sc))),
            };
            mul(norm(dir), fx.speed.num(0.0, &qq, &mut sc) / 20.0)
        } else {
            [0.0; 3]
        };
        if fx.local_vel {
            vel = add(vel, self.src_vel());
        }
        let mut scope = sc.clone();
        drop(sc);
        let lifetime = (fx.lifetime.num(0.0, &qq, &mut scope) * 20.0) as i32;
        let init = Init {
            fx: fx.clone(),
            scope,
            local: sub(pos, storm_pos),
            origin: storm_pos,
            frame: if fx.local { self.space.clone() } else { link(space) },
            space: self.space.clone(),
            attached: self.attached.clone(),
            storm: self.scope.clone(),
            src: self.src.clone(),
            token: self.token.clone(),
            invisible: false,
            depth: self.depth,
            age: 0,
            lifetime,
            vel,
            last: None,
            aim: self.aim.clone(),
        };
        lock(&PENDING).push((bits(pos), init, 0));
        if host.add_particle(&ParticleOptions::simple(*key), pos, [0.0; 3]) {
            let evs = fx.pev.c.clone();
            if !evs.is_empty() {
                run_events(host, &evs, &self.ctx(Some((pos, vel))), out);
            }
        } else {
            lock(&PENDING).pop();
        }
    }
}

fn apply_curves(fx: &Fx, qq: &Q, sc: &mut Scope) {
    for c in &fx.curves {
        let (x, r) = (c.input.num(0.0, qq, sc), c.range.num(0.0, qq, sc));
        sc.set(&c.name, curve_value(&c.kind, x, r));
    }
}

fn rand_to(x: f64) -> f64 {
    molang::random() * x
}

/// The emitter shape's new particle place and its center, in emitter space (ParticleEmitterShape
/// getNewParticlePosition, getCenter): the offset's x is mirrored.
fn shape_pos(fx: &Fx, qq: &Q, sc: &mut Scope) -> (V3, V3) {
    let mut e3 = |e: &[Expr; 3]| [0, 1, 2].map(|i| e[i].num(0.0, qq, sc));
    let o = e3(&fx.offset);
    let center = [-o[0], o[1], o[2]];
    let rel = match fx.shape.as_str() {
        "sphere" => {
            let r = fx.radius.num(0.0, qq, sc) * if fx.surface { 1.0 } else { molang::random() };
            let (t, p) = (rand_to(std::f64::consts::TAU), rand_to(std::f64::consts::TAU));
            [r * t.cos() * p.sin(), r * t.sin() * p.sin(), r * p.cos()]
        }
        "disc" => {
            let n = norm(e3(&fx.normal));
            let n = if n == [0.0; 3] { [0.0, 1.0, 0.0] } else { n };
            let r = fx.radius.num(0.0, qq, sc);
            let d = if fx.surface { r } else { rand_to(r) };
            let t = rand_to(std::f64::consts::TAU);
            mv(&rotate_to([0.0, 1.0, 0.0], n), [d * t.cos(), 0.0, d * t.sin()])
        }
        "box" => {
            let s = e3(&fx.half).map(|h| h * 2.0 + 0.0001);
            let mut p = s.map(|x| rand_to(x) - x / 2.0);
            if fx.surface {
                let face = (molang::random() * 6.0) as usize % 6;
                p[face / 2] = if face % 2 == 0 { -s[face / 2] / 2.0 } else { s[face / 2] / 2.0 };
            }
            p
        }
        _ => [0.0; 3],
    };
    (add(center, rel), center)
}

/// The shortest turn taking unit `a` to unit `b` (getRotationMatrix).
fn rotate_to(a: V3, b: V3) -> M3 {
    let v = cross(a, b);
    let c = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    if c < -1.0 + 1e-9 {
        return diag([1.0, -1.0, -1.0]);
    }
    let k = [[0.0, -v[2], v[1]], [v[2], 0.0, -v[0]], [-v[1], v[0], 0.0]];
    let k2 = mm(&k, &k);
    [0, 1, 2].map(|r| [0, 1, 2].map(|col| I3[r][col] + k[r][col] + k2[r][col] / (1.0 + c)))
}

// ---- particles ----

/// A particle's SnowstormParticle state, handed from the spawn to the provider's first tick by position.
struct Init {
    fx: Arc<Fx>,
    scope: Scope,
    /// where it is from `origin`, unturned
    local: V3,
    origin: V3,
    /// its matrixWrapper: the storm's live space in local space, else the space it spawned in
    frame: Link,
    space: Link,
    attached: Link,
    storm: Arc<Mutex<Scope>>,
    src: Option<Arc<Src>>,
    #[allow(dead_code)]
    token: Arc<()>,
    invisible: bool,
    depth: u8,
    age: i32,
    lifetime: i32,
    vel: V3,
    /// Where it was and how far it moved at its last tick (for the blocks client_tick looks up), when it collides.
    last: Option<(V3, V3, f64)>,
    aim: Option<Link>,
}

impl Init {
    fn ctx(&self, pos: V3) -> EvCtx {
        EvCtx {
            space: *lock(&self.space),
            attached: self.attached.clone(),
            src: self.src.clone(),
            svel: self.src.as_ref().map_or([0.0; 3], |s| lock(&s.st).vel),
            scope: self.storm.clone(),
            depth: self.depth,
            at: pos,
            pvel: Some(self.vel),
            aim: self.aim.clone(),
        }
    }
}

/// Spawned lately, by the spawn position's bits, until the particle's first tick takes it (a new particle's first
/// tick can come after the next client tick, so an entry lasts 3 of them).
static PENDING: Mutex<Vec<([u64; 3], Init, u8)>> = Mutex::new(Vec::new());
/// Live particles' Init, slot (state[0] - 1) of a ring.
static LIVE: Mutex<Vec<Option<Init>>> = Mutex::new(Vec::new());
const RING: usize = 8192;
static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bits(p: V3) -> [u64; 3] {
    p.map(f64::to_bits)
}

pub struct Provider(Arc<Fx>);

impl ParticleProvider for Provider {
    fn tick(&self, p: &mut ModParticle) {
        let fx = &self.0;
        let mut live = lock(&LIVE);
        if live.len() < RING {
            live.resize_with(RING, || None);
        }
        if p.state[0] == 0.0 {
            let mut pending = lock(&PENDING);
            let i = pending.iter().position(|(k, ..)| *k == bits(p.previous) || *k == bits(p.position));
            let Some(i) = i else {
                p.removed = true;
                return;
            };
            let slot = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % RING;
            live[slot] = Some(pending.swap_remove(i).1);
            p.state[0] = (slot + 1) as f64;
            // its own age and lifetime decide when it goes
            p.lifetime = i32::MAX;
        }
        let slot = (p.state[0] as usize).saturating_sub(1) % RING;
        let Some(it) = live[slot].as_mut() else {
            p.removed = true;
            return;
        };
        if fx.local {
            it.origin = lock(&it.frame).o;
        }
        let qq = q(&it.src);
        let sc = &mut it.scope;
        for i in 1..=4 {
            sc.set(&format!("v.emitter_random_{i}"), molang::random());
        }
        sc.set("v.particle_age", it.age as f64 / 20.0);
        sc.set("v.particle_lifetime", it.lifetime as f64 / 20.0);
        apply_curves(fx, &qq, sc);
        if let Some(e) = &fx.pi[0] {
            e.run(0.0, &qq, sc);
        }
        let kill = fx.kill.as_ref().is_some_and(|k| k.num(0.0, &qq, sc) != 0.0);
        if it.age >= it.lifetime || kill {
            expire(&mut live[slot], p);
            return;
        }
        // ParticleMotion.getVelocity: dynamic acceleration and drag in blocks/s², kept in blocks/tick
        match fx.motion {
            Motion::Dynamic => {
                let a = [0, 1, 2].map(|i| fx.accel[i].num(0.0, &qq, sc));
                let drag = fx.drag.num(0.0, &qq, sc);
                it.vel = [0, 1, 2].map(|i| it.vel[i] + (a[i] - it.vel[i] * 20.0 * drag) / 400.0);
            }
            Motion::Parametric => {
                let r = [0, 1, 2].map(|i| fx.parametric[i].num(0.0, &qq, sc));
                it.vel = sub(lock(&it.frame).at(r), p.position);
            }
            Motion::Static => {}
        }
        it.age += 1;
        // SnowstormParticle.move: world-space particles with collision enabled and a radius collide
        let mut d = it.vel;
        it.last = None;
        if d != [0.0; 3] {
            if let Some(c) = fx.collision.as_ref().filter(|_| !fx.local) {
                let r = c.radius.num(0.0, &qq, sc);
                if c.enabled.num(0.0, &qq, sc) != 0.0 && r > 0.0 {
                    let (friction, bounce) = (c.friction.num(0.0, &qq, sc), c.bounce.num(0.0, &qq, sc));
                    let boxes = lock(&BOXES).as_ref().and_then(|b| b.get(&slot).cloned()).unwrap_or_default();
                    match collide(&boxes, p.position, r, d, &mut it.vel, friction, bounce, c.expire) {
                        Some(n) => d = n,
                        None => {
                            expire(&mut live[slot], p);
                            return;
                        }
                    }
                    it.last = Some((p.position, d, r));
                }
            }
            it.local = add(it.local, d);
        }
        let local = if fx.local_rot { mv(&lock(&it.attached).m, it.local) } else { it.local };
        p.position = add(it.origin, local);
        p.velocity = it.vel;
        let age = it.age as f64;
        let evs = timeline(&fx.pev.tl, (age - 1.0) / 20.0, age / 20.0);
        if !evs.is_empty() {
            lock(&EVENTS).push((evs, it.ctx(p.position)));
        }
        // SnowstormParticle.render runs after tick's age++: randoms, age and curves again before the render expressions
        let (age_s, life_s) = (it.age as f64 / 20.0, it.lifetime as f64 / 20.0);
        let sc = &mut it.scope;
        for i in 1..=4 {
            sc.set(&format!("v.emitter_random_{i}"), molang::random());
        }
        sc.set("v.particle_age", age_s);
        sc.set("v.particle_lifetime", life_s);
        apply_curves(fx, &qq, sc);
        if let Some(e) = &fx.pi[1] {
            e.run(0.0, &qq, sc);
        }
        let n = |e: &Expr, sc: &mut Scope| e.num(0.0, &qq, sc);
        p.size = (n(&fx.size[0], sc).max(n(&fx.size[1], sc)) / 1.5) as f32;
        let (page, plife) = (sc.get("v.particle_age").unwrap_or(0.0), sc.get("v.particle_lifetime").unwrap_or(0.0));
        let [cols, rows, cw, ch, ou, ov] = fx.grid;
        let (u, w) = match &fx.uv {
            Uv::Flip { base, step, fps, max, stretch, looping } => {
                let k = if *stretch { (page / plife.max(0.05) * max).floor() } else { (page * fps).floor() };
                let k = if *looping { k % max } else { k.min(max - 1.0) };
                (n(&base[0], sc) + step[0] * k, n(&base[1], sc) + step[1] * k)
            }
            Uv::Expr(e) => (n(&e[0], sc), n(&e[1], sc)),
        };
        let col = (((u - ou) / cw).round().max(0.0)).min(cols - 1.0);
        let row = (((w - ov) / ch).round().max(0.0)).min(rows - 1.0);
        p.frame = (row * cols + col) as u32;
        // ParticleStorm.setInvisible marks existing particles permanently.
        // New particles after the source becomes visible start with a fresh flag.
        let source = it.src.as_ref().map(|s| *lock(&s.st));
        it.invisible |= source.is_some_and(|s| s.hidden);
        let over = source.and_then(|s| s.color);
        p.rgba = match &fx.tint {
            _ if it.invisible => [0.0; 4],
            _ if over.is_some() => over.unwrap_or([1.0; 4]),
            Tint::None => [1.0; 4],
            Tint::Const(c) => *c,
            Tint::Gradient(i, stops) => gradient(stops, n(i, sc)),
        };
    }
}

/// runExpirationEvents and remove.
fn expire(slot: &mut Option<Init>, p: &mut ModParticle) {
    if let Some(it) = slot.take() {
        if !it.fx.pev.x.is_empty() {
            lock(&EVENTS).push((it.fx.pev.x.clone(), it.ctx(p.position)));
        }
    }
    p.removed = true;
}

/// World collision boxes ([min x, y, z, max x, y, z]) around each colliding live particle, by its slot, as the client
/// tick found them.
static BOXES: Mutex<Option<HashMap<usize, Vec<[f64; 6]>>>> = Mutex::new(None);

/// SnowstormParticle.checkCollision: the movement `m` of a particle at `pos` with a box of `r` each side resolved
/// against `boxes` (y first, then the horizontal axis it moves most along), bouncing or sliding with friction.
/// None when it expires on contact.
#[allow(clippy::too_many_arguments)]
fn collide(boxes: &[[f64; 6]], pos: [f64; 3], r: f64, m: [f64; 3], vel: &mut [f64; 3], friction: f64, bounce: f64, expire: bool) -> Option<[f64; 3]> {
    const MAX_FRICTION_STEP: f64 = 0.005; // MAXIMUM_DISTANCE_CHANGE_PER_TICK_FOR_FRICTION
    // AABB.ofSize(pos, r, r, r)
    let mut bb = [pos[0] - r / 2.0, pos[1] - r / 2.0, pos[2] - r / 2.0, pos[0] + r / 2.0, pos[1] + r / 2.0, pos[2] + r / 2.0];
    let swept = |b: &[f64; 6]| (0..3).all(|i| {
        let (lo, hi) = (bb[i] + m[i].min(0.0), bb[i + 3] + m[i].max(0.0));
        b[i] < hi && b[i + 3] > lo
    });
    let near: Vec<[f64; 6]> = boxes.iter().filter(|b| swept(b)).copied().collect();
    if near.is_empty() {
        return Some(m);
    }
    if expire {
        return None;
    }
    let (mut out, mut bouncing, mut sliding) = (m, false, false);
    let order = if m[0].abs() < m[2].abs() { [1, 2, 0] } else { [1, 0, 2] };
    for axis in order {
        if out[axis] == 0.0 {
            continue;
        }
        // Shapes.collide on one axis: shorten the move to the nearest face of a box overlapping on the other two
        let mut d = out[axis];
        for b in &near {
            if !(0..3).filter(|&i| i != axis).all(|i| b[i] < bb[i + 3] - 1e-7 && b[i + 3] > bb[i] + 1e-7) {
                continue;
            }
            if d > 0.0 && b[axis] >= bb[axis + 3] - 1e-7 {
                d = d.min(b[axis] - bb[axis + 3]);
            } else if d < 0.0 && b[axis + 3] <= bb[axis] + 1e-7 {
                d = d.max(b[axis + 3] - bb[axis]);
            }
        }
        if d.abs() < 1e-7 {
            d = 0.0;
        }
        if d != 0.0 {
            bb[axis] += d;
            bb[axis + 3] += d;
            out[axis] = d;
        } else if bounce > 0.0 && m[axis].abs() > MAX_FRICTION_STEP {
            vel[axis] = -bounce * m[axis];
            out[axis] = vel[axis];
            bouncing = true;
        } else {
            sliding |= friction > 0.0;
            vel[axis] = 0.0;
            out[axis] = 0.0;
        }
    }
    if sliding && !bouncing {
        let len = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
        if len * 20.0 < friction {
            *vel = [0.0; 3];
            out = [0.0; 3];
        } else {
            *vel = vel.map(|x| x - x / len * friction / 20.0);
            out = *vel;
        }
    }
    Some(out)
}

fn gradient(stops: &[(f64, [f32; 4])], t: f64) -> [f32; 4] {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else { return [1.0; 4] };
    if t <= first.0 {
        return first.1;
    }
    for w in stops.windows(2) {
        let ((t0, a), (t1, b)) = (w[0], w[1]);
        if t <= t1 {
            let k = if t1 > t0 { ((t - t0) / (t1 - t0)) as f32 } else { 1.0 };
            return [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * k);
        }
    }
    last.1
}

// ---- registration ----

static KEYS: OnceLock<HashMap<String, ParticleKey>> = OnceLock::new();
static CLOUD: OnceLock<ParticleKey> = OnceLock::new();

/// Vanilla's cloud particle, for a Poké Ball that misses (EmptyPokeBallEntity.onHitBlock).
pub fn cloud() -> Option<ParticleKey> {
    CLOUD.get().copied()
}

/// register: a particle key for every effect's type.
pub fn register(r: &mut dyn mod_api::Registrar) {
    let keys = effects().values().map(|fx| (fx.kind.clone(), r.particle_key(&fx.kind))).collect();
    let _ = KEYS.set(keys);
    let _ = CLOUD.set(r.particle_key("minecraft:cloud"));
    honey::register(r);
}

/// register_particle_providers: one provider per effect type.
pub fn providers(providers: &mut dyn mod_api::ParticleProviders) {
    for fx in effects().values() {
        providers.register(fx.kind.clone(), Arc::new(Provider(fx.clone())));
    }
}

/// register_particle_groups: `alpha` effects cut out with the terrain, `blend`/`add` ones translucent.
pub fn groups(groups: &mut Vec<ParticleGroup>) {
    let (mut cut, mut blend): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let v: Value = serde_json::from_str(effects::EFFECTS).unwrap_or_default();
    for e in v.as_object().into_iter().flat_map(|m| m.values()) {
        let kind = e["t"].as_str().unwrap_or_default().to_string();
        if e["m"] == "alpha" { cut.push(kind) } else { blend.push(kind) }
    }
    groups.push(ParticleGroup { id: "cobblemon:snowstorm_cutout".into(), blend: ParticleBlend::Opaque, particles: cut });
    groups.push(ParticleGroup { id: "cobblemon:snowstorm_blend".into(), blend: ParticleBlend::Translucent, particles: blend });
}


// ---- requests: effects the server or this client asked for, started once their entity is here ----

enum Target {
    Pos(V3),
    /// At a position, alive and coloured by a block's source.
    Block(V3, Arc<Src>),
    /// The first of `locs` the entity has (exact names, or also with a number after them unless `exact`).
    Entity { id: u32, locs: Vec<String>, exact: bool },
}

struct Req {
    effect: String,
    target: Target,
    delay: u32,
    /// ticks left to wait for an entity this client hasn't seen yet, and for render.rs to pose a Pokémon
    wait: u32,
    pose_wait: u32,
    keep: Option<Arc<AtomicBool>>,
    /// the entity the effect aims at and its locators to try
    aim: Option<(u32, Vec<String>)>,
}

static REQS: Mutex<Vec<Req>> = Mutex::new(Vec::new());

fn request(effect: &str, target: Target, delay: u32, aim: Option<(u32, Vec<String>)>) {
    if let Target::Entity { id, .. } = &target {
        lock(&WANT).get_or_insert_with(HashSet::new).extend([Some(*id), aim.as_ref().map(|a| a.0)].into_iter().flatten());
    }
    lock(&REQS).push(Req { effect: effect.into(), target, delay, wait: 40, pose_wait: 2, keep: None, aim });
}

pub struct PlayHandler;

impl IPayloadHandler for PlayHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let text = String::from_utf8_lossy(&payload.0);
        let w: Vec<&str> = text.split(' ').collect();
        if w.first() == Some(&"pos") {
            let n: Vec<f64> = w.iter().skip(1).take(3).filter_map(|s| s.parse().ok()).collect();
            if let (3, Some(effect)) = (n.len(), w.get(4)) {
                request(effect, Target::Pos([n[0], n[1], n[2]]), 0, None);
            }
            return Ok(());
        }
        let (Some(Ok(id)), Some(Ok(delay)), Some(effect)) = (w.first().map(|s| s.parse()), w.get(1).map(|s| s.parse()), w.get(2)) else {
            return Ok(());
        };
        let locs = w.get(3).copied().unwrap_or("root").split(',').map(String::from).collect();
        let split = |s: &str| s.split(',').map(String::from).collect();
        let aim = w.get(4).and_then(|t| t.parse().ok()).map(|t| (t, split(w.get(5).copied().unwrap_or("target"))));
        request(effect, Target::Entity { id, locs, exact: false }, delay, aim);
        Ok(())
    }
}

/// The campfire pots' bubble sources and their particle cooldowns, by position.
static POTS: Mutex<Vec<([i32; 3], Arc<Src>, u32)>> = Mutex::new(Vec::new());

/// Client, each tick of a campfire pot at `pos`: CampfireBlockEntity.clientTick's particleCooldown (20 ticks) and
/// particleEntityHandler, a broth_bubbles storm at `at` while `cooking`, coloured `argb`, living while it cooks.
pub fn broth_bubbles(pos: [i32; 3], cooking: bool, argb: u32, at: V3) {
    let c = [16, 8, 0, 24].map(|s| ((argb >> s) & 0xFF) as f32 / 255.0);
    let mut pots = lock(&POTS);
    pots.retain(|p| Arc::strong_count(&p.1) > 1 || p.0 == pos);
    let i = match pots.iter().position(|p| p.0 == pos) {
        Some(i) => i,
        None => {
            let src = Arc::new(Src { id: u32::MAX, st: Mutex::new(SrcSt { qscale: 1.0, vscale: 1.0, ..SrcSt::default() }), block: true });
            pots.push((pos, src, 0));
            pots.len() - 1
        }
    };
    let (_, src, cooldown) = &mut pots[i];
    {
        let mut st = lock(&src.st);
        st.alive = cooking;
        st.seen = true;
        st.color = Some(c);
    }
    if *cooldown > 0 {
        *cooldown -= 1;
        return;
    }
    if cooking {
        lock(&REQS).push(Req { effect: "cobblemon:broth_bubbles".into(), target: Target::Block(at, src.clone()), delay: 0, wait: 0, pose_wait: 0, keep: None, aim: None });
    }
    *cooldown = 20;
}

/// Client: entity `entity` plays `effect` at every visible locator whose name contains `sub` (lowercase), as
/// AspectParticleMap's LocatorResolvers.containing does.
pub fn play_containing(entity: u32, effect: &str, sub: &str) {
    request(effect, Target::Entity { id: entity, locs: vec![format!("*{sub}")], exact: false }, 0, None);
}

/// ParticleData.amount(): the options' particle setting halves (decreased) or quarters (minimal) it, in whole numbers.
pub fn setting_amount(amount: u32, setting: u8) -> u32 {
    match setting {
        0 => amount,
        1 => amount / 2,
        _ => amount / 4,
    }
}

/// Client: entity `entity` plays `effect` at `locator` now (the exact locator, else none), as an animation's
/// particle_effects and q.particle do.
pub fn play_local(entity: u32, effect: &str, locator: &str) {
    request(effect, Target::Entity { id: entity, locs: vec![locator.into()], exact: true }, 0, None);
}

/// Client: an animation's particle keyframe for entity `entity` at `locator` (else `root`), living while `keep`
/// holds; the storm drops its clone of `keep` when it ends (BedrockParticleKeyframe.run).
pub fn play_kept(entity: u32, effect: &str, locator: &str, keep: Arc<AtomicBool>) {
    lock(&WANT).get_or_insert_with(HashSet::new).insert(entity);
    let target = Target::Entity { id: entity, locs: vec![locator.into(), "root".into()], exact: true };
    lock(&REQS).push(Req { effect: effect.into(), target, delay: 0, wait: 40, pose_wait: 2, keep: Some(keep), aim: None });
}

/// The live source for entity `id`, shared by its storms.
fn source(id: u32) -> Arc<Src> {
    let mut srcs = lock(&SRCS);
    if let Some(s) = srcs.iter().filter_map(Weak::upgrade).find(|s| s.id == id) {
        return s;
    }
    let s = Arc::new(Src { id, st: Mutex::new(SrcSt { alive: true, qscale: 1.0, vscale: 1.0, ..SrcSt::default() }), block: false });
    srcs.push(Arc::downgrade(&s));
    s
}

/// Starts a request whose time has come: true once it is done with (started, or given up).
fn start(host: &mut dyn ClientHost, r: &mut Req, out: &mut Vec<Storm>) -> bool {
    if r.delay > 0 {
        r.delay -= 1;
        return false;
    }
    let Some(fx) = effects().get(&r.effect).cloned() else { return true };
    let (id, locs, exact) = match &r.target {
        // SnowstormParticlePacket: an emitter space at the position, nothing attached
        Target::Pos(p) => {
            let l = link(Frame { o: *p, m: I3 });
            let s = Storm::new(host, fx, l.clone(), l, None, SrcVel::Const([0.0; 3]), 0, None, out);
            out.push(s);
            return true;
        }
        Target::Block(p, src) => {
            let l = link(Frame { o: *p, m: I3 });
            let s = Storm::new(host, fx, l.clone(), l, Some(src.clone()), SrcVel::Const([0.0; 3]), 0, None, out);
            out.push(s);
            return true;
        }
        Target::Entity { id, locs, exact } => (*id, locs, *exact),
    };
    let Some((pos, yaw, w, h)) = body(host, id) else {
        r.wait = r.wait.saturating_sub(1);
        return r.wait == 0;
    };
    let posed = lock(&POSES).as_ref().is_some_and(|p| p.contains_key(&id));
    if !posed && r.pose_wait > 0 && crate::render::known(id) {
        r.pose_wait -= 1;
        return false;
    }
    let all = locators(lock(&POSES).as_ref().and_then(|p| p.get(&id)), yaw, w, h);
    let keys: Vec<String> = all.keys().cloned().collect();
    let names = locs.iter()
        .map(|l| match l.strip_prefix('*') {
            // LocatorResolvers.containing, then isLocatorVisible (a scaled-away locator has no area).
            Some(sub) => keys.iter().filter(|k| k.to_lowercase().contains(sub) && det(&all[*k].m).abs() > 1e-6).cloned().collect(),
            None if exact => keys.iter().filter(|k| *k == l).cloned().collect(),
            None => matching(&keys, l),
        })
        .find(|m: &Vec<String>| !m.is_empty())
        .unwrap_or_default();
    let src = source(id);
    lock(&src.st).hidden = crate::render::source_hidden(host, id);
    let root = all["root"];
    // SpawnSnowstormEntityParticleHandler: the target's first matching locator, followed, else its position
    let aim = r.aim.as_ref().and_then(|(t, tl)| {
        let (tpos, tyaw, tw, th) = body(host, *t)?;
        let tall = locators(lock(&POSES).as_ref().and_then(|p| p.get(t)), tyaw, tw, th);
        let tkeys: Vec<String> = tall.keys().cloned().collect();
        let Some(n) = tl.iter().find_map(|l| matching(&tkeys, l).into_iter().next()) else { return Some(link(Frame { o: tpos, m: I3 })) };
        let l = link(Frame { o: add(tpos, tall[&n].o), m: tall[&n].m });
        lock(&FOLLOW).push((Arc::downgrade(&l), *t, n));
        Some(l)
    });
    for n in names {
        // SpawnSnowstormEntityParticleHandler: the locator's place, the root's turn and, for an entity-scaled
        // effect, the locator's scale; attached to the live locator
        let f = all[&n];
        let attached = link(Frame { o: add(pos, f.o), m: f.m });
        lock(&FOLLOW).push((Arc::downgrade(&attached), id, n));
        let s = if fx.entity_scale { lens(&f.m) } else { [1.0; 3] };
        let space = link(Frame { o: add(pos, f.o), m: mm(&diag(s), &rotation(&root.m)) });
        let mut st = Storm::new(host, fx.clone(), space, attached, Some(src.clone()), SrcVel::Live, 0, aim.clone(), out);
        st.keep = r.keep.clone();
        out.push(st);
    }
    true
}

/// Each source's state and each followed locator, from the entities as this client has them.
fn refresh(host: &mut dyn ClientHost) {
    let poses = lock(&POSES);
    lock(&SRCS).retain(|w| {
        let Some(s) = w.upgrade() else { return false };
        if s.block {
            let mut st = lock(&s.st);
            st.alive &= st.seen;
            st.seen = false;
            return true;
        }
        let mut st = lock(&s.st);
        let e = host.entity(s.id);
        st.alive = e.is_some();
        st.hidden = st.alive && crate::render::source_hidden(host, s.id);
        if let Some(e) = e {
            st.vel = e.velocity(&*host).unwrap_or([0.0; 3]);
            if let Some(bb) = e.bounding_box(&*host) {
                (st.w, st.h) = (bb[1][0] - bb[0][0], bb[1][1] - bb[0][1]);
            }
        }
        if let Some(p) = poses.as_ref().and_then(|p| p.get(&s.id)) {
            (st.qscale, st.vscale) = (p.qscale, p.vscale);
        }
        true
    });
    lock(&FOLLOW).retain(|(w, id, name)| {
        let Some(l) = w.upgrade() else { return false };
        if let Some((pos, yaw, bw, bh)) = body(host, *id) {
            if let Some(f) = locators(poses.as_ref().and_then(|p| p.get(id)), yaw, bw, bh).get(name) {
                *lock(&l) = Frame { o: add(pos, f.o), m: f.m };
            }
        }
        true
    });
}

/// client_tick_post: starts the requests due, runs every storm one tick (ParticleStorm.tick) and the particle events
/// their particles fired.
pub fn client_tick(host: &mut dyn ClientHost) {
    shiny_tick(host);
    honey::client_tick(host);
    lock(&PENDING).retain_mut(|e| {
        e.2 += 1;
        e.2 < 3
    });
    refresh(host);
    let mut out = vec![];
    let mut reqs = std::mem::take(&mut *lock(&REQS));
    reqs.retain_mut(|r| !start(host, r, &mut out));
    let mut storms = std::mem::take(&mut *lock(&STORMS));
    storms.retain_mut(|s| s.tick(host, &mut out));
    let evs = std::mem::take(&mut *lock(&EVENTS));
    for (e, c) in evs {
        run_events(host, &e, &c, &mut out);
    }
    collision_boxes(host);
    storms.append(&mut out);
    storms.truncate(MAX_STORMS);
    // poses are kept while a request waits on them or a storm follows them
    let mut want: HashSet<u32> = lock(&FOLLOW).iter().map(|f| f.1).collect();
    lock(&REQS).append(&mut reqs);
    want.extend(lock(&REQS).iter().flat_map(|r| match r.target {
        Target::Entity { id, .. } => vec![Some(id), r.aim.as_ref().map(|a| a.0)],
        Target::Pos(_) | Target::Block(..) => vec![],
    }).flatten());
    if let Some(p) = lock(&POSES).as_mut() {
        p.retain(|id, _| want.contains(id));
    }
    *lock(&WANT) = Some(want);
    lock(&STORMS).append(&mut storms);
}
/// The block boxes each colliding live particle's next move may touch, for its provider (BOXES).
fn collision_boxes(host: &mut dyn ClientHost) {
    let moving: Vec<(usize, [f64; 3], [f64; 3], f64)> = lock(&LIVE).iter().enumerate()
        .filter_map(|(i, l)| l.as_ref().and_then(|l| l.last).map(|(p, m, r)| (i, p, m, r))).collect();
    let mut boxes = HashMap::new();
    if !moving.is_empty() {
        if let Some(level) = host.local_player().and_then(|p| p.entity().level(&*host)) {
            for (slot, p, m, r) in moving {
                // the box where the move ends, swept over this move and the next (about as long)
                let at = [p[0] + m[0], p[1] + m[1], p[2] + m[2]];
                let reach = [0, 1, 2].map(|i| r / 2.0 + m[i].abs() * 2.0 + 0.01);
                let aabb = [at[0] - reach[0], at[1] - reach[1], at[2] - reach[2], at[0] + reach[0], at[1] + reach[1], at[2] + reach[2]];
                if let Some(b) = level.collision_boxes(&*host, aabb) {
                    boxes.insert(slot, b);
                }
            }
        }
    }
    *lock(&BOXES) = Some(boxes);
}

/// PokemonClientDelegate's shiny effects, each client tick after render::client_tick:
/// playWildShinySounds (a wild shiny within shinyNoticeParticlesDistance 24: the wild ring once when it comes in
/// range, the wild ambient sparkle every 3.5 s) and spawnShinyParticle (CobblemonClient: any shiny within the 16-block
/// box that the player looks at sparkles every 3.5 s). Silent entities (inside a ball) are skipped.
/// The wild sparkle skips a Pokémon in battle (isBattling, render::battling).
pub fn shiny_tick(host: &mut dyn ClientHost) {
    const COOLDOWN: u32 = 70; // SHINY_PARTICLE_COOLDOWN 3.5 s
    static STATE: Mutex<Option<HashMap<u32, (u32, bool)>>> = Mutex::new(None);
    let Some(me) = host.local_player().and_then(|p| p.entity().position(&*host)) else { return };
    let spectator = host.local_player().and_then(|p| p.is_spectator(&*host)).unwrap_or(false);
    let (shinies, looked_at) = crate::render::shinies();
    let mut state = lock(&STATE);
    let state = state.get_or_insert_with(HashMap::new);
    state.retain(|id, _| shinies.iter().any(|s| s.0 == *id));
    let mut play: Vec<(u32, &str)> = vec![];
    for (id, owned) in shinies {
        let Some(e) = host.entity(id) else { continue };
        let (Some(pos), silent) = (e.position(&*host), e.is_silent(&*host).unwrap_or(false)) else { continue };
        let st = state.entry(id).or_insert((COOLDOWN, false));
        st.0 = st.0.saturating_add(1);
        if silent {
            continue;
        }
        let d = [pos[0] - me[0], pos[1] - me[1], pos[2] - me[2]];
        let near = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() <= 24.0;
        let in_box = d.iter().all(|x| x.abs() <= 8.0);
        if !owned {
            if near {
                if st.0 > COOLDOWN && !crate::render::battling(id) {
                    play.push((id, "cobblemon:shiny_sparkle_ambient_wild"));
                    st.0 = 0;
                }
                if !st.1 && !spectator {
                    play.push((id, "cobblemon:wild_shiny_ring"));
                    st.1 = true;
                }
            } else {
                st.1 = false;
            }
        }
        if in_box && looked_at == Some(id) && !spectator && st.0 > COOLDOWN {
            play.push((id, "cobblemon:ambient_shiny_sparkle"));
            st.0 = 0;
        }
    }
    for (id, effect) in play {
        request(effect, Target::Entity { id, locs: ["shiny_particles", "middle", "root"].map(String::from).to_vec(), exact: true }, 0, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn curves_from_the_effects() {
        let all = effects();
        let at = |id: &str, x: f64, range: f64| curve_value(&all[id].curves[0].kind, x, range);
        // alpha_eyes v.size, linear [1, 0.5] over the lifetime
        assert!(close(at("cobblemon:alpha_eyes", 1.0, 2.0), 0.75) && close(at("cobblemon:alpha_eyes", 5.0, 2.0), 0.5));
        assert!(close(at("cobblemon:shiny_glimmer", 1.0, 2.0), 0.9975));
        assert!(close(at("cobblemon:blastoise6", 0.5, 1.0), 0.0) && close(at("cobblemon:blastoise6", 1.0, 1.0), 0.0));
        assert!(close(at("cobblemon:shiny_ring", 0.5, 1.0), 0.5));
        assert_eq!(all["cobblemon:alpha_eyes"].curves[0].name, "v.size");
    }

    #[test]
    fn storms_read_their_entity() {
        let all = effects();
        // sleep_actor sits half the entity's height up (offset y q.entity_height*0.5)
        let qq = Q(Some(SrcSt { alive: true, hidden: false, color: None, seen: true, h: 2.0, w: 1.0, qscale: 1.0, vscale: 1.0, vel: [0.0; 3] }));
        let (p, c) = shape_pos(&all["cobblemon:sleep_actor"], &qq, &mut Scope::default());
        assert_eq!((p, c), ([0.0, 1.0, 0.0], [0.0, 1.0, 0.0]));
        // fishing_wake: a disc of radius 0.1 lying flat (normal +y), 0.01 up
        for _ in 0..20 {
            let (p, _) = shape_pos(&all["cobblemon:fishing_wake"], &Q(None), &mut Scope::default());
            assert!(close(p[1], 0.01) && p[0].hypot(p[2]) <= 0.1 + 1e-9);
        }
        // timeline keys are inclusive at both ends (EventTriggerTimeline.check)
        let tl = &all["cobblemon:poodle_hair_red"].ev.tl;
        assert_eq!(timeline(tl, 0.05, 0.1).len(), 2);
        assert_eq!(timeline(tl, 0.1, 0.15).len(), 2);
        assert!(timeline(tl, 0.15, 0.25).is_empty());
        assert!(all["cobblemon:evo_particles"].kill.is_some() && !all["cobblemon:fishing_wake"].ev.c.is_empty());
        // runs of particle events: broth bubbles pop on expiry
        assert!(matches!(&all["cobblemon:broth_bubbles"].pev.x[..], [Event::Particle(id, _)] if id == "cobblemon:broth_bubblepop"));
    }

    #[test]
    fn locator_frames() {
        // the default locators of an undrawn entity facing +z (yaw 0), 1 wide and 2 high
        let l = locators(None, 0.0, 1.0, 2.0);
        let o = |n: &str| l[n].o.map(|x| (x * 1e6).round() / 1e6);
        assert_eq!(o("middle"), [0.0, 1.0, 0.0]);
        assert_eq!(o("top"), [0.0, 2.0, 0.0]);
        assert_eq!(o("target"), [0.0, 1.0, 0.6]);
        assert_eq!(matching(&["hand2".into(), "hand1".into(), "handle".into()], "hand"), ["hand1", "hand2"]);
        // rotate_to takes +y onto the normal; a part's frame turns by its rotation
        let r = rotate_to([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]);
        assert!(mv(&r, [0.0, 1.0, 0.0]).iter().zip([1.0, 0.0, 0.0]).all(|(a, b)| close(*a, b)));
        assert!(close(rotation(&diag([2.0, 3.0, 4.0]))[1][1], 1.0) && lens(&diag([2.0, 3.0, 4.0])) == [2.0, 3.0, 4.0]);
    }

    #[test]
    fn particles_tick() {
        let all = effects();
        assert!(all.len() > 300);
        assert_eq!(all["cobblemon:pokeball/casual/sendflash"].kind, "cobblemon:ss_pokeball_casual_sendflash");
        assert_eq!(gradient(&[(0.0, [1.0; 4]), (1.0, [1.0, 1.0, 1.0, 0.0])], 0.5)[3], 0.5);
        // a sparkle: the first tick takes its Init, then drag moves it, the flipbook runs and it expires
        let fx = all["cobblemon:pokeball/casual/ballsparks"].clone();
        let pos = [1.0, 2.0, 3.0];
        let l = link(Frame { o: pos, m: I3 });
        let src = Arc::new(Src { id: 8, st: Mutex::new(SrcSt { alive: true, ..Default::default() }), block: false });
        let init = Init {
            fx: fx.clone(), scope: Scope::default(), local: [0.0; 3], origin: pos, frame: l.clone(), space: l.clone(), attached: l,
            storm: Arc::default(), src: Some(src.clone()), token: Arc::new(()), invisible: false, depth: 0, age: 0, lifetime: 20, vel: [0.5, 0.0, 0.0], last: None, aim: None,
        };
        PENDING.lock().unwrap().push((bits(pos), init, 0));
        let mut p = ModParticle { position: pos, previous: pos, velocity: [0.0; 3], age: 0, lifetime: 100, size: 0.0, rgba: [0.0; 4], frame: 0, removed: false, state: [0.0; 4] };
        let provider = Provider(fx);
        provider.tick(&mut p);
        assert!(p.state[0] > 0.0 && p.lifetime == i32::MAX && p.position[0] > 1.0 && p.position[0] < 1.5 && !p.removed);
        lock(&src.st).hidden = true;
        provider.tick(&mut p);
        assert_eq!(p.rgba, [0.0; 4]);
        lock(&src.st).hidden = false;
        for _ in 0..8 {
            provider.tick(&mut p);
            assert_eq!(p.rgba, [0.0; 4]);
        }
        // drawn after the tenth tick's age++: age 10 at 18 fps is frame 9
        assert_eq!(p.frame, 9);
        for _ in 0..10 {
            provider.tick(&mut p);
        }
        // age 20 = lifetime: the next tick expires it (age >= lifetime)
        assert!(!p.removed);
        provider.tick(&mut p);
        assert!(p.removed);
    }

    #[test]
    fn collides() {
        // falling onto a floor at y = 0: stops on it and slides with friction
        let floor = [[-5.0, -1.0, -5.0, 5.0, 0.0, 5.0]];
        let mut vel = [0.1, -0.5, 0.0];
        let m = collide(&floor, [0.0, 0.1, 0.0], 0.1, vel, &mut vel, 1.0, 0.0, false).unwrap();
        assert!((m[1] + 0.05).abs() < 1e-6, "{m:?}");
        let m = collide(&floor, [0.0, 0.05, 0.0], 0.1, vel, &mut vel, 1.0, 0.0, false).unwrap();
        assert_eq!(vel[1], 0.0);
        assert!((vel[0] - 0.05).abs() < 1e-9 && m == vel, "{vel:?}");
        // a bouncy one flies back up
        let mut vel = [0.0, -0.5, 0.0];
        let m = collide(&floor, [0.0, 0.05, 0.0], 0.1, vel, &mut vel, 0.0, 1.0, false).unwrap();
        assert!(m[1] > 0.0 && vel[1] == 0.5);
        // nothing in the way
        let mut vel = [0.0, -0.01, 0.0];
        assert_eq!(collide(&floor, [0.0, 3.0, 0.0], 0.1, vel, &mut vel, 1.0, 0.0, false), Some([0.0, -0.01, 0.0]));
        assert_eq!(collide(&floor, [0.0, 0.1, 0.0], 0.1, [0.0, -0.5, 0.0], &mut [0.0; 3], 1.0, 0.0, true), None);
    }

    #[test]
    fn inverts_frames() {
        let m = [[0.0, -2.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 4.0]];
        let v = mv(&inv(&m), mv(&m, [1.0, 2.0, 3.0]));
        assert!(v.iter().zip([1.0, 2.0, 3.0]).all(|(a, b)| (a - b).abs() < 1e-9));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("particles::SRCS", SRCS.lock().map_or(0, |g| g.len())));
    out.push(("particles::POSES", POSES.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("particles::WANT", WANT.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("particles::FOLLOW", FOLLOW.lock().map_or(0, |g| g.len())));
    out.push(("particles::STORMS", STORMS.lock().map_or(0, |g| g.len())));
    out.push(("particles::EVENTS", EVENTS.lock().map_or(0, |g| g.len())));
    out.push(("particles::PENDING", PENDING.lock().map_or(0, |g| g.len())));
    out.push(("particles::LIVE", LIVE.lock().map_or(0, |g| g.len())));
    out.push(("particles::BOXES", BOXES.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("particles::REQS", REQS.lock().map_or(0, |g| g.len())));
    out.push(("particles::POTS", POTS.lock().map_or(0, |g| g.len())));
}
