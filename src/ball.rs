//! Thrown Poké Balls drawn with Cobblemon's Bedrock ball models (PokeBallRenderer + PokeBallModel): the spinning
//! `throw` animation in flight, then the animations the server names through `ANIM` as the capture goes on
//! (EmptyPokeBallEntity's synced CAPTURE_STATE and SHAKE, read by PokeBallPosableState), and the red beam that
//! draws a Pokémon into it (PokemonRenderer.renderBeam, beamMode 3). Also the per-ball data of PokeBalls:
//! throw power and the caught-ball accessors.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{
    BlockEntityDrawContext, EntityRenderState, EntityRenderer, IPayloadContext, IPayloadHandler, ModelPart, PayloadBytes,
    PayloadHandleError, PayloadId, ServerHost,
};
use serde_json::Value;

use crate::party::Pokemon;
use crate::render::{load_animation, load_model, Animation, Paths};

mod data {
    include!("ball_data.rs");
}
pub use data::ULTRA_BEASTS;

/// PokeBalls.createDefault's throwPower: 1.25, the heavy ancient balls 0.75, the winged ones 2.5.
pub fn throw_power(item: &str) -> f32 {
    match item.trim_start_matches("cobblemon:") {
        "ancient_heavy_ball" | "ancient_leaden_ball" | "ancient_gigaton_ball" => 0.75,
        "ancient_feather_ball" | "ancient_wing_ball" | "ancient_jet_ball" => 2.5,
        _ => 1.25,
    }
}

/// Pokemon.caughtBall as an item id (`cobblemon:poke_ball`), a Poké Ball when unset.
// Depends on the `caught_ball: String` field the Pokémon-data branch adds to party::Pokemon; these two accessors
// are the only readers and writers here, so a different field name or type changes only them.
pub fn caught_ball(p: &Pokemon) -> &str {
    if p.caught_ball.is_empty() { "cobblemon:poke_ball" } else { &p.caught_ball }
}

pub fn set_caught_ball(p: &mut Pokemon, ball: &str) {
    p.caught_ball = ball.to_string();
}

/// PokeBalls' Luxury Ball subscriber on FRIENDSHIP_UPDATED: friendship a Pokémon earned (incrementFriendship, which
/// it went up from `before`) counts double in a Luxury Ball (FriendshipEarningBoostEffect(2)).
pub fn earned_friendship(p: &mut Pokemon, before: u32) {
    if p.friendship > before && caught_ball(p).trim_start_matches("cobblemon:") == "luxury_ball" {
        let increment = (p.friendship - before) as f32 * 2.0;
        // Kotlin doesn't clamp the boosted value; kept within maxPokemonFriendship 255 so nothing reads past it.
        p.friendship = (before + increment.round() as u32).min(255);
    }
}

/// CaptureEffects at capture: Heal Ball heals fully, Friend Ball sets friendship to 150.
pub fn capture_effects(p: &mut Pokemon, item: &str) {
    match item.trim_start_matches("cobblemon:") {
        "heal_ball" => p.heal(),
        "friend_ball" => p.friendship = 150,
        _ => {}
    }
}

pub const ANIM: &str = "cobblemon:ball_anim";

/// The thrown_<ball> entity types (data/cobblemon/horizon/entity_type/).
pub const BALLS: &[&str] = &[
    "ancient_azure_ball", "ancient_citrine_ball", "ancient_feather_ball", "ancient_gigaton_ball", "ancient_great_ball",
    "ancient_heavy_ball", "ancient_ivory_ball", "ancient_jet_ball", "ancient_leaden_ball", "ancient_origin_ball",
    "ancient_poke_ball", "ancient_roseate_ball", "ancient_slate_ball", "ancient_ultra_ball", "ancient_verdant_ball",
    "ancient_wing_ball", "azure_ball", "beast_ball", "cherish_ball", "citrine_ball", "dive_ball", "dream_ball", "dusk_ball",
    "fast_ball", "friend_ball", "great_ball", "heal_ball", "heavy_ball", "level_ball", "love_ball", "lure_ball",
    "luxury_ball", "master_ball", "moon_ball", "nest_ball", "net_ball", "park_ball", "poke_ball", "premier_ball",
    "quick_ball", "repeat_ball", "roseate_ball", "safari_ball", "slate_ball", "sport_ball", "timer_ball", "ultra_ball",
    "verdant_ball",
];

