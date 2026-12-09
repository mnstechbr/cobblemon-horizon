//! PokemonPastureBlockEntity and the pasture handlers: a pasture block opens the PC in pasture mode; a PC Pokémon put
//! out there roams around the block (tethered, `Pokemon.tetheringId`) until recalled, moved out of the PC, released or
//! the block breaks. Tethers live in `horizon-mod-data/cobblemon/pastures.json`. The PC's defend toggle
//! (PASTURE_CONFLICT, Pokemon.isPastureConflictEnabled) gives a willDefendOwner Pokémon attack_hostile_mobs.
use std::sync::Mutex;

use mod_api::{BlockFace, Compound, ConfigPath, GoalSpec, LevelRef, MobFilter, ServerHost, SpawnReason, SupportType, Tag, Text};
use serde_json::{json, Value};

use crate::party::{self, sendout::OUT_TAG, Pokemon};
use crate::pc::{self, block::PASTURE};

/// Cobblemon config defaultPasturedPokemonLimit (also PasturePermissions.maxPokemon), pastureBlockUpdateTicks,
/// pastureMaxWanderDistance and pastureMaxPerChunk.
#[allow(non_snake_case)]
pub fn LIMIT() -> usize {
    crate::config::get().defaultPasturedPokemonLimit.max(0) as usize
}
#[allow(non_snake_case)]
fn UPDATE_TICKS() -> u32 {
    crate::config::get().pastureBlockUpdateTicks.max(1) as u32
}
#[allow(non_snake_case)]
fn WANDER() -> i32 {
    crate::config::get().pastureMaxWanderDistance
}
#[allow(non_snake_case)]
fn MAX_PER_CHUNK() -> f64 {
    crate::config::get().pastureMaxPerChunk
}
/// On every pastured entity, next to `cobblemon_tether_<id>`; OUT_TAG keeps battles, captures and despawns off it.
const TAG: &str = "cobblemon_pasture";
const FILE: &str = "pastures.json";

#[derive(Clone, Debug, PartialEq)]
struct Tether {
    id: String,
    pokemon: String,
    player: u128,
    name: String,
    entity: Option<u32>,
    /// Pokemon.isPastureConflictEnabled (the PC's defend button).
    conflict: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Pasture {
    dim: String,
    pos: [i32; 3],
    tethers: Vec<Tether>,
}

#[derive(Default)]
struct State {
    loaded: bool,
    dirty: bool,
    ticks: u32,
    pastures: Vec<Pasture>,
    /// PastureLinkManager: the pasture each player opened, as (dimension, base).
    links: Vec<(u128, String, [i32; 3])>,
}

static S: Mutex<Option<State>> = Mutex::new(None);
/// Pasture bases removed since the last tick (PastureBlock.onRemove), from pc::block.
static BROKEN: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());

pub fn broken(pos: [i32; 3]) {
    BROKEN.lock().unwrap().push(pos);
}

fn to_json(ps: &[Pasture]) -> Value {
    Value::Array(ps.iter().map(|p| json!({"dim": p.dim, "pos": p.pos, "tethers": p.tethers.iter().map(|t| json!({
        "id": t.id, "pokemon": t.pokemon, "player": format!("{:032x}", t.player), "name": t.name, "conflict": t.conflict,
    })).collect::<Vec<_>>()})).collect())
}

fn from_json(v: &Value) -> Vec<Pasture> {
    v.as_array().into_iter().flatten().filter_map(|p| {
        let pos: Vec<i32> = p["pos"].as_array()?.iter().filter_map(|n| n.as_i64().map(|n| n as i32)).collect();
        Some(Pasture {
            dim: p["dim"].as_str()?.into(),
            pos: pos.try_into().ok()?,
            tethers: p["tethers"].as_array().into_iter().flatten().filter_map(|t| Some(Tether {
                id: t["id"].as_str()?.into(),
                pokemon: t["pokemon"].as_str()?.into(),
                player: u128::from_str_radix(t["player"].as_str()?, 16).ok()?,
                name: t["name"].as_str().unwrap_or("").into(),
                entity: None,
                conflict: t["conflict"].as_bool().unwrap_or(false),
            })).collect(),
        })
    }).collect()
}

