//! SendOutPokemonHandler: the send key aims the selected party Pokémon's ball (raycastSafeSendout, 12 blocks, 5 down);
//! the ball flies there and the Pokémon appears facing its trainer, tame to its player (the wolf template's `Owner`). The key at one's own sent-out Pokémon recalls it.
//! Battles send out at ActiveBattlePokemon.getSendOutPosition (`send_out_at`), and a recall plays the red recall beam
//! (PokemonEntity.recallWithAnimation, beamMode 3) before the entity goes.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    ClipBlock, ClipFluid, Compound, EntityRef, IPayloadContext, IPayloadHandler, Identifier, LevelRef, PayloadBytes, PayloadHandleError,
    PayloadId, ServerHost, SpawnReason, Tag,
};

/// On every sent-out Pokémon entity; wild battles and captures leave these alone.
pub const OUT_TAG: &str = "cobblemon_out";
/// On the thrown send-out ball, so Poké Ball capture code can tell it from a capture throw.
pub const BALL_TAG: &str = "cobblemon_sendout";
/// An evolution's respawn: no ball flight to wait for.
const MAX_FLIGHT: u32 = 20;
/// SendOutPokemonHandler.THROW_DURATION: a battle send-out's ball flight.
pub const THROW_TICKS: u32 = 10;
/// SendOutPokemonHandler.SEND_OUT_DURATION (1.5 s): how long a recall's beam plays before the entity goes.
const RECALL_TICKS: u32 = 30;
/// S→C `<entity id> <dx> <dy> <dz> <h> [owner id]`: entity starts its recall beam toward its owner (the offset from
/// its feet), its middle `h` blocks above its feet; the client follows the owner when it tracks them.
pub const RECALL: &str = "cobblemon:recall_beam";

struct Out {
    player: u128,
    uuid: String,
    species: String,
    ball: Option<u32>,
    entity: Option<u32>,
    last: [f64; 3],
    level: LevelRef,
    ticks: u32,
    /// A battle send-out: the point the Pokémon turns to face once out (sendOutWithAnimation's battle yaw).
    face: Option<[f64; 3]>,
    /// A level-adjusted battle's copy, shown in place of the party Pokémon (BattlePokemon.effectedPokemon).
    copy: Option<Box<super::Pokemon>>,
}

static OUT: Mutex<Vec<Out>> = Mutex::new(vec![]);
/// Entities playing their recall: (entity, ticks left).
static RECALLING: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);
/// Balls thrown by `throw_ball` that are still flying (an NPC's send-out has no `Out` entry).
static THROWN: Mutex<Vec<u32>> = Mutex::new(vec![]);

/// The party Pokémon (uuids) this player has out or on their way out.
pub fn out_uuids(player: u128) -> Vec<String> {
    OUT.lock().unwrap().iter().filter(|o| o.player == player).map(|o| o.uuid.clone()).collect()
}

/// A send-out ball still in flight (the tag alone can miss an impact in the throw's own tick).
pub fn is_ball(entity: u32) -> bool {
    OUT.lock().unwrap().iter().any(|o| o.ball == Some(entity)) || THROWN.lock().unwrap().contains(&entity)
}

/// The party uuid of a sent-out entity, when it is this player's.
pub fn owner_of(player: u128, entity: u32) -> Option<String> {
    OUT.lock().unwrap().iter().find(|o| o.player == player && o.entity == Some(entity)).map(|o| o.uuid.clone())
}

/// The entity of this player's sent-out party Pokémon `uuid`.
pub fn entity_of(player: u128, uuid: &str) -> Option<u32> { OUT.lock().unwrap().iter().find(|o| o.player == player && o.uuid == uuid).and_then(|o| o.entity) }

/// The player and party uuid of a sent-out entity.
pub fn owner_by_entity(entity: u32) -> Option<(u128, String)> {
    OUT.lock().unwrap().iter().find(|o| o.entity == Some(entity)).map(|o| (o.player, o.uuid.clone()))
}

/// A sent-out Pokémon that changed species (evolution): its entity goes and the next tick summons the new one there.
pub fn respawn(host: &mut dyn ServerHost, player: u128, uuid: &str, species: &str) {
    let old = {
        let mut out = OUT.lock().unwrap();
        let Some(o) = out.iter_mut().find(|o| o.player == player && o.uuid == uuid) else { return };
        o.species = species.into();
        o.ball = None;
        o.ticks = MAX_FLIGHT;
        o.entity.take()
    };
    let Some(e) = old.and_then(|id| host.entity(id)) else { return };
    if let Some(p) = e.position(&*host) {
        if let Some(o) = OUT.lock().unwrap().iter_mut().find(|o| o.player == player && o.uuid == uuid) {
            o.last = p;
        }
    }
    e.discard(host);
}

