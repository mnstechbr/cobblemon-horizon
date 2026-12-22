//! The driver's side of a ride: input sent up each tick (LocalPlayerMixin's driver input, double jump and the mouse
//! turns MouseHandlerMixin gives the ride), the view the ride sets, the stamina bar (getJumpRidingScale's setRideBar,
//! drawn as vanilla's jump bar), the send key's dismount (PartySendBinding), the wheel's ride button, ride pose
//! types and the riding MoLang queries for the renderer, RidingFreelookBinding and RideControlsOverlay.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{
    ClientHost, DrawContext, IPayloadContext, IPayloadHandler, InputKeyEvent, KeyAction, MovementInputEvent, PayloadBytes,
    PayloadHandleError, PayloadId, Text,
};
use serde_json::Value;

use super::controller::Input;
use super::math::{self, Q};
use crate::battle::ui::{argb, blit, hovered};
use crate::molang::Val;

/// RidingFreelookBinding (key.cobblemon.ridingfreelook, left alt), registered in lib.rs.
pub const FREELOOK: &str = "ridingfreelook";

#[derive(Default)]
struct Client {
    /// The ridden entity, its party slot and stamina, from the server.
    vehicle: Option<u32>,
    /// Riding in another seat than the driver's.
    passenger: bool,
    /// The driver's current behaviour (`horse`, `bird`...), for the controls overlay.
    key: Option<String>,
    slot: usize,
    stamina: f32,
    look: Option<[f32; 2]>,
    /// This frame's movement input as vanilla read it.
    forward: f32,
    strafe: f32,
    jump: bool,
    sneak: bool,
    forward_key: bool,
    sprint: bool,
    /// LocalPlayerMixin's double jump: a second jump press within 12 ticks.
    was_jumping: bool,
    jump_timer: u32,
    /// The view after the last tick, to read this tick's mouse turn from.
    prev_look: Option<[f32; 2]>,
    poses: HashMap<u32, String>,
    /// The seat index, the ride's look offset (OrientationController's rideYRot / rideXRot as the server keeps
    /// them), its field of view multiplier (0: none) and its yaw at the last two ticks, from the server.
    seat: usize,
    off: [f32; 2],
    fov: f32,
    yaw: Option<[f32; 2]>,
    /// Per ridden entity: half its height and its orientations.
    views: HashMap<u32, View>,
    /// The ridden Pokémon's poser camera offsets (firstPersonCameraOffset, thirdPersonCameraOffset), from its renderer.
    offsets: Option<(u32, Offsets)>,
    /// The driven Pokémon's seat locators as last drawn (posed), in [super::props::Props::locs]' frame.
    seats: Vec<Option<[f64; 3]>>,
    /// This frame's camera entity position (camera_distance), its distance and roll.
    feet: Option<[f64; 3]>,
    dist: f32,
    roll: f32,
    smooth_rotation: Option<(Q, Instant)>,
    /// MountedCameraRenderer's transition back from a rolled camera: returnTimer, rollAngleStart, and whether the
    /// orientation is still set.
    ret: f32,
    roll_start: f32,
    rolled: bool,
    /// Per ridden entity: its riding style and the MoLang riding state (RidingBehaviour.asMoLangValue).
    states: HashMap<u32, (String, HashMap<String, f64>)>,
    overlay: Overlay,
    cameras: Perspectives,
}

pub type Offsets = (Vec<(String, [f64; 3])>, Vec<(String, [f64; 3])>);

/// What a ridden Pokémon's pose payload carries for its drawing and its riders' cameras: half its height and, while
/// its orientation is active, the orientation (`o`) and the render orientation springing toward it (`r`,
/// OrientationController.getRenderOrientation), each at the last two ticks.
#[derive(Default)]
struct View {
    h: f64,
    key: Option<String>,
    o: Option<[Q; 2]>,
    r: Option<[Q; 2]>,
    fresh: bool,
}

static C: Mutex<Option<Client>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Client) -> R) -> R {
    f(C.lock().unwrap().get_or_insert_default())
}

pub struct StateHandler;

impl IPayloadHandler for StateHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        with(|c| match v["vehicle"].as_u64() {
            Some(id) => {
                if c.vehicle != Some(id as u32) {
                    c.smooth_rotation = None;
                    c.offsets = None;
                    c.seats.clear();
                    c.yaw = None;
                    c.prev_look = None;
                    c.was_jumping = false;
                    c.jump_timer = 0;
                    c.rolled = false;
                }
                c.vehicle = Some(id as u32);
                c.passenger = v["passenger"].as_bool().unwrap_or(false);
                c.key = v["key"].as_str().map(String::from);
                c.slot = v["slot"].as_u64().unwrap_or(0) as usize;
                c.stamina = v["stamina"].as_f64().unwrap_or(0.0) as f32;
                c.look = v["look"].as_array().map(|a| [0, 1].map(|i| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32));
                c.seat = v["seat"].as_u64().unwrap_or(0) as usize;
                c.off = [0, 1].map(|i| v["off"][i].as_f64().unwrap_or(0.0) as f32);
                c.fov = v["fov"].as_f64().unwrap_or(0.0) as f32;
                c.yaw = v["yaw"].as_f64().map(|y| [c.yaw.map_or(y as f32, |p| p[1]), y as f32]);
            }
            None => {
                c.vehicle = None;
                c.seats.clear();
                c.passenger = false;
                c.key = None;
                c.look = None;
                c.prev_look = None;
                c.yaw = None;
                c.fov = 0.0;
            }
        });
        Ok(())
    }
}

pub struct PoseHandler;