fn with<R>(host: &dyn ServerHost, f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = S.lock().unwrap();
    let s = g.get_or_insert_default();
    if !s.loaded {
        s.loaded = true;
        s.pastures = ConfigPath::new(FILE).ok()
            .and_then(|p| host.world_data_files().read(&p).ok())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .map_or(vec![], |v| from_json(&v));
    }
    f(s)
}

pub fn flush(host: &dyn ServerHost) {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut().filter(|s| s.dirty) else { return };
    let Ok(p) = ConfigPath::new(FILE) else { return };
    match host.world_data_files().write(&p, to_json(&s.pastures).to_string().as_bytes()) {
        Ok(()) => s.dirty = false,
        Err(e) => eprintln!("[cobblemon] pastures not saved: {e}"),
    }
}

pub fn stop() {
    *S.lock().unwrap() = None;
}

fn dim(host: &dyn ServerHost, level: LevelRef) -> String {
    level.dimension().id(host).unwrap_or_default()
}

/// PastureBlock.useWithoutItem: link the player to the pasture and open their PC in pasture mode.
pub fn open(host: &mut dyn ServerHost, player: u128, level: LevelRef, base: [i32; 3]) -> bool {
    let d = dim(host, level);
    with(host, |s| {
        s.links.retain(|l| l.0 != player);
        s.links.push((player, d.clone(), base));
        if !s.pastures.iter().any(|p| p.dim == d && p.pos == base) {
            s.pastures.push(Pasture { dim: d, pos: base, tethers: vec![] });
        }
    });
    pc::open(host, player, Some((level, base)), None, false)
}

/// The pasture this player has open, while their PC link is still that block.
fn linked(host: &dyn ServerHost, player: u128) -> Option<(LevelRef, String, [i32; 3])> {
    let (level, pos) = pc::link(player)?;
    let d = dim(host, level);
    with(host, |s| s.links.iter().any(|l| l.0 == player && l.1 == d && l.2 == pos)).then_some((level, d, pos))
}

/// The (player, PC Pokémon uuid) a pastured entity stands for.
pub fn by_entity(entity: u32) -> Option<(u128, String)> {
    let g = S.lock().unwrap();
    let t = g.as_ref()?.pastures.iter().flat_map(|p| &p.tethers).find(|t| t.entity == Some(entity))?;
    Some((t.player, t.pokemon.clone()))
}

/// Writes `p` back over the PC Pokémon with its uuid.
pub fn save_pc(host: &dyn ServerHost, player: u128, p: &Pokemon) {
    pc::with(host, player, |pc| {
        let slot = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).find(|x| x.uuid == p.uuid);
        let found = slot.map(|x| *x = p.clone()).is_some();
        ((), found)
    });
}

pub(crate) fn find(host: &dyn ServerHost, player: u128, uuid: &str) -> Option<Pokemon> {
    pc::with(host, player, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).find(|p| p.uuid == uuid).cloned(), false))
}

/// Sets (or clears, with "") the PC Pokémon's tethering id.
fn set_tethering(host: &dyn ServerHost, player: u128, uuid: &str, id: &str) {
    pc::with(host, player, |pc| {
        let p = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).find(|p| p.uuid == uuid);
        let changed = p.is_some_and(|p| { let c = p.tethering != id; p.tethering = id.into(); c });
        ((), changed)
    });
}

/// OpenPasturePacket's limit and tethered Pokémon (PasturePokemonDataDTO), for the PC sync.
pub fn view(host: &dyn ServerHost, player: u128) -> Value {
    let Some((_, d, pos)) = linked(host, player) else { return Value::Null };
    let tethers = with(host, |s| s.pastures.iter().find(|p| p.dim == d && p.pos == pos).map_or(vec![], |p| p.tethers.clone()));
    let list: Vec<Value> = tethers.iter().filter_map(|t| {
        let mut v = find(host, t.player, &t.pokemon)?.client_view();
        v["mine"] = json!(t.player == player);
        v["owner"] = json!(t.name);
        // PasturePokemonDataDTO: canDefend is the species' willDefendOwner; the toggle's state.
        v["can_defend"] = json!(crate::ai::species_flag(&t_species(host, t), "do"));
        v["conflict"] = json!(t.conflict);
        Some(v)
    }).collect();
    json!({"limit": LIMIT(), "max": LIMIT(), "tethered": list})
}