fn sync(host: &mut dyn ServerHost, player: u128) {
    let party = super::load(host, player);
    super::sync(host, player, &party);
}

/// The send key at nothing: sends the slot's Pokémon out, or recalls it when it already is.
pub fn toggle(host: &mut dyn ServerHost, player: u128, slot: usize) {
    let Some(mon) = super::load(host, player).into_iter().nth(slot) else { return };
    if out_uuids(player).contains(&mon.uuid) {
        return recall(host, player, &mon.uuid);
    }
    if mon.hp == 0 {
        return; // fainted Pokémon can't be sent out
    }
    let Some(p) = host.player(player) else { return };
    let (Some(level), Some(eye), Some(rot)) = (p.entity().level(&*host), p.entity().eye_position(&*host), p.entity().rotation(&*host)) else { return };
    let probe = LevelProbe { host: &*host, level, fire_immune: fire_immune(&mon) };
    let form = crate::aspects::form(&mon.species, &mon.aspects).map_or([1.0, 1.0], |f| [(f.hitbox[0] * f.base_scale) as f64, (f.hitbox[1] * f.base_scale) as f64]);
    let Some(pos) = raycast_safe_sendout(&probe, eye, rot, form, 12.0, 5.0) else { return };
    send_out_mon(host, player, mon, pos, None, false);
}

/// Pokemon.isFireImmune: Fire types and lava swimmers.
// shortcut: behaviour.fireImmune isn't in the converted behaviour data; no species sets it without being Fire-type or a lava swimmer today.
fn fire_immune(mon: &super::Pokemon) -> bool {
    mon.data().is_some_and(|d| d.types.iter().any(|t| t == "fire")) || crate::ai::species_flag(&mon.species, "sl")
}

/// The block reads raycastSafeSendout needs.
trait Probe {
    fn id(&self, p: [i32; 3]) -> String;
    /// BlockState.isSolid (the legacy solid flag: a collision shape near a full block).
    fn solid(&self, p: [i32; 3]) -> bool;
    fn fire_immune(&self) -> bool;
    /// An OUTLINE ray without fluids: (hit block, face entered, hit point), None for a miss.
    fn clip(&self, from: [f64; 3], to: [f64; 3]) -> Option<([i32; 3], mod_api::BlockFace, [f64; 3])>;
}

struct LevelProbe<'a> {
    host: &'a dyn ServerHost,
    level: LevelRef,
    fire_immune: bool,
}

impl Probe for LevelProbe<'_> {
    fn id(&self, p: [i32; 3]) -> String {
        let s = self.level.block_state(self.host, p).and_then(|s| self.host.block_state_string(s)).unwrap_or_default();
        s.split('[').next().unwrap_or_default().to_string()
    }
    fn solid(&self, p: [i32; 3]) -> bool {
        let c = p.map(|v| v as f64);
        let Some(boxes) = self.level.collision_boxes(self.host, [c[0], c[1], c[2], c[0] + 1.0, c[1] + 1.0, c[2] + 1.0]) else { return false };
        if boxes.is_empty() {
            return false;
        }
        // BlockBehaviour.calculateSolid: the shape's bounds average at least 0.7291666 or it is a full block high.
        let lo = (0..3).map(|i| boxes.iter().map(|b| b[i]).fold(f64::MAX, f64::min)).collect::<Vec<_>>();
        let hi = (0..3).map(|i| boxes.iter().map(|b| b[i + 3]).fold(f64::MIN, f64::max)).collect::<Vec<_>>();
        let size = (0..3).map(|i| (hi[i].min(c[i] + 1.0) - lo[i].max(c[i])).max(0.0)).collect::<Vec<_>>();
        (size[0] + size[1] + size[2]) / 3.0 >= 0.7291666666666666 || size[1] >= 1.0
    }
    fn fire_immune(&self) -> bool {
        self.fire_immune
    }
    fn clip(&self, from: [f64; 3], to: [f64; 3]) -> Option<([i32; 3], mod_api::BlockFace, [f64; 3])> {
        self.level.clip(self.host, from, to, ClipBlock::Outline, ClipFluid::None).filter(|h| !h.miss).map(|h| (h.block, h.face, h.location))
    }
}

