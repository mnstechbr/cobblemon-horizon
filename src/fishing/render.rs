//! PokeBobberEntityRenderer: a Poké Rod's hook drawn as its Poké Ball (70%, tilted at random, spinning down after
//! the cast and turning upright on the water) with the hook sprite and the bait under it, and the rod's coloured
//! line to the owner's hand. The rods' hooks are vanilla fishing hooks, so this renderer takes over
//! `minecraft:fishing_bobber` and also draws a vanilla rod's hook as FishingHookRenderer does (camera-facing hook
//! sprite, black line).
//! The server sends every live hook's owner, rod, ball, bait and line colour when they change and once a second
//! (`SYNC`, the bobber's synced POKEROD_ID/POKEBOBBER_BAIT); the client tick samples the positions the frame
//! interpolates.
//! Third-person line anchors use the server's body yaw and interpolate the hand on the client.
//! First-person swings come from RenderHand, separately from the camera snapshot.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use mod_api::{
    BlockEntityDrawContext, ClientHost, EntityRenderState, EntityRenderer, Hand, IPayloadContext, IPayloadHandler,
    ItemDisplayContext, ItemStack, PayloadBytes, PayloadHandleError, PayloadId, ServerHost,
};

pub const SYNC: &str = "cobblemon:poke_bobbers";

/// One hook as the server describes it.
pub struct Line {
    pub bobber: u32,
    pub owner: u32,
    /// The Poké Rod's item id; None for a vanilla rod.
    pub rod: Option<String>,
    pub ball: Option<String>,
    /// PokeRod.lineColor as 0xRRGGBB.
    pub color: u32,
    pub bait: Option<String>,
    pub crouching: bool,
    pub body_yaw: Option<f32>,
    pub on_ground: Option<bool>,
    pub open_water: bool,
}

/// Color.decode of a PokeRod lineColor ("#282828").
pub fn parse_color(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0) & 0xFF_FFFF
}

// ---- server ----

/// The last message sent and the ticks since.
static SENT: Mutex<(String, u32)> = Mutex::new((String::new(), 0));

/// Every player gets the live hooks when they change, and once a second for players who joined since (one empty
/// message once the last is gone).
pub fn sync(host: &mut dyn ServerHost, lines: &[Line]) {
    let msg = lines.iter().map(encode).collect::<Vec<_>>().join("\n");
    {
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        sent.1 += 1;
        if msg == sent.0 && (msg.is_empty() || sent.1 < 20) {
            return;
        }
        *sent = (msg.clone(), 0);
    }
    for p in host.players().server_players() {
        let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(msg.clone().into_bytes()));
    }
}

// Rounded degrees keep sub-degree jitter from resending every hook to the whole server.
fn wire_yaw(yaw: Option<f32>) -> Option<u16> {
    yaw.filter(|a| a.is_finite()).map(|a| (a.rem_euclid(360.0).round() as u16) % 360)
}

fn encode(l: &Line) -> String {
    let o = |s: &Option<String>| s.clone().unwrap_or_else(|| "-".into());
    let ground = l.on_ground.map_or("-", |v| if v { "1" } else { "0" });
    let yaw = wire_yaw(l.body_yaw).map_or_else(|| "-".to_owned(), |n| n.to_string());
    format!("{} {} {} {} {} {} {} {} {} {yaw}", l.bobber, l.owner, l.crouching as u8, l.color, o(&l.rod), o(&l.ball), o(&l.bait), ground, l.open_water as u8)
}

fn decode(line: &str) -> Option<Line> {
    let w: Vec<&str> = line.split(' ').collect();
    let o = |i: usize| w.get(i).filter(|s| **s != "-").map(|s| s.to_string());
    Some(Line {
        bobber: w.first()?.parse().ok()?,
        owner: w.get(1)?.parse().ok()?,
        crouching: *w.get(2)? == "1",
        body_yaw: w.get(9).and_then(|s| s.parse::<u16>().ok()).filter(|n| *n < 360).map(f32::from),
        color: w.get(3)?.parse().ok()?,
        rod: o(4),
        ball: o(5),
        bait: o(6),
        on_ground: match w.get(7).copied() { Some("1") => Some(true), Some("0") => Some(false), _ => None },
        open_water: w.get(8).copied() != Some("0"),
    })
}

// ---- client ----