fn t_species(host: &dyn ServerHost, t: &Tether) -> String {
    find(host, t.player, &t.pokemon).map(|p| p.species).unwrap_or_default()
}

/// PokemonPastureBlockEntity.canAddPokemon's checks, before the nearby count.
fn can_add(total: usize, mine: usize, p: &Pokemon) -> bool {
    mine < LIMIT() && total < LIMIT() && p.hp > 0 && p.tethering.is_empty()
}

/// More Pokémon around than pastureMaxPerChunk allows over the wander area.
fn too_many(nearby: usize) -> bool {
    let chunks = WANDER() as f64 / 16.0 * 2.0;
    nearby as f64 >= MAX_PER_CHUNK() * chunks * chunks
}

/// The PC's pasture actions: `pasture b<box>.<slot>`, `unpasture <uuid>`, `unpasture_all`, `conflict <uuid> <0|1>`;
/// true when anything changed.
pub fn action(host: &mut dyn ServerHost, player: u128, words: &[&str]) -> bool {
    let Some((level, d, pos)) = linked(host, player) else { return false };
    match words {
        ["pasture", at] => {
            let Some((b, s)) = at.strip_prefix('b').and_then(|r| r.split_once('.')) else { return false };
            let (Ok(b), Ok(s)) = (b.parse::<usize>(), s.parse::<usize>()) else { return false };
            let Some(p) = pc::with(host, player, |pc| (pc.boxes.get(b).and_then(|bx| bx.slots.get(s)).cloned().flatten(), false)) else { return false };
            let (total, mine) = with(host, |st| st.pastures.iter().find(|q| q.dim == d && q.pos == pos)
                .map_or((0, 0), |q| (q.tethers.len(), q.tethers.iter().filter(|t| t.player == player).count())));
            if !can_add(total, mine, &p) {
                return false;
            }
            // AABB.ofSize(bottom, radius, 99999, radius): every Pokémon entity in that column.
            let half = WANDER() as f64 / 2.0;
            let (x, z) = (pos[0] as f64, pos[2] as f64);
            let nearby = level.entities_in(&*host, [x - half, -50000.0, z - half], [x + half, 50000.0, z + half]).unwrap_or_default()
                .into_iter().filter(|e| host.mob(*e).is_some() && e.kind(&*host).is_some_and(|k| k.id(&*host).starts_with("cobblemon:")))
                .count();
            if too_many(nearby) {
                pc::send(host, player, json!({"close": true}));
                pc::tell(host, player, pc::red(Text::translate("cobblemon.pasture.too_many_nearby", vec![])));
                return false;
            }
            let id = format!("{:08x}{:08x}", party::rand(u32::MAX), party::rand(u32::MAX));
            let name = host.player(player).and_then(|e| e.name(&*host)).unwrap_or_default();
            let mut t = Tether { id: id.clone(), pokemon: p.uuid.clone(), player, name, entity: None, conflict: false };
            t.entity = spawn(host, level, pos, &t, &p);
            if t.entity.is_none() {
                eprintln!("[cobblemon] Couldn't spawn pastured Pokémon for some reason");
                return false;
            }
            set_tethering(host, player, &p.uuid, &id);
            crate::advancements::on_pokemon(host, player, "cobblemon:pasture_use", &p);
            with(host, |st| {
                if let Some(q) = st.pastures.iter_mut().find(|q| q.dim == d && q.pos == pos) {
                    q.tethers.push(t);
                }
                st.dirty = true;
            });
            true
        }
        // UnpasturePokemonHandler: only one's own.
        ["unpasture", uuid] => release(host, &d, pos, |t| t.player == player && t.pokemon == *uuid) > 0,
        ["unpasture_all"] => release(host, &d, pos, |t| t.player == player) > 0,
        // PasturePokemonConflictPacket's handler: only one's own, and only a willDefendOwner species.
        ["conflict", uuid, on] => {
            let on = *on == "1";
            let Some(t) = with(host, |s| s.pastures.iter().find(|q| q.dim == d && q.pos == pos)
                .and_then(|q| q.tethers.iter().find(|t| t.player == player && t.pokemon == *uuid)).cloned()) else { return false };
            if t.conflict == on || !crate::ai::species_flag(&t_species(host, &t), "do") {
                return false;
            }
            with(host, |s| {
                if let Some(x) = s.pastures.iter_mut().find(|q| q.dim == d && q.pos == pos)
                    .and_then(|q| q.tethers.iter_mut().find(|x| x.id == t.id)) {
                    x.conflict = on;
                }
                s.dirty = true;
            });
            if let Some(e) = t.entity {
                defend(host, e, on);
            }
            true
        }
        _ => false,
    }
}