/// Server: the capture beam from ball `id` to `to` (the Pokémon's middle relative to the ball) starts now.
pub fn beam(host: &mut dyn ServerHost, id: u32, to: [f64; 3]) {
    let msg = format!("{id} beam {} {} {}", to[0], to[1], to[2]);
    for p in host.players().server_players() {
        let _ = p.send_payload(host, &PayloadId(ANIM.into()), PayloadBytes(msg.clone().into_bytes()));
    }
}

/// Server: tell every client which animation ball `id` plays from now on, and the way it faces (None: its own yaw).
pub fn send(host: &mut dyn ServerHost, id: u32, anim: &str, yaw: Option<f32>) {
    let msg = format!("{id} {anim} {}", yaw.map_or("-".into(), |y| y.to_string()));
    for p in host.players().server_players() {
        let _ = p.send_payload(host, &PayloadId(ANIM.into()), PayloadBytes(msg.clone().into_bytes()));
    }
}

struct Playing {
    missing_ticks: u8,
    anim: String,
    /// The ball's age when the animation started, set at its first frame.
    start: Option<f32>,
    yaw: Option<f32>,
    /// The capture beam: the Pokémon's middle relative to the ball, and the ball's age at its first frame.
    beam: Option<([f32; 3], Option<f32>)>,
}

static PLAYING: Mutex<Option<HashMap<u32, Playing>>> = Mutex::new(None);

fn retain_balls(all: &mut HashMap<u32, Playing>, mut present: impl FnMut(u32) -> bool) {
    all.retain(|&id, p| {
        // A payload can arrive before the entity spawn packet. A rendered ball needs no grace period.
        p.missing_ticks = if present(id) { 0 } else { p.missing_ticks.saturating_add(1) };
        p.missing_ticks == 0 || (p.start.is_none() && p.missing_ticks <= 5)
    });
}

// The SDK exposes alpha-blended entity quads for dynamic textures only. A 16x16
// grayscale copy of our phase_beam.png, at its original 230 alpha times 0.4.
// RenderTypeRef and dynamic textures survive resource reloads.
static GLOW: OnceLock<Option<mod_api::RenderTypeRef>> = OnceLock::new();

fn glow_pixels() -> [u8; 1024] {
    const ROWS: [u32; 16] = [
        0x1abbaba5, 0x1baaeae4, 0x1aaefaa4, 0x5aeefba4,
        0x5aeefba4, 0x5aefaba5, 0x5aeeeaa5, 0x5aefaaa5,
        0x1abbaea5, 0x5aabbae5, 0x5aabbae5, 0x1abaaae4,
        0x1bbaeae4, 0x1babaaa4, 0x1aabbaa5, 0x5bafaab5,
    ];
    let mut rgba = [0; 1024];
    for (i, p) in rgba.chunks_exact_mut(4).enumerate() {
        let index = (ROWS[i / 16] >> (2 * (i % 16))) & 3;
        let g = [202, 211, 223, 233][index as usize];
        p.copy_from_slice(&[g, g, g, 92]);
    }
    rgba
}

pub(crate) fn client_tick(host: &mut dyn mod_api::ClientHost) {
    GLOW.get_or_init(|| {
        let id = mod_api::Identifier::parse("cobblemon:phase_beam_glow").ok()?;
        host.create_dynamic_texture(&id, 16, 16, &glow_pixels()).ok()?;
        Some(host.render_assets().entity_translucent(&id))
    });
    if let Some(all) = PLAYING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        retain_balls(all, |id| host.entity(id).is_some());
    }
}