/// A hook as the client sees it: what the server said, the positions of the last two ticks and the bobber's own
/// look (randomPitch, randomYaw, lastSpinAngle).
struct Seen {
    line: Line,
    /// [previous, current] tick positions of the bobber and of the line's end at the owner's hand.
    bobber: [[f64; 3]; 2],
    hand: [[f64; 3]; 2],
    /// In first person the hand is relative to the frame camera, not an absolute tick position.
    first_person: bool,
    /// state == BOBBING: it has reached water.
    bobbing: bool,
    on_ground: bool,
    random_pitch: f32,
    random_yaw: f32,
    last_spin: f32,
    visible: bool,
    ticks: u32,
}

static SEEN: Mutex<Option<HashMap<u32, Seen>>> = Mutex::new(None);
/// CobblemonSounds.FISHING_ROD_CAST, and the bobbers whose cast sound plays, with their owners.
const CAST_SOUND: &str = "cobblemon:fishing.rod_cast";
static CASTING: Mutex<Option<HashMap<u32, u32>>> = Mutex::new(None);

fn casting<R>(f: impl FnOnce(&mut HashMap<u32, u32>) -> R) -> R {
    f(CASTING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}
/// Counts the payloads, so the client tick knows whether one came while its hooks were out.
static PAYLOADS: AtomicU32 = AtomicU32::new(0);

fn seen<R>(f: impl FnOnce(&mut HashMap<u32, Seen>) -> R) -> R {
    f(SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// Math.random-like float in [0, 1).
fn rf() -> f32 {
    crate::molang::random() as f32
}

pub struct SyncHandler;

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let text = String::from_utf8_lossy(&payload.0);
        let lines: Vec<Line> = text.lines().filter_map(decode).collect();
        seen(|all| {
            PAYLOADS.fetch_add(1, Ordering::Relaxed);
            all.retain(|id, _| lines.iter().any(|l| l.bobber == *id));
            for line in lines {
                match all.get_mut(&line.bobber) {
                    Some(s) => s.line = line,
                    None => {
                        let s = Seen {
                            line, bobber: [[0.0; 3]; 2], hand: [[0.0; 3]; 2], first_person: false, bobbing: false,
                            on_ground: false,
                            // tickCount <= 1: yaw -180..180, pitch -40..40 so the ball leans toward the line
                            random_pitch: -40.0 + rf() * 80.0,
                            random_yaw: -180.0 + rf() * 360.0,
                            last_spin: 0.0, visible: false, ticks: 0,
                        };
                        all.insert(s.line.bobber, s);
                    }
                }
            }
        });
        Ok(())
    }
}

/// Each client tick: where every hook and its owner's hand are.
pub fn client_tick(host: &mut dyn ClientHost) {
    let me = host.local_player().map(|p| p.entity().id());
    let first_person = matches!(host.camera_type(), mod_api::CameraType::FirstPerson);
    let camera = host.camera();
    if let Some(c) = &camera {
        *CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = (c.yaw, c.pitch);
    }
    let payloads = PAYLOADS.load(Ordering::Relaxed);
    let mut all = std::mem::take(&mut *SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new));
    for s in all.values_mut() {
        let previous = std::mem::take(&mut s.visible);
        let Some(e) = host.entity(s.line.bobber) else { continue };
        let Some(pos) = e.position(&*host) else { continue };
        let wet = e.level(&*host).is_some_and(|l| super::in_water(&*host, l, pos));
        let first = s.ticks == 0;
        let still = !first && (0..3).all(|i| (s.bobber[1][i] - pos[i]).abs() < 1e-4);
        s.on_ground = s.line.on_ground.unwrap_or(!wet && still);
        s.bobbing |= wet;
        s.bobber = [if first { pos } else { s.bobber[1] }, pos];
        s.ticks += 1;
        let Some(owner) = host.entity(s.line.owner) else { continue };
        // PokeRodFishingBobberEntity.recreateFromPacket / stopCastingAudio: a Poké Rod bobber starts its owner's cast
        // sound when it first shows (flying), stopped once it stands still or reaches water.
        if first && s.line.rod.is_some() {
            let at = owner.position(&*host).unwrap_or(pos);
            crate::sound::entity_play(&*host, s.line.owner, CAST_SOUND, mod_api::SoundSource::Players, at, me == Some(s.line.owner));
            casting(|c| c.insert(s.line.bobber, s.line.owner));
        } else if (wet || still) && casting(|c| c.remove(&s.line.bobber)).is_some() {
            crate::sound::entity_stop(&*host, s.line.owner, CAST_SOUND);
        }
        let (Some(at), Some([yaw, _]), eye) = (owner.position(&*host), owner.rotation(&*host), owner.eye_height(&*host).unwrap_or(1.62)) else { continue };
        // Remote casts are positional. A local cast stays relative to the listener.
        if !first && !wet && !still && me != Some(s.line.owner) && casting(|c| c.get(&s.line.bobber).copied()) == Some(s.line.owner) {
            crate::sound::entity_move(&*host, s.line.owner, CAST_SOUND, at);
        }
        // Which hand holds the rod: the line comes from the other arm when the main hand doesn't hold it.
        let main = host.living(owner).and_then(|l| l.hand_item(&*host, Hand::Main)).map(|st| st.item().id(&*host));
        let holds = match &s.line.rod {
            Some(rod) => main.as_deref() == Some(rod.as_str()),
            None => main.as_deref().is_some_and(|m| m == "minecraft:fishing_rod" || super::rods().contains_key(m)),
        };
        let arm = rod_arm(holds, matches!(owner.main_arm(&*host), Some(mod_api::MainHand::Left)));
        let was_first_person = s.first_person;
        let hand = match (&camera, first_person && me == Some(s.line.owner)) {
            (Some(c), true) => {
                s.first_person = true;
                near_plane_hand([0.0; 3], c.yaw, c.pitch, c.fov_degrees, arm, host.window_size())
            }
            _ => {
                s.first_person = false;
                let crouch = if s.line.crouching { -0.1875 } else { 0.0 };
                third_person_hand(at, eye, s.line.body_yaw.unwrap_or(yaw), arm, crouch)
            }
        };
        s.hand = [if !previous || was_first_person != s.first_person { hand } else { s.hand[1] }, hand];
        if !previous { s.bobber[0] = pos; }
        s.visible = true;
    }
    // onClientRemoval: a bobber gone stops its cast sound.
    let gone: Vec<(u32, u32)> = casting(|c| c.iter().filter(|(b, _)| !all.contains_key(b)).map(|(b, o)| (*b, *o)).collect());
    for (bobber, owner) in gone {
        casting(|c| c.remove(&bobber));
        crate::sound::entity_stop(&*host, owner, CAST_SOUND);
    }
    let mut cur = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let cur = cur.get_or_insert_with(HashMap::new);
    if PAYLOADS.load(Ordering::Relaxed) == payloads {
        *cur = all;
        return;
    }
    // Hooks the payload added while this tick ran are kept; those it dropped stay dropped.
    for (id, s) in all {
        if let Some(c) = cur.get_mut(&id) {
            c.bobber = s.bobber;
            c.hand = s.hand;
            c.first_person = s.first_person;
            c.bobbing = s.bobbing;
            c.on_ground = s.on_ground;
            c.visible = s.visible;
            c.ticks = s.ticks;
        }
    }
}