/// PokemonPastureBlockEntity.releasePokemon: the tethers matching `f` end, their entities go.
fn release(host: &mut dyn ServerHost, d: &str, pos: [i32; 3], f: impl Fn(&Tether) -> bool) -> usize {
    let gone: Vec<Tether> = with(host, |s| {
        let Some(p) = s.pastures.iter_mut().find(|p| p.dim == d && p.pos == pos) else { return vec![] };
        let (gone, keep) = std::mem::take(&mut p.tethers).into_iter().partition(|t| f(t));
        p.tethers = keep;
        s.dirty = true;
        gone
    });
    for t in &gone {
        if find(host, t.player, &t.pokemon).is_some_and(|p| p.tethering == t.id) {
            set_tethering(host, t.player, &t.pokemon, "");
        }
        if let Some(e) = t.entity.and_then(|id| host.entity(id)) {
            e.discard(host);
        }
    }
    gone.len()
}

/// The way the pasture faces: the side its Pokémon go out on (`directionToBehind`).
fn facing(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> [i32; 2] {
    match level.block_property(host, pos, "facing").as_deref() {
        Some("south") => [0, 1],
        Some("west") => [-1, 0],
        Some("east") => [1, 0],
        _ => [0, -1],
    }
}

/// PokemonPastureBlockEntity.isSafeFloor: not air, and something to stand on, or water for a swimmer or water
/// walker, or lava for a lava swimmer.
// shortcut: engine-blocked: entityCanStandOn is a sturdy top face (no per-entity shapes), and canWalkOnLava isn't in the behaviour
// data (no 1.8.4 species sets it); upgrade with a block support API taking the entity.
fn safe_floor(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], species: &str) -> bool {
    let id = level.block(host, pos).map(|b| b.id(host)).unwrap_or_default();
    let air = id.is_empty() || id.ends_with(":air") || id.ends_with("_air");
    if air {
        return false;
    }
    if level.block_face_sturdy(host, pos, BlockFace::Up, SupportType::Full).unwrap_or(false)
        || level.block_face_sturdy(host, pos, BlockFace::Down, SupportType::Full).unwrap_or(false) {
        return true;
    }
    let fluid = level.fluid_state(host, pos).filter(|f| f.amount > 0).map(|f| f.fluid.id(host)).unwrap_or_default();
    let flag = |k| crate::ai::species_flag(species, k);
    (fluid.contains("water") && (flag("ww") || flag("sw"))) || (fluid.contains("lava") && flag("sl"))
}

/// Level.collidesWithSuffocatingBlock for a box.
// shortcut: engine-blocked: any block collision shape counts, not only suffocating ones (glass, leaves); upgrade with a
// suffocation-filtered collision query.
fn collides(host: &dyn ServerHost, level: LevelRef, b: [f64; 6]) -> bool {
    level.has_collisions(host, b).unwrap_or(true)
}

fn moved(b: [f64; 6], d: [f64; 3]) -> [f64; 6] {
    [b[0] + d[0], b[1] + d[1], b[2] + d[2], b[3] + d[0], b[4] + d[1], b[5] + d[2]]
}