fn is_air(id: &str) -> bool {
    matches!(id, "" | "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

fn floor3(v: [f64; 3]) -> [i32; 3] {
    v.map(|x| x.floor() as i32)
}

/// Pokemon.isPositionSafe: the block it stands on and the one it stands in hold no bush, cactus or wither rose,
/// nor fire, magma, a campfire or lava unless it is fire immune.
fn position_safe(w: &dyn Probe, p1: [i32; 3]) -> bool {
    let p2 = if w.solid(p1) { [p1[0], p1[1] + 1, p1[2]] } else { [p1[0], p1[1] - 1, p1[2]] };
    [p1, p2].iter().all(|&p| {
        let id = w.id(p);
        let hurts = matches!(id.as_str(), "minecraft:sweet_berry_bush" | "minecraft:cactus" | "minecraft:wither_rose");
        let burns = matches!(id.as_str(), "minecraft:fire" | "minecraft:magma_block" | "minecraft:campfire" | "minecraft:soul_campfire" | "minecraft:lava");
        !hurts && (w.fire_immune() || !burns)
    })
}

/// Vec3.traceDownwards (0.5 steps): the first non-air block below `start` within `max`, with the point it was met.
fn trace_down(w: &dyn Probe, start: [f64; 3], max: f64) -> Option<([f64; 3], [i32; 3])> {
    let mut last = floor3(start);
    let mut step = 0.5;
    while step <= max {
        let at = [start[0], start[1] - step, start[2]];
        step += 0.5;
        let b = floor3(at);
        if b == last {
            continue;
        }
        last = b;
        if !is_air(&w.id(b)) {
            return Some((at, b));
        }
    }
    None
}

/// ServerPlayer.raycastSafeSendout: where a send-out from `eye` looking `rot` (yaw, pitch) lands, for a Pokémon of
/// `size` (hitbox width and height times baseScale); None when there is no safe spot.
// shortcut: engine-blocked: the ray passes through fluids (ClipFluid has no ANY mode), so aiming at water lands on its bed.
fn raycast_safe_sendout(w: &dyn Probe, eye: [f64; 3], rot: [f32; 2], size: [f64; 2], max: f64, drop: f64) -> Option<[f64; 3]> {
    use mod_api::BlockFace;
    let (f, g) = (rot[1], rot[0]);
    let rad = 0.017453292f32;
    let h = (-g * rad - std::f32::consts::PI).cos();
    let i = (-g * rad - std::f32::consts::PI).sin();
    let j = -(-f * rad).cos();
    let k = (-f * rad).sin();
    let dir = [(i * j) as f64, k as f64, (h * j) as f64];
    let end = add(eye, mul(dir, max));
    let Some((block, face, at)) = w.clip(eye, end) else {
        // Aimed at nothing in range: the safe block under the aim with the least fall.
        let min_drop = 2.5f64.min(max);
        let (mut step, mut step_drop, mut smallest, mut fall) = (min_drop, min_drop, drop, None);
        while step <= max {
            let pos = add(eye, mul(dir, step));
            if min_drop != max {
                step_drop = (step - min_drop) / (max - min_drop) * drop;
            }
            if let Some((loc, b)) = trace_down(w, pos, step_drop as f32 as f64) {
                if position_safe(w, b) && pos[1] - loc[1] < smallest {
                    smallest = pos[1] - loc[1];
                    fall = Some(b);
                }
            }
            step += 0.05;
        }
        return fall.map(|b| [b[0] as f64 + 0.5, b[1] as f64 + 1.5, b[2] as f64 + 0.5]);
    };
    match face {
        BlockFace::Up => {
            let above = [block[0], block[1] + 1, block[2]];
            (!w.solid(above) && position_safe(w, block)).then(|| [at[0], above[1] as f64, at[2]])
        }
        _ => {
            // The side or bottom of a block: in front of / below it.
            let (n, d) = match face {
                BlockFace::Down => ([0.0, -1.0, 0.0], size[1]),
                BlockFace::North => ([0.0, 0.0, -1.0], size[0]),
                BlockFace::South => ([0.0, 0.0, 1.0], size[0]),
                BlockFace::West => ([-1.0, 0.0, 0.0], size[0]),
                _ => ([1.0, 0.0, 0.0], size[0]),
            };
            let (loc, b) = trace_down(w, add(at, mul(n, 0.125 + d * 0.5)), drop)?;
            position_safe(w, b).then(|| [loc[0], b[1] as f64 + 1.0, loc[2]])
        }
    }
}

/// Pokemon.sendOutWithAnimation from a battle: party Pokémon `uuid` appears at `pos` (getSendOutPosition), turned
/// toward `face`. Nothing when it is out already or fainted.
pub fn send_out_at(host: &mut dyn ServerHost, player: u128, uuid: &str, pos: [f64; 3], face: Option<[f64; 3]>) {
    let Some(mon) = super::load(host, player).into_iter().find(|m| m.uuid == uuid) else { return };
    send_out_mon(host, player, mon, pos, face, false);
}

/// send_out_at for a level-adjusted battle: the battle's copy `mon` (same uuid as the party Pokémon) is the one out.
pub fn send_out_copy(host: &mut dyn ServerHost, player: u128, mon: &super::Pokemon, pos: [f64; 3], face: Option<[f64; 3]>) {
    send_out_mon(host, player, mon.clone(), pos, face, true);
}

/// The ball flies from the owner's hand to `pos` over THROW_DURATION (the client's beamMode 1 ball, here a thrown
/// ball entity aimed there) and the Pokémon appears where it was aimed.
fn send_out_mon(host: &mut dyn ServerHost, player: u128, mon: super::Pokemon, pos: [f64; 3], face: Option<[f64; 3]>, copy: bool) {
    if mon.hp == 0 || out_uuids(player).contains(&mon.uuid) {
        return;
    }
    let Some(p) = host.player(player) else { return };
    let Some(level) = p.entity().level(&*host) else { return };
    let ball = throw_ball(host, p.entity(), mon.ball_name(), pos);
    let copy = copy.then(|| Box::new(mon.clone()));
    OUT.lock().unwrap().push(Out { player, uuid: mon.uuid, species: mon.species, ball, entity: None, last: pos, level, ticks: 0, face, copy });
    crate::shoulder::recheck();
    sync(host, player);
}

/// sendOutWithAnimation's ball: the throw sound, then `ball_name`'s ball flies from `thrower`'s hand to `pos` over
/// THROW_TICKS. The caller discards it when the Pokémon appears.
pub fn throw_ball(host: &mut dyn ServerHost, thrower: EntityRef, ball_name: &str, pos: [f64; 3]) -> Option<u32> {
    thrower.play_sound(host, "cobblemon:poke_ball.throw", 0.6, 1.0);
    let living = host.living(thrower)?;
    let id = Identifier::parse(&format!("cobblemon:{ball_name}")).ok()?;
    let stack = mod_api::ItemStack::of(host.item_key(&id)?);
    let kind = Identifier::parse(&format!("cobblemon:thrown_{ball_name}")).ok()?;
    let ball = host.spawn_projectile_from_rotation(living, &kind, &stack, 0.0, 0.0, 0.0)?.entity();
    THROWN.lock().unwrap().push(ball.id());
    ball.add_tag(host, BALL_TAG);
    ball.set_no_gravity(host, true);
    let from = ball.position(&*host)?;
    ball.set_velocity(host, mul(sub(add(pos, [0.0, 0.5, 0.0]), from), 1.0 / THROW_TICKS as f64));
    Some(ball.id())
}

/// The singles/doubles/triples layout of ActiveBattlePokemon.getSendOutPosition, before its wall check.
pub struct SendOutSpot {
    /// The initial position of this side's actor (the average of several).
    pub actor: [f64; 3],
    /// The opposing side's.
    pub foe: [f64; 3],
    /// This Pokémon's hitbox width times its baseScale.
    pub width: f64,
    /// The opposing active Pokémon's (singles), None when there is none yet.
    pub foe_width: Option<f64>,
    /// battleType.pokemonPerSide.
    pub per_side: usize,
    /// The slot letter of the pnx (`p1a` → 'a').
    pub letter: char,
    /// battle.isPvW.
    pub pvw: bool,
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul(a: [f64; 3], k: f64) -> [f64; 3] {
    a.map(|x| x * k)
}

fn len(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// getSendOutPosition's arithmetic: (the spot, the fallback without the sideways step).
pub fn send_out_math(s: &SendOutSpot) -> ([f64; 3], [f64; 3]) {
    let mut offset = sub(s.foe, s.actor);
    let mut result = s.actor;
    // Leave a constant to allow double/triples alignment to be consistent.
    let width_sum = if s.per_side == 1 { (s.width + s.foe_width.unwrap_or(s.width)) / 2.0 } else { 4.0 };
    let min_distance = 4.0 + width_sum;
    let d = len(offset);
    if d < min_distance && d > 0.0 {
        let temp = mul(offset, min_distance / d);
        result = sub(s.actor, sub(temp, offset));
        offset = temp;
    }
    // Vec3(x, 0, z).normalize().cross(UP) = (-z, 0, x) / |(x, z)|.
    let flat = (offset[0] * offset[0] + offset[2] * offset[2]).sqrt();
    let mut orth = if flat < 1.0e-4 { [0.0; 3] } else { [-offset[2] / flat, 0.0, offset[0] / flat] };
    match s.per_side {
        1 => {
            result = add(result, mul(offset, if s.pvw { 0.4 } else { 0.3 }));
            orth = mul(orth, -0.3 - s.width);
        }
        2 => {
            let b = if s.letter == 'a' { mul(orth, -1.0) } else { orth };
            result = add(result, mul(offset, 0.33));
            orth = mul(b, 2.5);
        }
        3 => match s.letter {
            'a' => {
                orth = mul(orth, -3.5);
                result = add(result, mul(offset, 0.15));
            }
            'b' => {
                orth = [0.0; 3];
                result = add(result, mul(offset, 0.3));
            }
            'c' => {
                orth = mul(orth, 3.5);
                result = add(result, mul(offset, 0.15));
            }
            _ => {}
        },
        _ => {}
    }
    (add(result, orth), result)
}

/// ActiveBattlePokemon.getSendOutPosition with its wall check: one ray at eye height from the actor's start toward
/// the spot; a wall close to the actor falls back to the line between the actors, a farther one stops the spot there.
pub fn send_out_position(host: &dyn ServerHost, actor: EntityRef, s: &SendOutSpot) -> [f64; 3] {
    let (result, fallback) = send_out_math(s);
    let (Some(level), Some(eye), Some(now)) = (actor.level(host), actor.eye_height(host), actor.position(host)) else { return result };
    let from = add(s.actor, [0.0, eye, 0.0]);
    let to = [result[0], now[1] + eye, result[2]];
    match level.clip(host, from, to, ClipBlock::Outline, ClipFluid::None) {
        Some(hit) if !hit.miss => {
            let d2 = len(sub(hit.location, s.actor)).powi(2);
            if d2 < s.width { fallback } else { [hit.location[0], result[1], hit.location[2]] }
        }
        _ => result,
    }
}

/// A party Pokémon's hitbox width times its baseScale (form.hitbox.width * form.baseScale).
pub fn width(p: &super::Pokemon) -> f64 {
    crate::aspects::form(&p.species, &p.aspects).map_or(0.0, |f| (f.hitbox[0] * f.base_scale) as f64)
}

/// PokemonEntity.recallWithAnimation: the recall sound, the red beam toward the owner while the Pokémon shrinks
/// into it, then the entity goes (SEND_OUT_DURATION later). The party Pokémon is back at once.
pub fn recall(host: &mut dyn ServerHost, player: u128, uuid: &str) {
    let gone: Vec<Out> = {
        let mut out = OUT.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *out).into_iter().partition(|o| o.player == player && o.uuid == uuid);
        *out = keep;
        gone
    };
    for o in gone {
        if let Some(e) = o.ball.and_then(|id| host.entity(id)) {
            e.discard(host);
        }
        let Some(e) = o.entity.and_then(|id| host.entity(id)) else { continue };
        let owner = host.player(player).map(|p| p.entity());
        recall_entity(host, e, owner);
    }
    sync(host, player);
}

/// recallWithAnimation on any battle entity: the recall sound, then it floats intangible while the red beam runs to
/// `owner`'s hand (PokemonRenderer.renderBeam: eye - 0.4 up, 0.3 to the side of the look) and it goes RECALL_TICKS
/// later.
pub fn recall_entity(host: &mut dyn ServerHost, e: EntityRef, owner: Option<EntityRef>) {
    e.play_sound(host, "cobblemon:poke_ball.recall", 0.6, 1.0);
    let (Some(pos), Some(bb)) = (e.position(&*host), e.bounding_box(&*host)) else {
        e.discard(host);
        return;
    };
    // Intangible during the recall: it stops, floats and can't be hurt.
    if let Some(mob) = host.mob(e) {
        mob.set_no_ai(host, true);
    }
    e.set_no_gravity(host, true);
    e.set_no_physics(host, true);
    e.set_invulnerable(host, true);
    e.set_velocity(host, [0.0; 3]);
    let src = owner.and_then(|o| {
        let (eye, rot) = (o.eye_position(&*host)?, o.rotation(&*host)?);
        let yaw = (rot[0] as f64).to_radians();
        Some([eye[0] - 0.3 * yaw.cos(), eye[1] - 0.4, eye[2] - 0.3 * yaw.sin()])
    });
    if let Some(src) = src {
        let h = (bb[1][1] - bb[0][1]) / 2.0;
        let o = owner.map_or(String::new(), |o| format!(" {}", o.id()));
        let msg = format!("{} {} {} {} {h}{o}", e.id(), src[0] - pos[0], src[1] - pos[1], src[2] - pos[2]);
        for p in host.players().server_players() {
            let _ = p.send_payload(host, &PayloadId(RECALL.into()), PayloadBytes(msg.clone().into_bytes()));
        }
    }
    RECALLING.lock().unwrap().push((e.id(), RECALL_TICKS));
}

/// The party Pokémon goes back with no animation (logout).
fn recall_now(host: &mut dyn ServerHost, player: u128, uuid: &str) {
    let gone: Vec<Out> = {
        let mut out = OUT.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *out).into_iter().partition(|o| o.player == player && o.uuid == uuid);
        *out = keep;
        gone
    };
    for o in gone {
        if let Some(e) = o.entity.and_then(|id| host.entity(id)) {
            e.play_sound(host, "cobblemon:poke_ball.recall", 0.6, 1.0);
        }
        for id in [o.ball, o.entity].into_iter().flatten() {
            if let Some(e) = host.entity(id) {
                e.discard(host);
            }
        }
    }
    sync(host, player);
}

/// At logout (and when the party is reset): everything out goes back at once.
pub fn recall_all(host: &mut dyn ServerHost, player: u128) {
    for uuid in out_uuids(player) {
        recall_now(host, player, &uuid);
    }
}

/// Every server tick: landed (or long-flying) balls become the Pokémon; entities that died leave the list.
pub fn tick(host: &mut dyn ServerHost) {
    let mut done = vec![];
    RECALLING.lock().unwrap().retain_mut(|(id, t)| {
        *t = t.saturating_sub(1);
        if *t == 0 {
            done.push(*id);
        }
        *t > 0
    });
    for id in done {
        if let Some(e) = host.entity(id) {
            e.discard(host);
        }
    }
    THROWN.lock().unwrap().retain(|id| host.entity(*id).is_some_and(|e| e.position(&*host).is_some()));
    let mut out = std::mem::take(&mut *OUT.lock().unwrap());
    let mut changed = vec![];
    out.retain_mut(|o| {
        if let Some(id) = o.entity {
            let alive = host.entity(id).is_some_and(|e| e.position(&*host).is_some());
            if !alive {
                changed.push(o.player);
            }
            return alive;
        }
        o.ticks += 1;
        let ball = o.ball.and_then(|id| host.entity(id)).and_then(|e| e.position(&*host).map(|p| (e, p)));
        if let Some((e, _)) = ball {
            if o.ticks < THROW_TICKS {
                return true;
            }
            e.discard(host);
        }
        o.entity = summon(host, o);
        if o.entity.is_none() {
            changed.push(o.player);
        }
        o.entity.is_some()
    });
    OUT.lock().unwrap().append(&mut out);
    for p in changed {
        sync(host, p);
    }
}

fn summon(host: &mut dyn ServerHost, o: &Out) -> Option<u32> {
    let mut nbt = Compound::new();
    // UUIDUtil's int-array form, most significant int first.
    let owner = host.player(o.player).map(|_| o.player)?;
    nbt.insert("Owner".into(), Tag::IntArray((0..4).map(|i| (owner >> (96 - 32 * i)) as u32 as i32).collect()));
    nbt.insert("Tags".into(), Tag::List(vec![Tag::String(OUT_TAG.into())]));
    // host.summon answers None from a server tick; spawn_mob works there, and the NBT merges after.
    let e = o.level.spawn_mob(host, &format!("cobblemon:{}", o.species), o.last, SpawnReason::MobSummoned)?;
    e.merge_nbt(host, nbt);
    crate::safe_pos::place(host, e, o.last);
    // Owned Pokémon never pick fights: the wolf's target goals (owner-hurt, hurt-by, wild prey) go; follow-owner stays.
    if let Some(mob) = host.mob(e) {
        for g in mob.target_goals(&*host).unwrap_or_default() {
            mob.remove_target_goal(host, g.id);
        }
    }
    let party = super::load(host, o.player);
    let (shiny, ball) = o.copy.as_deref().or_else(|| party.iter().find(|p| p.uuid == o.uuid)).map_or((None, "poke_ball".to_string()), |p| {
        crate::render::publish(host, e.id(), p, true);
        (Some(p.shiny), p.ball_name().to_string())
    });
    // sendOutWithAnimation in a battle: face the opposing side, battleYaw = atan2(z, x) - 90.
    // Outside a battle it faces the trainer: atan2(z, x) + 102.5 of the owner-to-spot line.
    let yaw = match o.face {
        Some(f) => Some(sub(f, o.last)).filter(|d| d[0] != 0.0 || d[2] != 0.0).map(|d| d[2].atan2(d[0]).to_degrees() - 90.0),
        None => host.player(o.player).and_then(|p| p.entity().position(&*host)).map(|at| sub(o.last, at)).map(|d| d[2].atan2(d[0]).to_degrees() + 102.5),
    };
    if let Some(y) = yaw.filter(|y| y.is_finite()) {
        e.set_rotation(host, y as f32, 0.0);
    }
    crate::particles::send_out(host, e.id(), &ball, false, shiny == Some(true));
    crate::ai::sent_out(e.id(), o.player);
    let sound = if shiny == Some(true) { "cobblemon:poke_ball.shiny_send_out" } else { "cobblemon:poke_ball.send_out" };
    e.play_sound(host, sound, 0.6, 1.0);
    Some(e.id())
}

/// Client: a recall beam in progress (the owner offset and middle height from `RECALL`, the age at its first frame).
struct Beam {
    to: [f32; 3],
    owner: Option<u32>,
    h: f32,
    start: Option<f32>,
}

static BEAMS: Mutex<Option<HashMap<u32, Beam>>> = Mutex::new(None);

/// PokemonClientDelegate's BEAM_EXTEND_TIME and BEAM_SHRINK_TIME.
const BEAM_EXTEND: f32 = 0.2;
const BEAM_SHRINK: f32 = 0.4;

pub struct RecallHandler;

impl IPayloadHandler for RecallHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let text = String::from_utf8_lossy(&payload.0);
        let w: Vec<&str> = text.split(' ').collect();
        let v: Vec<f32> = w.iter().skip(1).take(4).filter_map(|x| x.parse().ok()).collect();
        let (Some(Ok(id)), &[x, y, z, h]) = (w.first().map(|s| s.parse::<u32>()), &v[..]) else { return Ok(()) };
        let owner = w.get(5).and_then(|s| s.parse().ok());
        let mut all = BEAMS.lock().unwrap();
        let all = all.get_or_insert_default();
        // shortcut: entries of gone entities are only dropped in bulk or when stale; fine at this size.
        if all.len() > 64 {
            all.clear();
        }
        all.insert(id, Beam { to: [x, y, z], owner, start: None, h });
        Ok(())
    }
}