impl IPayloadHandler for PoseHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let Some(id) = v["entity"].as_u64() else { return Ok(()) };
        let id = id as u32;
        with(|c| match v["pose"].as_str() {
            Some(p) => {
                c.poses.insert(id, p.to_string());
                let q = v["q"].as_object().map(|m| m.iter().filter_map(|(k, x)| Some((k.clone(), x.as_f64()?))).collect());
                c.states.insert(id, (v["style"].as_str().unwrap_or_default().to_string(), q.unwrap_or_default()));
                let quat = |k: &str| v[k].as_array().filter(|a| a.len() == 4).map(|a| [0, 1, 2, 3].map(|i| a[i].as_f64().unwrap_or(0.0) as f32));
                let w = c.views.entry(id).or_default();
                w.key = v["key"].as_str().map(String::from);
                w.h = v["h"].as_f64().unwrap_or(0.0);
                w.o = quat("o").map(|q| [w.o.map_or(q, |o| o[1]), q]);
                w.r = quat("r").map(|q| [w.r.map_or(q, |o| o[1]), q]);
                w.fresh = true;
            }
            None => {
                c.poses.remove(&id);
                c.states.remove(&id);
                c.views.remove(&id);
            }
        });
        Ok(())
    }
}

/// The pose types to try, best first, for a ridden Pokémon (PokemonEntity's POSE_TYPE from the behaviour's pose(),
/// falling back as the poser does when the model lacks that pose).
pub fn pose_types(entity: u32) -> Option<&'static [&'static str]> {
    let pose = with(|c| c.poses.get(&entity).cloned())?;
    Some(match pose.as_str() {
        "FLY" => &["FLY", "HOVER", "WALK", "STAND"],
        "HOVER" => &["HOVER", "STAND"],
        "SWIM" => &["SWIM", "FLOAT", "WALK", "STAND"],
        "FLOAT" => &["FLOAT", "STAND"],
        "WALK" => &["WALK", "STAND"],
        _ => &["STAND"],
    })
}

/// The ridden entity's riding style (PoseAdapter's isRideStyle reads context.style), None when it isn't ridden.
pub fn ride_style(entity: u32) -> Option<String> {
    with(|c| c.states.get(&entity).map(|s| s.0.clone()))
}

/// PokemonRenderer.renderRiding: the ridden Pokémon's render orientation `partial` ticks on and half its height (the
/// point it turns about); None while its orientation isn't active.
pub fn render_rotation(entity: u32, partial: f32) -> Option<(Q, f64)> {
    with(|c| c.views.get(&entity).and_then(|w| Some((math::slerp(w.r?[0], w.r?[1], partial), w.h))))
}

/// The local rider's Pokémon's poser camera offsets, taken once from its renderer.
pub fn camera_offsets(entity: u32, f: impl FnOnce() -> Offsets) {
    with(|c| {
        if c.vehicle == Some(entity) && c.offsets.as_ref().is_none_or(|o| o.0 != entity) {
            c.offsets = Some((entity, f()));
        }
    });
}

/// render.rs, as it draws the posed model of `entity`: the driver keeps every seat locator where it was drawn
/// (PokemonClientDelegate.positionRider reads the posed locators), for the server to put the seats there.
pub fn seat_locators(entity: u32, f: impl FnOnce() -> Vec<Option<[f64; 3]>>) {
    with(|c| {
        if c.vehicle == Some(entity) && !c.passenger {
            c.seats = f();
        }
    });
}

/// Hooks::camera_distance: where the camera entity is this frame, and vanilla's third person distance.
pub fn camera_distance(ev: &mod_api::CameraDistanceEvent<'_>) {
    let (e, t) = (ev.entity, ev.partial as f64);
    with(|c| {
        c.feet = Some([0, 1, 2].map(|i| math::lerp(e.previous[i], e.position[i], t)));
        c.dist = ev.distance;
    });
}

/// Camera.getMaxZoom as MountedCameraRenderer does it: how far along `dir` from `pos`, up to `max`, the camera
/// fits, ray casting from the 8 corners of a 0.2 box.
fn max_zoom(host: &dyn ClientHost, level: Option<mod_api::LevelRef>, pos: math::V3, dir: math::V3, mut max: f64) -> f64 {
    let Some(level) = level else { return max };
    for i in 0..8 {
        let s = |b: u32| (((i >> b) & 1) * 2 - 1) as f64 * 0.1;
        let a = [pos[0] + s(0), pos[1] + s(1), pos[2] + s(2)];
        let hit = level.clip(host, a, math::add(a, math::scale(dir, max)), mod_api::ClipBlock::Visual, mod_api::ClipFluid::None);
        if let Some(h) = hit.filter(|h| !h.miss) {
            let k = math::sub(h.location, pos);
            max = max.min(math::dot(k, k).sqrt());
        }
    }
    max
}

/// `pos` moved by `off`, as far as the blocks let it.
fn along(host: &dyn ClientHost, level: Option<mod_api::LevelRef>, pos: math::V3, off: math::V3) -> math::V3 {
    let d = math::len(off);
    if d < 1e-9 {
        return pos;
    }
    let dir = math::scale(off, 1.0 / d);
    math::add(pos, math::scale(dir, max_zoom(host, level, pos, dir, d)))
}

/// MountedCameraRenderer.setRotation with disableRoll. Stop chasing yaw near vertical
/// flight, where the Euler yaw jumps by half a turn. Cap the step after a frame stall.
fn level_camera(previous: Q, target: Q, seconds: f32) -> Q {
    let [pitch, yaw, roll] = math::euler_yxz(previous);
    let [x, y, _] = math::euler_yxz(target);
    let step = (seconds * 10.0).clamp(0.0, 1.0);
    let cutoff = (x.to_degrees().abs() / 75.0).min(1.0) * std::f32::consts::FRAC_PI_2;
    let turn = math::wrap((y - yaw).to_degrees()).to_radians();
    math::qyxz(yaw + turn * step * cutoff.cos().max(0.0), pitch + (x - pitch) * step, roll * (1.0 - step * 0.5))
}