/// FishingHookRenderer.getPlayerHandPos in third person: the eyes, 0.35 to the rod's side and 0.8 ahead of the
/// body, 0.45 down (0.1875 more crouching).
fn third_person_hand(at: [f64; 3], eye: f64, yaw: f32, arm: f64, crouch: f64) -> [f64; 3] {
    let r = (yaw as f64).to_radians();
    let (sin, cos) = (r.sin(), r.cos());
    let k = arm * 0.35;
    [at[0] - cos * k - sin * 0.8, at[1] + eye - 0.45 + crouch, at[2] - sin * k + cos * 0.8]
}

// The local player may draw both hands. Only the attacking hand has a nonzero swing.
// Consume once per geometry pass so a hidden hand cannot leave the line permanently tilted.
static SWING: AtomicU32 = AtomicU32::new(0);

pub fn hand_swing(progress: f32) {
    if progress > 0.0 && progress <= 1.0 {
        SWING.store(progress.to_bits(), Ordering::Relaxed);
    }
}

// PokeBobberEntityRenderer: Vec3.yRot followed by Vec3.xRot, relative to the camera.
fn swung([x, y, z]: [f64; 3], progress: f32) -> [f64; 3] {
    if !(0.0..1.0).contains(&progress) || progress == 0.0 { return [x, y, z]; }
    let angle = (f64::from(progress).sqrt() * std::f64::consts::PI).sin();
    let (sy, cy) = (angle * 0.5).sin_cos();
    let (sx, cx) = (angle * -0.7).sin_cos();
    let z1 = z * cy - x * sy;
    [x * cy + z * sy, y * cx + z1 * sx, z1 * cx - y * sx]
}