/// PokemonPastureBlockEntity.makeSuitableY: inside blocks, the first free box up to 15 above with a safe floor under
/// it; in the open, the first box down to 15 below that meets ground over a safe floor. Kotlin's half-block x/z nudge
/// of the trial box is kept.
fn suitable_y(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], b: [f64; 6], species: &str) -> Option<[i32; 3]> {
    let at = |dy: i32| [pos[0], pos[1] + dy, pos[2]];
    if collides(host, level, b) {
        (1..=15).find(|&i| !collides(host, level, moved(b, [0.5, i as f64, 0.5])) && safe_floor(host, level, at(i - 1), species)).map(at)
    } else {
        (1..=15).find(|&i| collides(host, level, moved(b, [0.5, -i as f64, 0.5])) && safe_floor(host, level, at(-i), species)).map(|i| at(-i + 1))
    }
}

/// PokemonPastureBlockEntity.tether's spot: ceil(width)+1 blocks behind the block, then up to 6 steps further out
/// until makeSuitableY finds a floor; None when nothing fits.
fn spot(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], size: [f64; 2], species: &str) -> Option<[f64; 3]> {
    let [dx, dz] = facing(host, level, pos);
    let out = size[0].ceil() as i32 + 1;
    let ideal = [pos[0] + dx * out, pos[1], pos[2] + dz * out];
    let (hw, h) = (size[0] / 2.0, size[1]);
    let (cx, cz) = (ideal[0] as f64 + 0.5, ideal[2] as f64 + 0.5);
    let mut b = [cx - hw, ideal[1] as f64, cz - hw, cx + hw, ideal[1] as f64 + h, cz + hw];
    for i in 0..=5 {
        b = moved(b, [dx as f64, 0.0, dz as f64]);
        let at = [ideal[0] + dx * (i + 1), ideal[1], ideal[2] + dz * (i + 1)];
        if let Some(p) = suitable_y(host, level, at, b, species) {
            return Some([p[0] as f64 + 0.5, p[1] as f64, p[2] as f64 + 0.5]);
        }
    }
    None
}

/// Where a new tether's entity is first put: the floor search's spot, else ceil(width)+1 behind the block.
fn back(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], size: [f64; 2], species: &str) -> [f64; 3] {
    spot(host, level, pos, size, species).unwrap_or_else(|| {
        let [dx, dz] = facing(host, level, pos);
        let out = size[0].ceil() as i32 + 1;
        [(pos[0] + dx * out) as f64 + 0.5, pos[1] as f64, (pos[2] + dz * out) as f64 + 0.5]
    })
}

fn size_of(host: &dyn ServerHost, e: mod_api::EntityRef) -> [f64; 2] {
    e.dimensions(host).unwrap_or([0.6, 0.85])
}

/// Vanilla's Enemy mobs, as AttackHostileMobsTask hunts them: no slimes or magma cubes, piglins or creepers.
// shortcut: engine-blocked: the filter is a fixed species list (MobFilter takes no class); upgrade with an Enemy class filter, and
// the target isn't dropped when it leaves the tether box (canRoamTo) beyond what restrict_to keeps.
const HOSTILE: &[&str] = &[
    "zombie", "husk", "drowned", "zombie_villager", "zombified_piglin", "skeleton", "stray", "wither_skeleton", "bogged",
    "spider", "cave_spider", "enderman", "endermite", "silverfish", "witch", "pillager", "vindicator", "evoker",
    "illusioner", "ravager", "vex", "guardian", "elder_guardian", "blaze", "ghast", "phantom", "shulker", "hoglin",
    "zoglin", "warden", "breeze", "creaking", "giant", "wither",
];

fn hunt() -> GoalSpec {
    GoalSpec::NearestTarget {
        prey: MobFilter::Species(HOSTILE.iter().map(|s| format!("minecraft:{s}")).collect()),
        must_see: true,
        must_reach: false,
        interval: 10,
    }
}