/// MountedCameraRenderer for the local rider (CameraMixin.positionCamera, setRotation): the camera sits at the seat's
/// locator plus the eye and the poser's camera offset, turned with the ride and clipped against blocks; vanilla's
/// third person distance is then taken back from there. With an active orientation the camera turns and rolls with
/// the ride plus the rider's look offset; once it ends the roll eases back to level (applyTransitionRotation).
pub fn camera_pose(host: &dyn ClientHost, ev: &mut mod_api::CameraPoseEvent<'_>) {
    let Some(me) = host.local_player().map(|p| p.entity()) else { return };
    let ct = host.camera_type();
    let (first, mirrored) = (ct.is_first_person(), ct.is_mirrored());
    let [pyaw, ppitch] = me.rotation(host).unwrap_or([ev.yaw, ev.pitch]);
    let eye = me.eye_height(host).unwrap_or(1.62);
    let bb = me.dimensions(host).map_or(1.8, |d| d[1]);
    let level = me.level(host);
    let freelook = host.is_down("cobblemon", FREELOOK);
    let mut g = C.lock().unwrap();
    let c = g.get_or_insert_default();
    c.roll = 0.0;
    let Some(v) = c.vehicle else {
        c.rolled = false;
        return;
    };
    let t = ev.partial;
    let w = c.views.get(&v);
    let ride_r = w.and_then(|w| Some(math::slerp(w.r?[0], w.r?[1], t)));
    // the rider's feet are 0.35 under the seat's locator (seat_pos)
    let feet = if first { [ev.position[0], ev.position[1] - eye, ev.position[2]] } else { match c.feet { Some(f) => f, None => return } };
    let locator = [feet[0], feet[1] + 0.35, feet[2]];
    let rot = ride_r.unwrap_or_else(|| {
        let y = c.yaw.map_or(pyaw, |y| y[0] + math::wrap(y[1] - y[0]) * t);
        math::qyxz((180.0 - y).to_radians(), 0.0, 0.0)
    });
    // getFirstPersonOffset / getThirdPersonOffset, by the seat's locator name
    let name = format!("seat_{}", c.seat + 1);
    let find = |m: &[(String, [f64; 3])], k: &str| m.iter().find(|e| e.0 == k).map(|e| e.1);
    let off = c.offsets.as_ref().filter(|o| o.0 == v).map_or([0.0; 3], |(_, (fp, tp))| {
        if first {
            return find(fp, &name).or_else(|| find(fp, "seat_default")).unwrap_or([0.0; 3]);
        }
        let reverse = if mirrored { find(tp, &format!("{name}_reverse")).or_else(|| find(tp, "seat_default_reverse")) } else { None };
        let o = reverse.or_else(|| find(tp, &name)).or_else(|| find(tp, "seat_default")).unwrap_or([0.0; 3]);
        if mirrored { [o[0], o[1], -o[2]] } else { o }
    });
    let mut pos = along(host, level, locator, math::qrot(rot, [off[0], eye - bb / 2.0 + off[1], off[2]]));
    let (mut yaw, mut pitch) = (ev.yaw, ev.pitch);
    if let (Some(w), Some(r)) = (w.filter(|w| w.o.is_some()), ride_r) {
        // applyCameraRotation: the driver turns with the orientation itself, a passenger with the smoothed one
        let mut q = match (c.passenger, w.o) {
            (false, Some(o)) => math::slerp(o[0], o[1], t),
            _ => r,
        };
        if crate::config::get().disableRoll {
            let now = Instant::now();
            let (prev, elapsed) = c.smooth_rotation.map_or_else(
                || (math::qyxz((180.0 - pyaw).to_radians(), -ppitch.to_radians(), 0.0), 0.0),
                |(p, last)| (p, now.duration_since(last).as_secs_f32()),
            );
            q = level_camera(prev, q, if host.is_paused() { 0.0 } else { elapsed });
            c.smooth_rotation = Some((q, now));
        } else {
            c.smooth_rotation = None;
        }
        let [rx, ry, _] = math::euler_yxz(q);
        let look = if !c.passenger && !freelook { c.off } else { [math::wrap(pyaw - (180.0 - ry.to_degrees())), ppitch + rx.to_degrees()] };
        if mirrored {
            q = math::qmul(q, math::qyxz(std::f32::consts::PI, 0.0, 0.0));
        }
        q = math::qmul(q, math::qyxz(-look[0].to_radians(), -look[1].to_radians(), 0.0));
        let [x, y, z] = math::euler_yxz(q);
        (yaw, pitch, c.roll) = (180.0 - y.to_degrees(), -x.to_degrees(), -z.to_degrees());
        (c.ret, c.roll_start, c.rolled) = (0.0, z, true);
    } else if c.rolled {
        c.smooth_rotation = None;
        if c.ret < 1.0 && c.roll_start != 0.0 {
            c.roll = -math::lerp(c.roll_start as f64, 0.0, c.ret as f64).to_degrees() as f32;
            c.ret += t / 20.0;
        } else {
            c.rolled = false;
        }
    }
    if !first {
        // Camera.setup's move(-getMaxZoom(distance)) along the camera's forwards
        let fwd = math::qrot(math::qyxz((180.0 - yaw).to_radians(), -pitch.to_radians(), 0.0), [0.0, 0.0, -1.0]);
        pos = along(host, level, pos, math::scale(fwd, -(c.dist as f64)));
    }
    *ev.position = pos;
    (ev.yaw, ev.pitch) = (yaw, pitch);
}

/// Hooks::camera_roll: the roll camera_pose worked out this frame.
pub fn camera_roll(ev: &mut mod_api::CameraRollEvent) {
    let r = with(|c| c.roll);
    if r != 0.0 {
        ev.roll = r;
    }
}

/// AbstractClientPlayerMixin.getFieldOfViewModifier: the driver's is the ride's (rideFovMult), 1 when it has none.
/// shortcut: engine-blocked: options.fovEffectScale can't be read, so it's taken as 1 (the default); scale by it when the SDK has it.
pub fn fov(ev: &mut mod_api::ComputeFovModifierEvent<'_>) {
    if let Some(f) = with(|c| c.vehicle.filter(|_| !c.passenger).map(|_| c.fov)) {
        ev.modifier = if f > 0.0 { f } else { 1.0 };
    }
}