/// The first-person hand: the near plane's point (arm * 0.525, -0.1) scaled by 960 / fov, from the camera.
fn near_plane_hand(cam: [f64; 3], yaw: f32, pitch: f32, fov: f32, arm: f64, size: Option<[u32; 2]>) -> [f64; 3] {
    let (y, p) = ((yaw as f64).to_radians(), (pitch as f64).to_radians());
    let forward = [-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()];
    let left = [y.cos(), 0.0, y.sin()];
    let up = cross(forward, left);
    let half_h = ((fov as f64).to_radians() / 2.0).tan() * 0.05;
    let half_w = half_h * match size {
        Some([w, h]) if w > 0 && h > 0 => w as f64 / h as f64,
        _ => 16.0 / 9.0,
    };
    let scale = 960.0 / fov.max(1.0) as f64;
    let (x, v) = (arm * 0.525, -0.1);
    let mut out = cam;
    for i in 0..3 {
        out[i] += (forward[i] * 0.05 + up[i] * v * half_h - left[i] * x * half_w) * scale;
    }
    out
}

fn rod_arm(main_slot: bool, left_handed: bool) -> f64 {
    if main_slot == left_handed { -1.0 } else { 1.0 }
}

fn spin(age: f32, open_water: bool) -> f32 {
    let factor = 1.0 + age.floor() / if open_water { 15.0 } else { 100.0 };
    (age * 20.0 / factor) % 360.0
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn lerp3(t: f64, a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// What a frame needs of a hook, copied out of the lock.
struct Frame {
    ball: Option<String>,
    bait: Option<String>,
    pitch: f32,
    yaw: f32,
    spin: f32,
}

/// The camera's yaw and pitch at the last client tick, for the vanilla hook's billboard.
static CAMERA: Mutex<(f32, f32)> = Mutex::new((0.0, 0.0));

pub struct Renderer;

impl EntityRenderer for Renderer {
    fn submit(&self, e: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let frame = seen(|all| {
            let s = all.get_mut(&e.id)?;
            if s.line.ball.is_some() {
                let age = e.age;
                if !s.on_ground && age < 220.0 {
                    s.last_spin = spin(age, s.line.open_water);
                }
                if s.bobbing && !s.on_ground {
                    s.random_pitch += (0.0 - s.random_pitch) * 0.04;
                }
            }
            Some(Frame { ball: s.line.ball.clone(), bait: s.line.bait.clone(), pitch: s.random_pitch, yaw: s.random_yaw, spin: s.last_spin })
        });
        match frame {
            Some(f) if f.ball.is_some() => draw_poke_bobber(draw, &f),
            _ => draw_vanilla_hook(draw),
        }
        Ok(())
    }
}

/// Both faces of a flat quad (TL, BL, BR, TR as seen from the front), the back mirrored as Kotlin's second strip.
fn two_sided(draw: &mut dyn BlockEntityDrawContext, sprite: &str, c: [[f32; 3]; 4], tint: u32) {
    draw.quad(sprite, c, [0.0, 0.0, 16.0, 16.0], tint);
    draw.quad(sprite, [c[3], c[2], c[1], c[0]], [16.0, 0.0, 0.0, 16.0], tint);
}

fn stack(id: &str) -> Option<ItemStack> {
    super::key_of(id).map(ItemStack::of)
}

/// The Poké Ball bobber with its hook sprite and bait.
fn draw_poke_bobber(draw: &mut dyn BlockEntityDrawContext, f: &Frame) {
    draw.push();
    // Axis.XN randomPitch, Axis.YN randomYaw, Axis.YN lastSpinAngle, then 70%.
    draw.rotate_about([-1.0, 0.0, 0.0], f.pitch, [0.0; 3]);
    draw.rotate_about([0.0, -1.0, 0.0], f.yaw, [0.0; 3]);
    draw.rotate_about([0.0, -1.0, 0.0], f.spin, [0.0; 3]);
    draw.scale([0.7, 0.7, 0.7]);
    // the hook out of the ball's bottom: 75% of a block, shifted 0.045 aside
    let (x0, x1, y0, y1) = (0.42, -0.33, -0.375, 0.375);
    two_sided(draw, "cobblemon:item/fishing/bobber_hook", [[x0, y1, 0.0], [x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0]], 0xFFFFFF);
    if let Some(ball) = f.ball.as_deref().and_then(stack) {
        draw.item(&ball, ItemDisplayContext::Ground, None, 0);
    }
    if let Some(bait) = f.bait.as_deref().and_then(stack) {
        // adjustBerry compares bare paths with namespaced ids and never matches: no adjustment.
        draw.push();
        draw.scale([0.8, 0.8, 0.8]);
        draw.translate([0.2, -0.5, 0.0]);
        draw.item(&bait, ItemDisplayContext::Ground, None, 0);
        draw.pop();
    }
    draw.pop();
}

/// FishingHookRenderer's hook: the fishing_hook sprite at half size, facing the camera.
fn draw_vanilla_hook(draw: &mut dyn BlockEntityDrawContext) {
    let (yaw, pitch) = *CAMERA.lock().unwrap_or_else(|e| e.into_inner());
    draw.push();
    draw.scale([0.5, 0.5, 0.5]);
    // cameraOrientation: rotationYXZ(PI - yaw, -pitch, 0)
    draw.rotate_about([0.0, 1.0, 0.0], 180.0 - yaw, [0.0; 3]);
    draw.rotate_about([1.0, 0.0, 0.0], -pitch, [0.0; 3]);
    two_sided(draw, "minecraft:entity/fishing_hook", [[-0.5, 0.5, 0.0], [-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0]], 0xFFFFFF);
    draw.pop();
}

/// The points of the line strip (renderFishingLine), from the bobber to `d`: 17 points sagging as
/// (t² + t) / 2, 0.25 up, the Poké Rod's sinking 0.1 more toward the bobber.
fn line_points(d: [f32; 3], lowered: bool) -> [[f32; 3]; 17] {
    std::array::from_fn(|i| {
            let t = i as f32 / 16.0;
            let mut y = d[1] * (t * t + t) * 0.5 + 0.25;
            if lowered {
                y -= (1.0 - (i + 1) as f32 / 16.0) * 0.1;
            }
            [d[0] * t, y, d[2] * t]
        })
}

/// The entity draw context only has quads. World geometry accepts depth-tested pixel lines.
pub fn geometry(ev: &mut mod_api::SubmitCustomGeometryEvent<'_>) {
    let swing = f32::from_bits(SWING.swap(0, Ordering::Relaxed));
    let t = ev.view.partial_tick as f64;
    let mut lines = Vec::new();
    seen(|all| {
        for s in all.values().filter(|s| s.visible) {
            let bob = lerp3(t, s.bobber[0], s.bobber[1]);
            let hand = if s.first_person {
                let offset = swung(s.hand[1], swing);
                std::array::from_fn(|i| ev.view.camera[i] + offset[i])
            } else {
                lerp3(t, s.hand[0], s.hand[1])
            };
            let poke = s.line.ball.is_some();
            let color = if poke { s.line.color } else { 0 };
            append_line(&mut lines, bob, hand, color, poke);
        }
    });
    for line in lines.chunks_exact(16) {
        if ev.draw.lines(line).is_err() { break; }
    }
}

fn append_line(lines: &mut Vec<mod_api::WorldLine>, bob: [f64; 3], hand: [f64; 3], color: u32, poke: bool) {
    if !bob.iter().chain(&hand).all(|x| x.is_finite()) { return; }
    let delta = [(hand[0] - bob[0]) as f32, (hand[1] - bob[1] - 0.25) as f32, (hand[2] - bob[2]) as f32];
    let world = |p: [f32; 3]| std::array::from_fn(|i| bob[i] + p[i] as f64);
    for pts in line_points(delta, poke).windows(2) {
        lines.push(mod_api::WorldLine::new(world(pts[0]), world(pts[1]), color | 0xff000000, 1.0, mod_api::WorldDepth::Tested));
    }
}

pub fn disconnect() {
    SWING.store(0, Ordering::Relaxed);
    seen(|all| all.clear());
    casting(|c| c.clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fishing_swing_rotates_only_the_camera_offset() {
        let p = [0.0, 0.0, 1.0];
        for t in [0.0, 1.0, -1.0, f32::NAN] { assert_eq!(swung(p, t), p); }
        let [x, y, z] = swung(p, 0.25);
        assert!((x - 0.5f64.sin()).abs() < 1e-9);
        assert!((y + 0.5f64.cos() * 0.7f64.sin()).abs() < 1e-9);
        assert!((x*x + y*y + z*z - 1.0).abs() < 1e-9);
    }

    #[test]
    fn pixel_line_in_world_coordinates() {
        let mut v = Vec::new();
        append_line(&mut v, [100.0, 40.0, -5.0], [101.0, 41.0, -6.0], 0x123456, false);
        assert_eq!(v.len(), 16);
        assert_eq!(v[0].from, [100.0, 40.25, -5.0]);
        assert_eq!(v[15].to, [101.0, 41.0, -6.0]);
        assert!(v.iter().all(|l| l.width == 1.0 && l.color == 0xff123456 && l.depth == mod_api::WorldDepth::Tested));
        assert!(v.windows(2).all(|l| l[0].to == l[1].from));
    }

    #[test]
    fn bobber_render_math() {
        let l = Line { bobber: 7, owner: 3, rod: Some("cobblemon:poke_rod".into()), ball: Some("cobblemon:poke_ball".into()), color: 0x282828, bait: None, crouching: true, body_yaw: Some(-90.25), on_ground: Some(false), open_water: false };
        let back = decode(&encode(&l)).unwrap();
        assert_eq!((back.bobber, back.owner, back.color, back.crouching), (7, 3, 0x282828, true));
        assert_eq!(back.body_yaw, Some(270.0));
        assert_eq!(wire_yaw(Some(359.9)), Some(0));
        assert_eq!(wire_yaw(Some(f32::NAN)), None);
        assert_eq!(back.ball.as_deref(), Some("cobblemon:poke_ball"));
        assert!(back.bait.is_none());
        assert_eq!((back.on_ground, back.open_water), (Some(false), false));
        let old = decode("7 3 1 0 - - -").unwrap();
        assert_eq!(old.body_yaw, None);
        assert_eq!(decode("7 3 1 0 - - - 0 1 500").unwrap().body_yaw, None);
        assert_eq!((old.on_ground, old.open_water), (None, true));
        assert_eq!(parse_color("#B92929"), 0xB92929);
        // The line starts 0.25 over the bobber (0.1 lower for a Poké Rod) and ends at the hand.
        let p = line_points([2.0, 1.0, 0.0], false);
        assert_eq!(p.len(), 17);
        assert!((p[0][1] - 0.25).abs() < 1e-6 && (p[16][0] - 2.0).abs() < 1e-6 && (p[16][1] - 1.25).abs() < 1e-6);
        assert!(line_points([2.0, 1.0, 0.0], true)[0][1] < 0.25);
        // Third person, facing south (yaw 0): 0.8 ahead (+z), the right arm toward -x.
        let h = third_person_hand([0.0, 0.0, 0.0], 1.62, 0.0, 1.0, 0.0);
        assert!((h[2] - 0.8).abs() < 1e-9 && (h[0] + 0.35).abs() < 1e-9 && (h[1] - 1.17).abs() < 1e-9);
        // First person: in front of the camera.
        let f = near_plane_hand([0.0, 0.0, 0.0], 0.0, 0.0, 70.0, 1.0, None);
        assert!(f[2] > 0.0);
    }

    #[test]
    fn cast_geometry_and_open_water() {
        assert_eq!(rod_arm(true, true), -1.0);
        assert_eq!(rod_arm(false, true), 1.0);
        assert_eq!(rod_arm(false, false), -1.0);
        let x = |arm, size| near_plane_hand([0.0; 3], 0.0, 0.0, 70.0, arm, size)[0];
        assert_eq!(x(1.0, None), x(1.0, Some([0, 0])));
        assert!((x(-1.0, Some([4, 3])) / x(1.0, Some([16, 9])) + 0.75).abs() < 1e-9);
        assert_eq!(spin(15.0, true), 150.0);
        assert!((spin(15.0, false) - 300.0 / 1.15).abs() < 1e-4);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("fishing::render::SEEN", SEEN.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("fishing::render::CASTING", CASTING.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