#[test]
fn discard_only_missing_balls() {
    let mut all: HashMap<_, _> = (0..70).map(|id| (id, Playing {
        missing_ticks: 0, anim: "open".into(), start: (id != 1).then_some(1.0), yaw: None, beam: None,
    })).collect();
    retain_balls(&mut all, |id| id >= 2);
    assert_eq!(all.len(), 69);
    for _ in 0..5 { retain_balls(&mut all, |id| id >= 2); }
    assert_eq!(all.len(), 68);
    assert!(!all.contains_key(&1));
}

pub struct AnimHandler;

impl IPayloadHandler for AnimHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let text = String::from_utf8_lossy(&payload.0);
        let mut w = text.split(' ');
        let (Some(Ok(id)), Some(anim)) = (w.next().map(str::parse), w.next()) else { return Ok(()) };
        let mut all = PLAYING.lock().unwrap();
        let all = all.get_or_insert_default();
        if anim == "beam" {
            let v: Vec<f32> = w.filter_map(|x| x.parse().ok()).collect();
            if let (Some(p), &[x, y, z]) = (all.get_mut(&id), &v[..]) {
                p.beam = Some(([x, y, z], None));
            }
            return Ok(());
        }
        let yaw = w.next().and_then(|y| y.parse().ok());
        let yaw = yaw.or_else(|| all.get(&id).and_then(|p| p.yaw));
        let beam = all.get(&id).and_then(|p| p.beam);
        all.insert(id, Playing { missing_ticks: 0, anim: anim.into(), start: None, yaw, beam });
        Ok(())
    }
}

struct Group {
    model: Mutex<ModelPart>,
    paths: Paths,
    anims: HashMap<String, Animation>,
}

fn group(geo: &str, anims: &str, name: &str) -> Option<Group> {
    let (model, paths) = load_model(&serde_json::from_str(geo).ok()?).ok()?;
    let a: Value = serde_json::from_str(anims).ok()?;
    let prefix = format!("animation.{name}.");
    let anims = a["animations"].as_object()?.iter().filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), load_animation(v)))).collect();
    Some(Group { model: Mutex::new(model), paths, anims })
}

/// poke_ball.geo for the modern balls, ancient_poke_ball.geo for the Hisuian ones, each with its animation group.
fn groups() -> &'static [Option<Group>; 2] {
    static G: OnceLock<[Option<Group>; 2]> = OnceLock::new();
    G.get_or_init(|| {
        [
            group(
                include_str!("../assets/cobblemon/bedrock/poke_balls/models/poke_ball.geo.json"),
                include_str!("../assets/cobblemon/bedrock/poke_balls/animations/poke_ball.animation.json"),
                "poke_ball",
            ),
            group(
                include_str!("../assets/cobblemon/bedrock/poke_balls/models/ancient_poke_ball.geo.json"),
                include_str!("../assets/cobblemon/bedrock/poke_balls/animations/ancient_poke_ball.animation.json"),
                "ancient_poke_ball",
            ),
        ]
    })
}

/// One per ball kind.
pub struct Ball {
    pub name: &'static str,
}