/// renderBeam's player source each tick: the owner's eye - 0.4 up and 0.3 to the side of their look, from the
/// Pokémon's feet (kept where it was when either isn't tracked).
pub fn client_tick(host: &mut dyn mod_api::ClientHost) {
    let mut all = BEAMS.lock().unwrap();
    for (id, b) in all.iter_mut().flatten() {
        let Some(o) = b.owner.and_then(|o| host.entity(o)) else { continue };
        let (Some(eye), Some(rot), Some(pos)) = (o.eye_position(&*host), o.rotation(&*host), host.entity(*id).and_then(|e| e.position(&*host))) else { continue };
        let yaw = (rot[0] as f64).to_radians();
        let src = [eye[0] - 0.3 * yaw.cos(), eye[1] - 0.4, eye[2] - 0.3 * yaw.sin()];
        b.to = [0, 1, 2].map(|i| (src[i] - pos[i]) as f32);
    }
}

/// PokemonRenderer during a recall (beamMode 3, called with the entity's frame before its model is drawn): the red
/// beam from the Pokémon's middle to its owner, and the model's scale and tint: after BEAM_EXTEND_TIME the
/// Pokémon shrinks to nothing over BEAM_SHRINK_TIME while its green and blue fade to 0.4.
pub fn recall_frame(e: &mod_api::EntityRenderState, draw: &mut dyn mod_api::BlockEntityDrawContext, scale: f32, tint: u32) -> (f32, u32) {
    let mut all = BEAMS.lock().unwrap();
    let all = all.get_or_insert_default();
    let Some(b) = all.get_mut(&e.id) else { return (scale, tint) };
    let s = (e.age - *b.start.get_or_insert(e.age)) / 20.0;
    if !(0.0..=3.0).contains(&s) {
        all.remove(&e.id);
        return (scale, tint);
    }
    let value = if s > BEAM_EXTEND { (s - BEAM_EXTEND) / BEAM_SHRINK } else { 0.0 };
    let shrink = 1.0 - value.min(1.0);
    // renderBeam: pokemonPosition = position + bbHeight / 2 * activeSendoutScale.
    let mid = b.h * shrink;
    crate::ball::draw_beam(draw, b.to, [0.0, mid, 0.0], s);
    let colour = 1.0 - value.min(0.6);
    let fade = |sh: u32| ((((tint >> sh) & 0xFF) as f32 * colour) as u32) << sh;
    (scale * shrink, (tint & 0xFF_0000) | fade(8) | fade(0))
}