/// pokemon_owned's attack_hostile_mobs while `is_pastured && pasture_conflict_enabled`, on the template's goals:
/// the hunt and a melee goal when on; otherwise no target goals at all (the template's own wild-prey and
/// hurt-by goals never apply to a pastured Pokémon), and the current target dropped.
fn defend(host: &mut dyn ServerHost, entity: u32, on: bool) {
    let Some(mob) = host.entity(entity).and_then(|e| host.mob(e)) else { return };
    let spec = hunt();
    let mut has = false;
    for g in mob.target_goals(&*host).unwrap_or_default() {
        if on && g.id == spec.id() {
            has = true;
        } else {
            mob.remove_target_goal(host, g.id);
        }
    }
    if on && !has {
        mob.add_target_goal(host, 2, &spec);
        mob.remove_goal(host, "melee_attack");
        mob.add_goal(host, 2, &GoalSpec::MeleeAttack { speed: 1.2, follow_unseen: false });
    } else if !on && mob.target(&*host).is_some() {
        mob.set_target(host, None);
    }
}

fn spawn(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], t: &Tether, p: &Pokemon) -> Option<u32> {
    let ideal = back(host, level, pos, [0.6, 0.85], &p.species);
    let e = level.spawn_mob(host, &format!("cobblemon:{}", p.species), ideal, SpawnReason::MobSummoned)?;
    // The spot needs the entity's own size (entity.refreshDimensions before the search).
    let size = size_of(host, e);
    let Some(at) = spot(host, level, pos, size, &p.species) else {
        e.discard(host);
        return None;
    };
    e.teleport_to(host, at, None);
    let mut nbt = Compound::new();
    let tags = [OUT_TAG.to_string(), TAG.into(), format!("cobblemon_tether_{}", t.id)];
    nbt.insert("Tags".into(), Tag::List(tags.iter().map(|s| Tag::String(s.as_str().into())).collect()));
    e.merge_nbt(host, nbt);
    crate::render::publish(host, e.id(), p, true);
    if let Some(m) = host.mob(e) {
        m.restrict_to(host, pos, WANDER());
    }
    defend(host, e.id(), t.conflict);
    Some(e.id())
}