/// PokemonEntityMoLangFunctions' riding queries for a Pokémon: riding_style, in_air, is_sprinting, is_gliding,
/// is_drifting, is_powered_drifting and get_riding_state('<name>'), from the server's riding state. 0 / "" when it
/// isn't ridden (ifRidingAvailableSupply's fallbacks); None for any other name.
pub fn query(entity: u32, name: &str, args: &[Val]) -> Option<Val> {
    let state = |k: &str| with(|c| c.states.get(&entity).and_then(|s| s.1.get(k).copied())).unwrap_or(0.0);
    Some(match name {
        "q.riding_style" => Val::S(with(|c| c.states.get(&entity).map(|s| s.0.clone())).unwrap_or_default()),
        "q.in_air" => Val::N(state("in_air")),
        "q.is_sprinting" => Val::N(state("sprinting")),
        "q.is_gliding" => Val::N(state("gliding")),
        "q.is_drifting" => Val::N(state("drifting")),
        "q.is_powered_drifting" => Val::N(state("powered_drifting")),
        // a missing name returns the state object itself, which reads as 0 in a number context
        "q.get_riding_state" => Val::N(args.first().and_then(Val::str).map_or(0.0, state)),
        _ => return None,
    })
}

/// Hooks::movement_input: keep the keys for the ride; shift never dismounts a Pokémon (dismountOnShift is false), so
/// vanilla doesn't see it while riding.
pub fn movement_input(ev: &mut MovementInputEvent) {
    with(|c| {
        c.forward = ev.forward;
        c.strafe = ev.strafe;
        c.jump = ev.jump;
        c.sneak = ev.sneak;
        c.forward_key = ev.forward_key;
        c.sprint = ev.sprint;
        if c.vehicle.is_some() {
            ev.sneak = false;
        }
    });
}

fn b(x: bool) -> u8 {
    x as u8
}

/// The `input` payload: zza xxa jump shift forward_key sprint_key yaw pitch mouse_x mouse_y double_jump eye_in_water
/// freelook.
pub fn parse_input(s: &str) -> Option<Input> {
    let f: Vec<&str> = s.split_whitespace().collect();
    if f.len() != 14 {
        return None;
    }
    let n = |i: usize| f[i].parse::<f64>().ok().filter(|x| x.is_finite());
    let t = |i: usize| f[i] == "1";
    Some(Input {
        zza: (n(0)? as f32).max(-1.0).min(1.0),
        xxa: (n(1)? as f32).max(-1.0).min(1.0),
        jumping: t(2),
        shift: t(3),
        forward_key: t(4),
        sprint_key: t(5),
        yaw: n(6)? as f32,
        pitch: n(7)? as f32,
        mouse_x: n(8)?.max(-1e4).min(1e4),
        mouse_y: n(9)?.max(-1e4).min(1e4),
        double_jump: t(10),
        eye_in_water: t(11),
        freelook: t(12),
        // posed seat locators `x,y,z;-;...`; one that doesn't parse stays at rest
        seats: f[13].split(';').map(|l| {
            let v: Vec<f64> = l.split(',').filter_map(|x| x.parse().ok()).filter(|x: &f64| x.is_finite()).collect();
            <[f64; 3]>::try_from(v).ok()
        }).collect(),
    })
}

fn pending_look(queued: &mut Option<[f32; 2]>, freelook: bool) -> Option<[f32; 2]> {
    queued.take().filter(|_| !freelook)
}

/// MountedCameraTypeHandler: keep the pre-mount camera and the last F5 choice per behaviour.
#[derive(Default)]
struct Perspectives {
    active: Option<String>,
    before: mod_api::CameraType,
    saved: HashMap<String, u8>,
    loaded: bool,
    writable: bool,
}

impl Perspectives {
    fn transition(&mut self, next: Option<&str>, current: mod_api::CameraType, remember: bool) -> Option<mod_api::CameraType> {
        use mod_api::CameraType::*;
        if self.active.as_deref() == next {
            return None;
        }
        if let Some(key) = self.active.take() {
            self.saved.insert(key, match current { FirstPerson => 0, ThirdPersonBack => 1, ThirdPersonFront => 2 });
        } else {
            self.before = current;
        }
        self.active = next.map(String::from);
        if !remember {
            return None;
        }
        let target = match next {
            None => self.before,
            Some(key) => match self.saved.get(key)? {
                0 => FirstPerson,
                1 => ThirdPersonBack,
                2 => ThirdPersonFront,
                _ => return None,
            },
        };
        (target != current).then_some(target)
    }

    fn update(&mut self, host: &dyn ClientHost, key: Option<&str>) {
        let next = key.and_then(super::props::Key::parse).map(|k| k.name());
        if self.active.as_deref() == next {
            return;
        }
        let Ok(path) = mod_api::ConfigPath::new("cobblemon/riding_perspectives.json") else { return };
        let files = host.config_files();
        if !self.loaded {
            self.loaded = true;
            match files.read(&path) {
                Ok(bytes) => if let Ok(saved) = serde_json::from_slice(&bytes) {
                    self.saved = saved;
                    self.writable = true;
                },
                Err(mod_api::ConfigFileError::NotFound) => self.writable = true,
                Err(_) => {}
            }
        }
        let changed = self.active.is_some();
        if let Some(camera) = self.transition(next, host.camera_type(), crate::config::get().rememberRidingCamera) {
            host.set_camera_type(camera);
        }
        if changed && self.writable {
            if let Ok(bytes) = serde_json::to_vec(&self.saved) {
                if let Err(e) = files.write(&path, &bytes) {
                    eprintln!("[cobblemon] Failed to save riding perspectives: {e}");
                    self.writable = false;
                }
            }
        }
    }
}