#[cfg(test)]
#[test]
fn send_out_spots_like_kotlin() {
    // Singles PvW, 10 blocks apart along +x: 0.4 of the way, stepped sideways by 0.3 + width.
    let s = SendOutSpot { actor: [0.0; 3], foe: [10.0, 0.0, 0.0], width: 1.0, foe_width: Some(1.0), per_side: 1, letter: 'a', pvw: true };
    let (r, fb) = send_out_math(&s);
    assert_eq!(fb, [4.0, 0.0, 0.0]);
    assert!((r[0] - 4.0).abs() < 1e-9 && (r[2] + 1.3).abs() < 1e-9, "{r:?}");
    // Too close (2 < 4 + 1): the actor's end is pushed back until they are 5 apart.
    let s = SendOutSpot { foe: [2.0, 0.0, 0.0], pvw: false, ..s };
    let (_, fb) = send_out_math(&s);
    assert!((fb[0] - (-3.0 + 5.0 * 0.3)).abs() < 1e-9, "{fb:?}");
    // Doubles: 'a' and 'b' stand 2.5 to either side.
    let d = |letter| send_out_math(&SendOutSpot { actor: [0.0; 3], foe: [0.0, 0.0, 10.0], width: 1.0, foe_width: None, per_side: 2, letter, pvw: false }).0;
    assert!((d('a')[0] - 2.5).abs() < 1e-9 && (d('b')[0] + 2.5).abs() < 1e-9, "{:?} {:?}", d('a'), d('b'));
}