/// The block entity's ticker, every pastureBlockUpdateTicks: checkPokemon (dead links go), onBroken (a pasture whose
/// block is gone lets everything go), checkPastureTether (a Pokémon out of its box comes back) and the entities
/// (adopted after a reload, spawned when missing, strays discarded).
/// A pasture removed at `ev.pos` (any dimension) is checked at the next tick rather than at its ticker's turn.
pub fn tick(host: &mut dyn ServerHost) {
    let broken = std::mem::take(&mut *BROKEN.lock().unwrap());
    let (pastures, on_cycle) = with(host, |s| {
        s.ticks += 1;
        if s.ticks % UPDATE_TICKS() == 0 { (s.pastures.clone(), true) } else { (s.pastures.iter().filter(|p| broken.contains(&p.pos)).cloned().collect(), false) }
    });
    for p in pastures {
        let Some(level) = host.level(&p.dim) else { continue };
        if level.can_spawn_entities_in_chunk(&*host, [p.pos[0] >> 4, p.pos[2] >> 4]) != Some(true) {
            continue;
        }
        let block = level.block_state(&*host, p.pos).and_then(|s| host.block_state_string(s)).unwrap_or_default();
        if !(block.starts_with(&format!("{PASTURE}[")) && block.contains("part=bottom")) {
            release(host, &p.dim, p.pos, |_| true);
            with(host, |s| { s.pastures.retain(|q| !(q.dim == p.dim && q.pos == p.pos)); s.dirty = true });
            continue;
        }
        if !on_cycle {
            continue;
        }
        // checkPokemon: the Pokémon left the PC, was released, or its tethering changed.
        let dead: Vec<String> = p.tethers.iter()
            .filter(|t| find(host, t.player, &t.pokemon).is_none_or(|m| m.tethering != t.id))
            .map(|t| t.id.clone()).collect();
        if !dead.is_empty() {
            release(host, &p.dim, p.pos, |t| dead.contains(&t.id));
        }
        let tethers: Vec<Tether> = p.tethers.into_iter().filter(|t| !dead.contains(&t.id)).collect();
        // TICKER: every tethered Pokémon's metabolism and interaction cooldowns, UPDATE_TICKS ticks at once.
        for t in &tethers {
            pc::with(host, t.player, |pc| {
                let Some(m) = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).find(|m| m.uuid == t.pokemon) else { return ((), false) };
                let before = (m.fullness, m.interaction_cooldowns.clone());
                party::heal::pasture_upkeep(m, UPDATE_TICKS() as i32);
                ((), before != (m.fullness, m.interaction_cooldowns.clone()))
            });
        }
        let r = WANDER() as f64;
        let (lo, hi) = (p.pos.map(|c| c as f64 - r), p.pos.map(|c| c as f64 + r + 1.0));
        let mut found: Vec<(String, u32)> = vec![];
        for e in level.entities_in(&*host, lo, hi).unwrap_or_default() {
            let tags = e.tags(&*host).unwrap_or_default();
            if !tags.iter().any(|t| t == TAG) {
                continue;
            }
            let id = tags.iter().find_map(|t| t.strip_prefix("cobblemon_tether_")).unwrap_or("").to_string();
            let wanted = tethers.iter().find(|t| t.id == id);
            let keep = wanted.is_some_and(|t| t.entity.is_none_or(|x| x == e.id() || host.entity(x).is_none()))
                && !found.iter().any(|f| f.0 == id);
            if keep {
                found.push((id, e.id()));
            } else {
                e.discard(host);
            }
        }
        for t in &tethers {
            let entity = match found.iter().find(|f| f.0 == t.id) {
                Some(&(_, e)) => Some(e),
                // Out of the scanned box (wandered off): still the same entity, sent back below.
                None => t.entity.filter(|x| host.entity(*x).is_some()).or_else(|| find(host, t.player, &t.pokemon).and_then(|m| spawn(host, level, p.pos, t, &m))),
            };
            // checkPastureTether: back behind the block when it got out of the box.
            if let Some(e) = entity.and_then(|id| host.entity(id)) {
                let at = e.position(&*host).unwrap_or(lo);
                if (0..3).any(|i| at[i] < lo[i] || at[i] > hi[i]) {
                    // ceil(width)+1 behind the block's centre, randomTeleport'ed from up to 4 above; recalled if
                    // no spot is found.
                    let [dx, dz] = facing(host, level, p.pos);
                    let out = size_of(host, e)[0].ceil() as i32 + 1;
                    let to = [(p.pos[0] + dx * out) as f64 + 0.5, p.pos[1] as f64 + 4.5, (p.pos[2] + dz * out) as f64 + 0.5];
                    if !host.living(e).is_some_and(|l| l.random_teleport(host, to, None)) {
                        release(host, &p.dim, p.pos, |x| x.id == t.id);
                        continue;
                    }
                }
                // An adopted entity's template goals come back on load: the defend state again.
                defend(host, e.id(), t.conflict);
            }
            with(host, |s| {
                if let Some(q) = s.pastures.iter_mut().find(|q| q.dim == p.dim && q.pos == p.pos) {
                    if let Some(x) = q.tethers.iter_mut().find(|x| x.id == t.id) {
                        x.entity = entity;
                    }
                }
            });
        }
    }
}

/// Run with the trade selftest (`/testtrade selftest`).
pub fn selftest() -> Result<(), String> {
    let mut p = Pokemon::new("eevee", 5).ok_or("no eevee")?;
    if !can_add(0, 0, &p) || can_add(LIMIT(), 0, &p) || can_add(3, LIMIT(), &p) {
        return Err("pasture limits".into());
    }
    p.tethering = "x".into();
    if can_add(0, 0, &p) {
        return Err("a tethered Pokémon was pastured twice".into());
    }
    p.tethering.clear();
    p.hp = 0;
    if can_add(0, 0, &p) {
        return Err("a fainted Pokémon was pastured".into());
    }
    if too_many(63) || !too_many(64) {
        return Err("pastureMaxPerChunk over a 32-block area is 64".into());
    }
    let ps = vec![Pasture { dim: "minecraft:overworld".into(), pos: [1, -2, 3], tethers: vec![Tether {
        id: "ab".into(), pokemon: "u".into(), player: 0x0123456789abcdef0123456789abcdef, name: "Dev".into(), entity: None,
        conflict: true,
    }] }];
    if from_json(&to_json(&ps)) != ps {
        return Err("pastures.json round trip".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn selftest_passes() {
    selftest().unwrap();
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("pasture::BROKEN", BROKEN.lock().map_or(0, |g| g.len())));
}