/// Every client tick while riding: the input goes up, then the view the ride last asked for is applied.
pub fn client_tick(host: &mut dyn ClientHost) {
    let Some(player) = host.local_player() else { return };
    let me = player.entity();
    let mut g = C.lock().unwrap();
    let c = g.get_or_insert_default();
    // a pose payload sent only on change: an orientation that didn't come this tick stays put
    for w in c.views.values_mut() {
        if !std::mem::take(&mut w.fresh) {
            w.o = w.o.map(|o| [o[1]; 2]);
            w.r = w.r.map(|o| [o[1]; 2]);
        }
    }
    let key = if c.passenger {
        c.vehicle.and_then(|id| c.views.get(&id)).and_then(|view| view.key.as_deref())
    } else {
        c.key.as_deref()
    };
    c.cameras.update(host, key);
    if c.vehicle.is_none() || c.passenger || !host.playing() {
        c.prev_look = None;
        return;
    }
    // LocalPlayerMixin.updateDoubleJumping
    let mut double_jump = false;
    if !c.was_jumping && c.jump {
        if c.jump_timer != 0 {
            double_jump = true;
            c.jump_timer = 0;
        } else {
            c.jump_timer = 12;
        }
    } else if c.jump_timer > 0 {
        c.jump_timer -= 1;
    }
    c.was_jumping = c.jump;
    let [yaw, pitch] = me.rotation(&*host).unwrap_or([0.0, 0.0]);
    // turnPlayer's cursor deltas: vanilla turns the view by 0.15 degrees per unit
    let [py, pp] = c.prev_look.unwrap_or([yaw, pitch]);
    let (mx, my) = (super::math::wrap(yaw - py) as f64 / 0.15, (pitch - pp) as f64 / 0.15);
    let eye_water = me.eye_fluid(&*host).flatten().as_deref() == Some("minecraft:water");
    let freelook = host.is_down("cobblemon", FREELOOK);
    // LivingEntity.aiStep scales the move input by 0.98 into xxa/zza
    let msg = format!(
        "input {} {} {} {} {} {} {yaw} {pitch} {mx} {my} {} {} {} {}",
        c.forward * 0.98,
        c.strafe * 0.98,
        b(c.jump),
        b(c.sneak),
        b(c.forward_key),
        b(c.sprint),
        b(double_jump),
        b(eye_water),
        b(freelook),
        if c.seats.is_empty() { "-".into() } else { c.seats.iter().map(|l| l.map_or("-".into(), |[x, y, z]| format!("{x},{y},{z}"))).collect::<Vec<_>>().join(";") }
    );
    // The previous server state may still carry a forced look when the
    // driver starts freelooking. Consume it without recentering their view.
    let look = pending_look(&mut c.look, freelook);
    c.prev_look = Some([yaw, pitch]);
    drop(g);
    let _ = host.send_payload_to_server(&PayloadId(super::INPUT.into()), PayloadBytes(msg.into_bytes()));
    // shortcut: engine-blocked: the view the ride sets arrives a round trip late, so orientation rides' camera trails the mouse by
    // that much; Cobblemon turns it on the client the same frame.
    if let Some([y, p]) = look {
        match host.set_local_rotation(y, p) {
            Ok(()) => with(|c| {
                // Match native_client_session::set_local_rotation. Do not feed
                // the server's correction back as a mouse turn or HUD arrow.
                let applied = [y, (p % 360.0).clamp(-90.0, 90.0)];
                c.prev_look = Some(applied);
                c.overlay.rebase([yaw, pitch], applied);
            }),
            Err(e) => eprintln!("[cobblemon] riding: view not set: {e:?}"),
        }
    }
}

/// PartySendBinding.onRelease while riding: the send key with the ridden Pokémon selected dismounts (the server
/// refuses mid-flight on a ride that can land). True when the key was used.
pub fn input_key(host: &mut dyn ClientHost, ev: &mut InputKeyEvent<'_>) -> bool {
    if !matches!(ev.action, KeyAction::Press) || !host.playing() || host.mod_key("cobblemon", crate::battle::ui::KEY).is_none_or(|(k, _)| k != ev.key) {
        return false;
    }
    let Some((slot, passenger)) = with(|c| c.vehicle.map(|_| (c.slot, c.passenger))) else { return false };
    // canAttemptDismount: true for a passenger; the driver needs the ridden Pokémon selected
    let slot = if passenger { crate::party::client::selected() } else { slot };
    if !passenger && crate::party::client::selected() != slot {
        return false;
    }
    let _ = host.send_payload_to_server(&PayloadId(super::INPUT.into()), PayloadBytes(format!("dismount {slot}").into_bytes()));
    true
}

fn driver_stamina(c: &Client) -> Option<f32> {
    c.vehicle.filter(|_| !c.passenger).map(|_| c.stamina)
}

// The contextual bar and its numeric level are independent in Horizon.
// Suppress only the bar, and only when this client draws the ride meter.
fn reserve_meter(c: &Client, layout: &mut mod_api::HudStatusLayout) {
    if driver_stamina(c).is_some() {
        layout.contextual_bar = mod_api::ContextualBar::Empty;
    }
}

pub fn hud_layout(host: &dyn ClientHost, layout: &mut mod_api::HudStatusLayout) {
    if host.playing() {
        with(|c| reserve_meter(c, layout));
    }
}

#[test]
fn only_the_driver_replaces_the_contextual_bar_and_keeps_the_level() {
    use mod_api::ContextualBar;
    let mut layout = mod_api::HudStatusLayout {
        vehicle_health_offset: -5,
        show_food_while_riding: true,
        air_vehicle_health_hearts: 4,
        contextual_bar: ContextualBar::Experience,
        show_experience_level: true,
    };
    let mut c = Client::default();
    reserve_meter(&c, &mut layout);
    assert_eq!(layout.contextual_bar, ContextualBar::Experience);
    c.vehicle = Some(123);
    c.passenger = true;
    layout.contextual_bar = ContextualBar::Locator;
    reserve_meter(&c, &mut layout);
    assert_eq!(layout.contextual_bar, ContextualBar::Locator);
    c.passenger = false;
    reserve_meter(&c, &mut layout);
    assert_eq!(layout.contextual_bar, ContextualBar::Empty);
    assert!(layout.show_experience_level && layout.show_food_while_riding);
    assert_eq!(layout.vehicle_health_offset, -5);
    assert_eq!(layout.air_vehicle_health_hearts, 4);
}