#[cfg(test)]
struct Flat;

#[cfg(test)]
impl Probe for Flat {
    // stone below y 64, a cactus at (5, 64, 0), air elsewhere
    fn id(&self, p: [i32; 3]) -> String {
        if p == [5, 64, 0] { "minecraft:cactus".into() } else if p[1] < 64 { "minecraft:stone".into() } else { "minecraft:air".into() }
    }
    fn solid(&self, p: [i32; 3]) -> bool {
        p[1] < 64
    }
    fn fire_immune(&self) -> bool {
        false
    }
    fn clip(&self, from: [f64; 3], to: [f64; 3]) -> Option<([i32; 3], mod_api::BlockFace, [f64; 3])> {
        (to[1] < 64.0 && from[1] >= 64.0).then(|| {
            let t = (from[1] - 64.0) / (from[1] - to[1]);
            let at = add(from, mul(sub(to, from), t));
            ([at[0].floor() as i32, 63, at[2].floor() as i32], mod_api::BlockFace::Up, [at[0], 64.0, at[2]])
        })
    }
}

#[cfg(test)]
#[test]
fn sendout_raycast_like_kotlin() {
    let eye = [0.5, 65.62, 0.5];
    // Looking 45 degrees down toward +z (yaw 0): lands on the floor where the ray meets it.
    let p = raycast_safe_sendout(&Flat, eye, [0.0, 45.0], [1.0, 1.0], 12.0, 5.0).unwrap();
    assert!((p[1] - 64.0).abs() < 1e-9 && (p[2] - 2.12).abs() < 1e-3 && (p[0] - 0.5).abs() < 1e-3, "{p:?}");
    // Looking level: no hit, the floor under the aim with the least drop, centred a block above it.
    let p = raycast_safe_sendout(&Flat, eye, [0.0, 0.0], [1.0, 1.0], 12.0, 5.0).unwrap();
    assert!(p[1] == 64.5 && p[0] == 0.5 && (6.0..8.0).contains(&p[2]), "{p:?}");
    // Down onto the cactus (toward -x, yaw 90): unsafe.
    assert!(raycast_safe_sendout(&Flat, [5.5, 65.62, 0.5], [90.0, 90.0], [1.0, 1.0], 12.0, 5.0).is_none());
    assert!(!position_safe(&Flat, [5, 63, 0]));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("party::sendout::OUT", OUT.lock().map_or(0, |g| g.len())));
    out.push(("party::sendout::RECALLING", RECALLING.lock().map_or(0, |g| g.len())));
    out.push(("party::sendout::THROWN", THROWN.lock().map_or(0, |g| g.len())));
    out.push(("party::sendout::BEAMS", BEAMS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