impl EntityRenderer for Ball {
    fn submit(&self, e: &EntityRenderState, draw: &mut dyn BlockEntityDrawContext) -> Result<(), String> {
        let Some(g) = &groups()[self.name.starts_with("ancient_") as usize] else { return Err("poke ball model failed to load".into()) };
        let mut m = g.model.lock().map_err(|_| "poke ball model lock poisoned")?;
        m.reset_all_poses();
        let mut yaw = e.yaw;
        let mut beam = None;
        {
            let mut all = PLAYING.lock().unwrap();
            match all.get_or_insert_default().get_mut(&e.id) {
                // PokeBallModel's "flying" pose.
                None => if let Some(a) = g.anims.get("throw") { a.apply(&mut m, &g.paths, e.age as f64 / 20.0, 1.0) },
                Some(p) => {
                    let start = *p.start.get_or_insert(e.age);
                    let t = (e.age - start) as f64 / 20.0;
                    // The pose under the one-shot animation: open after "open", else shut (PokeBallModel's poses).
                    let idle = if p.anim == "open" { "open_idle" } else { "shut_idle" };
                    if let Some(a) = g.anims.get(idle) {
                        a.apply(&mut m, &g.paths, t, 1.0);
                    }
                    if let Some(a) = g.anims.get(&p.anim).filter(|a| a.looping || t < a.length) {
                        a.apply(&mut m, &g.paths, t, 1.0);
                    }
                    yaw = p.yaw.unwrap_or(yaw);
                    if let Some((to, start)) = &mut p.beam {
                        beam = Some((*to, (e.age - *start.get_or_insert(e.age)) / 20.0));
                    }
                }
            }
        }
        if let Some((to, secs)) = beam {
            // The `beam` locator's transformPosition(0, 0.2, 0.45), through PokeBallRenderer's transforms below.
            let src = crate::particles::locator_point(&m, yaw, [0.7, -0.7, -0.7], [0.0, -1.5, 0.0], "beam", [0.0, 0.2, 0.45]);
            draw_beam(draw, src.unwrap_or([0.0, 0.15, 0.0]), to, secs);
        }
        let texture = format!("cobblemon:entity/poke_balls/{}", self.name);
        draw.push();
        // PokeBallRenderer: turn by the yaw, scale(0.7, -0.7, -0.7); the model's origin sits 24 texels down.
        draw.rotate_about([0.0, 1.0, 0.0], yaw, [0.0; 3]);
        draw.scale([0.7, -0.7, -0.7]);
        draw.translate([0.0, -1.5, 0.0]);
        let ok = draw.model_part(&m, &texture, 0xFFFFFF);
        draw.pop();
        if ok { Ok(()) } else { Err(format!("unknown sprite {texture}")) }
    }
}

/// PokemonClientDelegate: the beam reaches out over BEAM_EXTEND_TIME, holds while the Pokémon shrinks for
/// BEAM_SHRINK_TIME, then pulls back over BEAM_EXTEND_TIME.
const BEAM_EXTEND: f32 = 0.2;
const BEAM_SHRINK: f32 = 0.4;

fn beam_ratio(s: f32) -> f32 {
    if s < BEAM_EXTEND {
        s / BEAM_EXTEND
    } else if s > BEAM_EXTEND + BEAM_SHRINK {
        1.0 - ((s - BEAM_EXTEND - BEAM_SHRINK) / BEAM_EXTEND).min(1.0)
    } else {
        1.0
    }
}