/// Gui.renderJumpMeter with the ride's stamina as the scale.
pub fn draw_overlay(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    draw_controls(host, d);
    let Some(stamina) = with(|c| driver_stamina(c)) else { return };
    if !host.playing() {
        return;
    }
    let [w, h] = d.size();
    let (x, y) = ((w / 2.0).floor() - 91.0, h - 32.0 + 3.0);
    d.sprite("gui/sprites/hud/jump_bar_background", [0.0, 0.0, 182.0, 5.0], [x, y, 182.0, 5.0], None);
    let fill = (stamina.max(0.0).min(1.0) * 183.0).floor().min(182.0);
    if fill > 0.0 {
        d.sprite("gui/sprites/hud/jump_bar_progress", [0.0, 0.0, fill, 5.0], [x, y, fill, 5.0], None);
    }
}

/// The interaction wheel's WEST button (InteractWheelGuiFactory's ride option), from the wheel's corner.
pub fn wheel_rect(x: f32, y: f32) -> [f32; 4] {
    [x, y + 55.0, 27.0, 60.0]
}

/// The ride option's icon and tooltip; the button itself is drawn with the wheel's others.
pub fn wheel_draw(d: &mut dyn DrawContext, x: f32, y: f32, ride: bool, mouse: [f32; 2]) {
    let r = wheel_rect(x, y);
    let tint = if ride { 0xFFFFFFFF } else { argb(0xFFFFFF, 0.2) };
    blit(d, "interact/interact_wheel_icon_ride", [0.0, 0.0, 32.0, 32.0], [r[0] + 5.5, r[1] + 22.0, 16.0, 16.0], tint);
    if ride && hovered(mouse, r) {
        let _ = d.gui_tooltip(&[Text::translate("cobblemon.ui.interact.ride", vec![])], mouse);
    }
}

// ---- RideControlsOverlay --------------------------------------------------------------------------------------------

const CONTROLS_FADE_FRAMES: f32 = 20.0;
const BASELINE_FPS: f32 = 60.0;
const HALF_SCALE: f32 = 0.5;

/// RideControlsOverlay's state.
struct Overlay {
    max_frames: f32,
    duration_frames: f32,
    fade_frames: f32,
    mouse_offset: [f32; 2],
    moved_up: Option<bool>,
    moved_right: Option<bool>,
    /// lastMouseX / lastMouseY, as the view (yaw, pitch) last frame.
    last_look: Option<[f32; 2]>,
    key: Option<String>,
    last_frame: Option<Instant>,
}

impl Default for Overlay {
    fn default() -> Self {
        Overlay {
            max_frames: 0.0, duration_frames: 0.0, fade_frames: CONTROLS_FADE_FRAMES, mouse_offset: [0.0; 2], moved_up: None,
            moved_right: None, last_look: None, key: None, last_frame: None,
        }
    }
}

impl Overlay {
    /// resetControlsOverlayState.
    fn reset(&mut self) {
        self.duration_frames = self.max_frames;
        self.fade_frames = CONTROLS_FADE_FRAMES;
        self.moved_up = None;
        self.moved_right = None;
        self.mouse_offset = [0.0; 2];
        self.last_look = None;
    }

    // Leave motion since the last frame intact across a server camera correction.
    fn rebase(&mut self, before: [f32; 2], after: [f32; 2]) {
        if let Some(last) = self.last_look.as_mut() {
            *last = [after[0] - math::wrap(before[0] - last[0]), after[1] - (before[1] - last[1])];
        }
    }

    /// calculateMousePosition: this frame's mouse movement against the last frame's.
    /// shortcut: engine-blocked: ClientHost::cursor stays put while the mouse is grabbed (no raw MouseHandler
    /// xpos/ypos read), so the view's turn this frame, at turnPlayer's 0.15 degrees per unit, stands in for it.
    fn mouse(&mut self, look: [f32; 2]) {
        let last = self.last_look.replace(look).unwrap_or(look);
        let (mx, my) = (super::math::wrap(look[0] - last[0]) / 0.15, (look[1] - last[1]) / 0.15);
        self.moved_right = if mx > 0.0 { Some(true) } else if mx < 0.0 { Some(false) } else { None };
        self.moved_up = if my < 0.0 { Some(true) } else if my > 0.0 { Some(false) } else { None };
        match self.moved_right {
            Some(true) if self.mouse_offset[0] < 3.0 => self.mouse_offset[0] += 0.5,
            Some(false) if self.mouse_offset[0] > -3.0 => self.mouse_offset[0] -= 0.5,
            None => self.mouse_offset[0] = 0.0,
            _ => {}
        }
        match self.moved_up {
            Some(true) if self.mouse_offset[1] > -3.0 => self.mouse_offset[1] -= 0.5,
            Some(false) if self.mouse_offset[1] < 3.0 => self.mouse_offset[1] += 0.5,
            None => self.mouse_offset[1] = 0.0,
            _ => {}
        }
    }
}

/// Which controls a behaviour shows: vertical mouse, horizontal mouse, sneak, jump, horizontal keys disabled.
fn shown(key: &str) -> (bool, bool, bool, bool, bool) {
    let (mut v, mut h, mut sneak, mut jump, mut no_side) = (true, true, true, true, false);
    match key {
        "boat" => (v, h, sneak) = (false, false, false),
        "dolphin" => (no_side, sneak, jump) = (true, false, false),
        "horse" => (v, no_side, sneak) = (false, true, false),
        "hover" => v = false,
        "jet" => (sneak, jump) = (false, false),
        "rocket" => (v, h) = (false, false),
        _ => {}
    }
    (v, h, sneak, jump, no_side)
}

/// The keys as Input reads them: up, down, left, right, shift, jump.
struct Keys {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    shift: bool,
    jump: bool,
}