/// PokemonRenderer.renderBeam + renderBeaconBeam: a turning square beam of phase_beam, radius 0.03, in
/// recallBeamColour (1, 0.1, 0.1), full bright, growing from `source` to `to` (the Pokémon's middle).
/// RenderHelper.renderQuad uses a fixed unit UV square for both layers.
pub(crate) fn draw_beam(draw: &mut dyn BlockEntityDrawContext, source: [f32; 3], to: [f32; 3], secs: f32) {
    let ratio = beam_ratio(secs);
    if ratio <= 0.0 {
        return;
    }
    let d = [to[0] - source[0], to[1] - source[1], to[2] - source[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 1e-3 || len > 20.0 {
        return;
    }
    let dir = d.map(|x| x / len);
    let h = len * ratio;
    let r = 0.03;
    draw.push();
    let light = draw.light();
    draw.set_light(crate::FULL_BRIGHT);
    draw.translate(source);
    // Turn +Y onto the beam's direction, about Y x dir.
    let axis = [dir[2], 0.0, -dir[0]];
    let al = (axis[0] * axis[0] + axis[2] * axis[2]).sqrt();
    if al > 1e-5 {
        draw.rotate_about([axis[0] / al, 0.0, axis[2] / al], dir[1].clamp(-1.0, 1.0).acos().to_degrees(), [0.0; 3]);
    } else if dir[1] < 0.0 {
        draw.rotate_about([1.0, 0.0, 0.0], 180.0, [0.0; 3]);
    }
    draw.push();
    let spin = (draw.game_time().rem_euclid(40) as f32 + draw.partial()) * 2.25 - 45.0;
    draw.rotate_about([0.0, 1.0, 0.0], spin, [0.0; 3]);
    // renderPart's four faces of the diamond (0, r), (r, 0), (-r, 0), (0, -r), each drawn from both sides.
    let (a, b, c, e) = ([0.0, r], [r, 0.0], [-r, 0.0], [0.0, -r]);
    for (p1, p2) in [(a, b), (e, c), (b, e), (c, a)] {
        for (q1, q2) in [(p1, p2), (p2, p1)] {
            let corners = [[q1[0], h, q1[1]], [q1[0], 0.0, q1[1]], [q2[0], 0.0, q2[1]], [q2[0], h, q2[1]]];
            draw.quad("cobblemon:entity/phase_beam", corners, [16.0, 0.0, 0.0, 16.0], 0xFF1A1A);
        }
    }
    draw.pop();
    if let Some(Some(glow)) = GLOW.get() {
        let r = 0.07;
        let points = [[-r, -r], [-r, r], [r, r], [r, -r]];
        let uv = [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
        for i in 0..4 {
            let ([x, z], [u, v]) = (points[i], points[(i + 1) % 4]);
            // entity_translucent is two-sided. Submitting the reverse face
            // as well would blend the same texels twice.
            draw.textured_quad(*glow, [[x, h, z], [x, 0.0, z], [u, 0.0, v], [u, h, v]], uv, 0xFF1A1A);
        }
    }
    draw.set_light(light);
    draw.pop();
}

#[test]
fn recall_glow_keeps_phase_beam_texels() {
    let pixels = glow_pixels();
    let mut counts = [0; 4];
    for p in pixels.chunks_exact(4) {
        assert_eq!(p, &[p[0], p[0], p[0], 92]);
        counts[[202, 211, 223, 233].iter().position(|&v| v == p[0]).unwrap()] += 1;
    }
    assert_eq!(counts, [15, 49, 140, 52]);
}

#[cfg(test)]
#[test]
fn ball_data() {
    assert_eq!(throw_power("cobblemon:ancient_jet_ball"), 2.5);
    assert_eq!(throw_power("cobblemon:ancient_gigaton_ball"), 0.75);
    assert_eq!(throw_power("cobblemon:dusk_ball"), 1.25);
    assert!(ULTRA_BEASTS.contains(&"nihilego") && !ULTRA_BEASTS.contains(&"pikachu"));
    for (s, r) in [(0.1, 0.5), (0.4, 1.0), (0.7, 0.5), (2.0, 0.0)] {
        assert!((beam_ratio(s) - r).abs() < 1e-4, "{s}");
    }
    let mut p = Pokemon::new("pidgey", 5).unwrap();
    p.friendship = 70;
    set_caught_ball(&mut p, "cobblemon:luxury_ball");
    earned_friendship(&mut p, 69);
    assert_eq!(p.friendship, 71);
    capture_effects(&mut p, "cobblemon:friend_ball");
    assert_eq!(p.friendship, 150);
}

#[cfg(test)]
#[test]
fn models_load() {
    let [a, b] = groups();
    for g in [a, b] {
        let g = g.as_ref().expect("ball model");
        for name in ["throw", "open", "open_idle", "shut_idle", "bounce", "bob1", "capture", "break"] {
            assert!(g.anims.contains_key(name), "{name}");
        }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("ball::PLAYING", PLAYING.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