fn tex(d: &mut dyn DrawContext, name: &str, src: [f32; 4], dst: [f32; 4], opacity: f32) {
    blit(d, &format!("riding/{name}"), src, dst, argb(0xFFFFFF, opacity));
}

/// blitk at half scale: `x`/`y` are where it lands, `w`/`h` its size in texture pixels, `v` its texture row.
fn half(d: &mut dyn DrawContext, name: &str, x: f32, y: f32, w: f32, h: f32, v: f32, opacity: f32) {
    tex(d, name, [0.0, v, w, h], [x, y, w * HALF_SCALE, h * HALF_SCALE], opacity);
}

/// drawScaledText centred with a shadow.
fn label(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32, opacity: f32) {
    let w = host.text_width(&t).unwrap_or(0) as f32;
    crate::battle::ui::text(d, t, x, y, 1.0, opacity, true, Some(w));
}

/// RideControlsOverlay.render: for the driver only, for displayControlSeconds (0, the default, shows nothing), then
/// fading over 20 frames; again whenever the behaviour changes.
/// Any open screen but the chat hides it (screenExemptions).
fn draw_controls(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    let mut g = C.lock().unwrap();
    let c = g.get_or_insert_default();
    let o = &mut c.overlay;
    let now = Instant::now();
    let elapsed = o.last_frame.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
    o.last_frame = Some(now);
    let driving = c.vehicle.is_some() && !c.passenger;
    if !driving {
        o.key = None;
        o.reset();
        return;
    }
    let screen = host.observed_screen_id();
    if !host.playing() && screen.is_none_or(|s| s.id != "chat") {
        return;
    }
    let config = crate::config::get().displayControlSeconds as f32 * BASELINE_FPS;
    if o.max_frames != config {
        o.max_frames = config;
        o.reset();
    }
    if o.max_frames <= 0.0 {
        return;
    }
    let Some(key) = c.key.clone() else { return };
    if o.key.as_deref() != Some(key.as_str()) {
        o.key = Some(key.clone());
        o.reset();
    }
    if o.fade_frames <= 0.0 {
        return;
    }
    // realtimeDeltaTicks / 20 * 60: frames at 60 FPS since the last one
    let step = if host.is_paused() { 0.0 } else { elapsed * BASELINE_FPS };
    o.duration_frames = (o.duration_frames - step).max(0.0);
    if o.duration_frames == 0.0 && o.fade_frames > 0.0 {
        o.fade_frames = (o.fade_frames - step).max(0.0);
    }
    let (show_v, show_h, show_sneak, show_jump, no_side) = shown(&key);
    let show_move = true;
    let [w, h] = d.size();
    let (cx, cy) = ((w / 2.0).floor(), ((h / 2.0).floor() / 2.0).floor());
    let opacity = o.fade_frames / CONTROLS_FADE_FRAMES;
    let keys = Keys { up: c.forward_key, down: c.forward < 0.0, left: c.strafe > 0.0, right: c.strafe < 0.0, shift: c.sneak, jump: c.jump };
    // renderMouseControls
    if show_v || show_h {
        o.mouse(host.local_player().and_then(|p| p.entity().rotation(host)).unwrap_or([0.0; 2]));
        let off = if !show_move && !show_jump && !show_sneak { -45.5 } else { 0.0 };
        label(host, d, Text::translate("tutorial.look.title", vec![]), cx + 45.5 + off, cy - 50.0, opacity);
        if show_h {
            tex(d, "mouse_arrow_left", [0.0, if o.moved_right == Some(false) { 15.0 } else { 0.0 }, 9.0, 15.0], [cx + 15.0 + off, cy - 15.0, 9.0, 15.0], opacity);
            tex(d, "mouse_arrow_right", [0.0, if o.moved_right == Some(true) { 15.0 } else { 0.0 }, 9.0, 15.0], [cx + 67.0 + off, cy - 15.0, 9.0, 15.0], opacity);
        }
        if show_v {
            tex(d, "mouse_arrow_up", [0.0, if o.moved_up == Some(true) { 11.0 } else { 0.0 }, 13.0, 11.0], [cx + 39.0 + off, cy - 38.0, 13.0, 11.0], opacity);
            tex(d, "mouse_arrow_down", [0.0, if o.moved_up == Some(false) { 11.0 } else { 0.0 }, 13.0, 11.0], [cx + 39.0 + off, cy + 13.0, 13.0, 11.0], opacity);
        }
        let mx = cx + 35.0 + off + if show_h { o.mouse_offset[0] } else { 0.0 };
        let my = cy - 22.0 + if show_v { o.mouse_offset[1] } else { 0.0 };
        tex(d, "mouse", [0.0, 0.0, 21.0, 30.0], [mx, my, 21.0, 30.0], opacity);
    }
    // renderKeyControls
    let off = if !show_h && !show_v { 43.5 } else { 0.0 };
    let row = |on: bool, h: f32| if on { h } else { 0.0 };
    if show_move {
        let oy = if show_jump || show_sneak { 0.0 } else { 15.0 };
        label(host, d, Text::translate("key.category.minecraft.movement", vec![]), cx - 43.5 + off, cy - 50.0, opacity);
        half(d, "key_up", cx - 50.0 + off, cy - 33.0 + oy, 28.0, 28.0, row(keys.up, 28.0), opacity);
        half(d, "key_down", cx - 48.0 + off, cy - 21.0 + oy, 20.0, 28.0, row(keys.down, 28.0), opacity);
        if no_side {
            half(d, "key_horizontal_disabled", cx - 61.0 + off, cy - 23.0 + oy, 72.0, 32.0, 0.0, opacity);
        } else {
            half(d, "key_left", cx - 61.0 + off, cy - 23.0 + oy, 26.0, 32.0, row(keys.left, 32.0), opacity);
            half(d, "key_right", cx - 38.0 + off, cy - 23.0 + oy, 26.0, 32.0, row(keys.right, 32.0), opacity);
        }
    }
    if show_jump || show_sneak {
        let oy = if show_move { 0.0 } else { -14.0 };
        let text = if show_jump && show_sneak {
            half(d, "key_sneak", cx - 73.0 + off, cy - 1.0 + oy, 56.0, 32.0, row(keys.shift, 32.0), opacity);
            half(d, "key_jump", cx - 41.0 + off, cy - 1.0 + oy, 56.0, 32.0, row(keys.jump, 32.0), opacity);
            Text::translate("key.sneak", vec![]).append(Text::literal("/")).append(Text::translate("key.jump", vec![]))
        } else {
            let (name, down) = if show_sneak { ("key_sneak_wide", keys.shift) } else { ("key_jump_wide", keys.jump) };
            half(d, name, cx - 61.0 + off, cy - 1.0 + oy, 72.0, 32.0, row(down, 32.0), opacity);
            Text::translate(if show_sneak { "key.sneak" } else { "key.jump" }, vec![])
        };
        label(host, d, text, cx - 43.5 + off, cy + if show_move { 23.0 } else { -50.0 }, opacity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riding_perspectives_restore_by_behaviour_and_dismount() {
        use mod_api::CameraType::*;
        let mut p = Perspectives::default();
        assert_eq!(p.transition(Some("horse"), FirstPerson, true), None);
        assert_eq!(p.transition(Some("bird"), ThirdPersonBack, true), None);
        assert_eq!(p.transition(Some("horse"), ThirdPersonFront, true), Some(ThirdPersonBack));
        assert_eq!(p.transition(None, ThirdPersonBack, true), Some(FirstPerson));
        assert_eq!(p.transition(Some("bird"), FirstPerson, true), Some(ThirdPersonFront));
        assert_eq!(p.transition(None, ThirdPersonFront, false), None);
        assert_eq!(p.transition(Some("horse"), FirstPerson, false), None);
    }

    #[test]
    fn level_camera_wraps_yaw_and_damps_bank() {
        let a = math::qyxz(179f32.to_radians(), 0.0, 0.4);
        let b = math::qyxz(-179f32.to_radians(), 0.0, -1.0);
        let [_, yaw, roll] = math::euler_yxz(level_camera(a, b, 0.05));
        assert!((yaw.to_degrees().abs() - 180.0).abs() < 0.01);
        assert!((roll - 0.3).abs() < 0.001);
        let vertical = math::qyxz(0.5, 80f32.to_radians(), 0.7);
        let [pitch, yaw, _] = math::euler_yxz(level_camera(a, vertical, 1.0));
        assert!((yaw.to_degrees() - 179.0).abs() < 0.01);
        assert!((pitch.to_degrees() - 80.0).abs() < 0.01);
        let [pitch, _, roll] = math::euler_yxz(level_camera(a, vertical, 0.0));
        assert!(pitch.abs() < 0.001 && (roll - 0.4).abs() < 0.001);
    }

    #[test]
    fn input_payload_and_controls() {
        let i = parse_input("0.98 0 1 0 1 0 90 -10 3 -2 0 1 1 0,1.5,-0.25;-").unwrap();
        assert!(i.jumping && i.forward_key && i.eye_in_water && i.freelook && !i.double_jump);
        assert_eq!(i.seats, vec![Some([0.0, 1.5, -0.25]), None]);
        assert!(parse_input("0.98 0 1 0 1 0 90 -10 3 -2 0 1 1").is_none());
        assert_eq!(shown("horse"), (false, true, false, true, true));
        assert_eq!(shown("boat"), (false, false, false, true, false));
        assert_eq!(shown("bird"), (true, true, true, true, false));
        let mut o = Overlay::default();
        for i in 0..=10 {
            o.mouse([175.0 + 2.0 * i as f32, -1.0 * i as f32]);
        }
        assert_eq!((o.mouse_offset, o.moved_right, o.moved_up), ([3.0, -3.0], Some(true), Some(true)));
        o.mouse([-165.0, -10.0]);
        o.mouse([-165.0, -10.0]);
        assert_eq!(o.mouse_offset, [0.0, 0.0]);
    }

    #[test]
    fn freelook_discards_stale_camera_updates() {
        let mut look = Some([30.0, 45.0]);
        assert_eq!(pending_look(&mut look, true), None);
        assert_eq!(pending_look(&mut look, false), None);
        look = Some([35.0, 15.0]);
        assert_eq!(pending_look(&mut look, false), Some([35.0, 15.0]));
    }

    #[test]
    fn camera_corrections_do_not_move_mouse_arrows() {
        let mut o = Overlay::default();
        o.rebase([0.0; 2], [120.0, 80.0]);
        assert_eq!(o.last_look, None);
        o.mouse([179.0, 5.0]);
        o.rebase([179.0, 5.0], [-145.0, 25.0]);
        o.mouse([-145.0, 25.0]);
        assert_eq!((o.moved_right, o.moved_up), (None, None));
        o.mouse([179.0, 5.0]);
        o.rebase([-179.0, 4.0], [60.0, 14.0]);
        o.mouse([60.0, 14.0]);
        assert_eq!((o.moved_right, o.moved_up), (Some(true), Some(true)));
    }

    #[test]
    fn riding_queries() {
        with(|c| {
            c.states.insert(7, ("AIR".into(), HashMap::from([("in_air".into(), 1.0), ("gliding".into(), 1.0)])));
        });
        assert_eq!(query(7, "q.riding_style", &[]), Some(Val::S("AIR".into())));
        assert_eq!(query(7, "q.in_air", &[]), Some(Val::N(1.0)));
        assert_eq!(query(7, "q.is_sprinting", &[]), Some(Val::N(0.0)));
        assert_eq!(query(7, "q.get_riding_state", &[Val::S("gliding".into())]), Some(Val::N(1.0)));
        assert_eq!(query(8, "q.riding_style", &[]), Some(Val::S(String::new())));
        assert_eq!(query(7, "q.is_wild", &[]), None);
    }
}
