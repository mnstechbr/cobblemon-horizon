//! PokemonPastureBlockEntity and the pasture handlers: a pasture block opens the PC in pasture mode; a PC Pokémon put
//! out there roams around the block (tethered, `Pokemon.tetheringId`) until recalled, moved out of the PC, released or
//! the block breaks. Tethers live in `horizon-mod-data/cobblemon/pastures.json`. The PC's defend toggle
//! (PASTURE_CONFLICT, Pokemon.isPastureConflictEnabled) gives a willDefendOwner Pokémon attack_hostile_mobs.
use std::sync::Mutex;

use mod_api::{BlockShapeKind, Compound, ConfigPath, GoalSpec, HostBlockStates, LevelRef, ServerHost, SpawnReason, Tag, Text};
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
    if let Some(api) = crate::essentials_api::hooks() { (api.stop)(); }
}

fn dim(host: &dyn ServerHost, level: LevelRef) -> String {
    level.dimension().id(host).unwrap_or_default()
}

// Commands may place only the top half. Never create a link to the
// unrelated block below it. A missing chunk is not evidence of removal.
fn base_state(block: &str, part: Option<&str>) -> Option<bool> {
    if block != PASTURE { return Some(false); }
    part.map(|p| p == "bottom")
}

fn valid_base(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> Option<bool> {
    let block = level.block(host, pos)?.id(host);
    base_state(&block, level.block_property(host, pos, "part").as_deref())
}

#[test]
fn pasture_rejects_a_top_on_stone_and_defers_unknown_properties() {
    assert_eq!(base_state("minecraft:stone", None), Some(false));
    assert_eq!(base_state("cobblemon:pc", Some("bottom")), Some(false));
    assert_eq!(base_state(PASTURE, Some("top")), Some(false));
    assert_eq!(base_state(PASTURE, None), None);
    assert_eq!(base_state(PASTURE, Some("bottom")), Some(true));
}

// Old clients could leave a PC link behind when the base disappeared between
// opening and confirming. Require a readable, losslessly parsed world registry.
// A pending write or a record in another dimension must never free a live link.
fn repair_links(host:&dyn ServerHost,player:u128) {
    let Ok(path)=ConfigPath::new(FILE) else{return};
    let Ok(bytes)=host.world_data_files().read(&path) else{return};
    let Ok(raw)=serde_json::from_slice::<Value>(&bytes) else{return};
    let disk=from_json(&raw);
    if to_json(&disk)!=raw{return;}
    let live=with(host,|s|s.pastures.clone());
    let valid:std::collections::HashSet<_>=disk.iter().chain(&live)
        .flat_map(|p|&p.tethers).filter(|t|t.player==player)
        .map(|t|(t.pokemon.as_str(),t.id.as_str())).collect();
    pc::with(host,player,|pc|{
        let mut changed=false;
        for m in pc.boxes.iter_mut().flat_map(|b|b.slots.iter_mut().flatten()){
            changed |= clear_stale_link(&mut m.tethering,&m.uuid,&valid);
        }
        ((),changed)
    });
}

fn clear_stale_link(id:&mut String,uuid:&str,valid:&std::collections::HashSet<(&str,&str)>)->bool{
    if id.is_empty() || valid.contains(&(uuid,id.as_str())) {return false;}
    id.clear();
    true
}

#[test]
fn stale_link_cleanup_preserves_registered_pc_members(){
    let valid=std::collections::HashSet::from([("live","bound")]);
    let mut id=String::from("bound");
    assert!(!clear_stale_link(&mut id,"live",&valid));
    assert_eq!(id,"bound");
    assert!(clear_stale_link(&mut id,"stale",&valid));
    assert!(id.is_empty());
    assert!(!clear_stale_link(&mut id,"stale",&valid));
}

/// PastureBlock.useWithoutItem: link the player to the pasture and open their PC in pasture mode.
pub fn open(host: &mut dyn ServerHost, player: u128, level: LevelRef, base: [i32; 3]) -> bool {
    if valid_base(host, level, base) != Some(true) { return false; }
    let d = dim(host, level);
    with(host, |s| {
        s.links.retain(|l| l.0 != player);
        s.links.push((player, d.clone(), base));
        if !s.pastures.iter().any(|p| p.dim == d && p.pos == base) {
            s.pastures.push(Pasture { dim: d, pos: base, tethers: vec![] });
        }
    });
    repair_links(&*host,player);
    pc::open(host, player, Some((level, base)), None, false)
}

/// The pasture this player has open, while their PC link is still that block.
pub(crate) fn linked(host: &dyn ServerHost, player: u128) -> Option<(LevelRef, String, [i32; 3])> {
    let (level, pos) = pc::link(player)?;
    let d = dim(host, level);
    let registered = with(host, |s| s.links.iter().any(|l| l.0 == player && l.1 == d && l.2 == pos)
        && s.pastures.iter().any(|q| q.dim == d && q.pos == pos));
    (registered && valid_base(host, level, pos) == Some(true)).then_some((level, d, pos))
}

fn tether_for(pastures: &[Pasture], entity: u32) -> Option<&Tether> {
    pastures.iter().flat_map(|p| &p.tethers).find(|t| t.entity == Some(entity))
}

pub(crate) fn tethered(entity: u32) -> bool {
    S.lock().unwrap().as_ref().is_some_and(|s| tether_for(&s.pastures, entity).is_some())
}

fn same_binding(ps: &[Pasture], id: u32, tether: &str) -> bool {
    tether_for(ps, id).is_some_and(|t| t.id == tether)
}

pub(crate) fn protect(id: u32, source: &str) -> bool {
    let Some(api) = crate::essentials_api::hooks() else { return false };
    let c = crate::config::get();
    if !c.safePastures { return false; }
    let tether = S.lock().unwrap().as_ref().and_then(|s| tether_for(&s.pastures, id)).map(|t| t.id.clone());
    tether.is_some_and(|t| (api.protect)(id, &t, source, &c))
}

// A runtime ID can be reassigned while a chunk is unloaded. The registry alone
// cannot prove that the live entity is the same one that originally spawned.
fn matches_tether(tags: &[impl AsRef<str>], tether: &str) -> bool {
    !tether.is_empty() && tags.iter().any(|v| v.as_ref() == TAG)
        && tags.iter().any(|v| v.as_ref().strip_prefix("cobblemon_tether_") == Some(tether))
}

fn bound_entity(host: &dyn ServerHost, id: u32, tether: &str) -> Option<mod_api::EntityRef> {
    let e = host.entity(id)?;
    matches_tether(&e.tags(host)?, tether).then_some(e)
}

#[test]
fn recycled_entity_id_requires_both_live_pasture_tags() {
    let live = [TAG, "cobblemon_tether_old", OUT_TAG];
    assert!(matches_tether(&live, "old"));
    assert!(!matches_tether(&live, "ol"));
    assert!(!matches_tether(&live[1..], "old"));
    assert!(!matches_tether(&[TAG, OUT_TAG], "old"));
    assert!(!matches_tether(&[TAG, "cobblemon_tether_new"], "old"));
    assert!(!matches_tether(&[TAG, "cobblemon_tether_"], ""));
}

pub(crate) fn validated_entity(host: &dyn ServerHost, id: u32, tether: &str) -> Option<mod_api::EntityRef> {
    if !S.lock().unwrap().as_ref().is_some_and(|s| same_binding(&s.pastures, id, tether)) {
        return None;
    }
    bound_entity(host, id, tether)
}

#[test]
fn pasture_protection_ends_on_recall_and_follows_rebinding() {
    let mut ps = from_json(&json!([{"dim":"minecraft:overworld","pos":[1,2,3],
        "tethers":[{"id":"a","pokemon":"b","player":"1","conflict":false}]}]));
    assert!(tether_for(&ps, 8).is_none());
    ps[0].tethers[0].entity = Some(8);
    assert!(tether_for(&ps, 8).is_some());
    assert!(tether_for(&ps, 9).is_none());
    ps[0].tethers[0].entity = Some(9);
    assert!(tether_for(&ps, 8).is_none());
    assert!(same_binding(&ps, 9, "a"));
    ps[0].tethers[0].id = "replacement".into();
    assert!(!same_binding(&ps, 9, "a"));
    assert!(same_binding(&ps, 9, "replacement"));
    ps[0].tethers.clear();
    assert!(tether_for(&ps, 9).is_none());
}

/// The (player, PC Pokémon uuid) a pastured entity stands for.
pub fn by_entity(entity: u32) -> Option<(u128, String)> {
    let g = S.lock().unwrap();
    let t = tether_for(&g.as_ref()?.pastures, entity)?;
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
fn set_tethering(host: &dyn ServerHost, player: u128, uuid: &str, id: &str) -> bool {
    pc::with(host, player, |pc| {
        let p = pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut().flatten()).find(|p| p.uuid == uuid);
        let changed = p.is_some_and(|p| {
            if p.tethering == id || (!id.is_empty() && !p.tethering.is_empty()) { return false; }
            p.tethering = id.into();
            true
        });
        (changed, changed)
    })
}

/// OpenPasturePacket's limit and tethered Pokémon (PasturePokemonDataDTO), for the PC sync.
pub fn view(host: &dyn ServerHost, player: u128) -> Value {
    let Some((_, d, pos)) = linked(host, player) else { return Value::Null };
    let tethers = with(host, |s| s.pastures.iter().find(|p| p.dim == d && p.pos == pos).map_or(vec![], |p| p.tethers.clone()));
    let list: Vec<Value> = tethers.iter().filter_map(|t| {
        let pokemon = find(host, t.player, &t.pokemon)?;
        let mut v = pokemon.client_view();
        v["mine"] = json!(t.player == player);
        v["owner"] = json!(t.name);
        // PasturePokemonDataDTO: canDefend is the species' willDefendOwner; the toggle's state.
        v["can_defend"] = json!(crate::ai::pokemon_profile(&pokemon)["do"] == true);
        v["conflict"] = json!(t.conflict);
        Some(v)
    }).collect();
    json!({"limit": LIMIT(), "max": LIMIT(), "tethered": list})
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

fn register_tether(st: &mut State, dim: &str, pos: [i32; 3], tether: Tether) -> bool {
    let Some(q) = st.pastures.iter_mut().find(|q| q.dim == dim && q.pos == pos) else { return false };
    if tether.entity.is_none() || q.tethers.iter().any(|old| old.id == tether.id || old.pokemon == tether.pokemon) {
        return false;
    }
    q.tethers.push(tether);
    st.dirty = true;
    true
}

#[test]
fn pasture_registration_requires_a_live_record_and_persists_the_binding() {
    let mut s = State::default();
    let t = Tether { id: "abc".into(), pokemon: "slowpoke-id".into(), player: 7,
        name: String::new(), entity: Some(114), conflict: false };
    let pos = [4,81,2];
    let dim = "minecraft:overworld";
    assert!(!register_tether(&mut s, dim, pos, t.clone()));
    assert!(!s.dirty);
    s.pastures.push(Pasture { dim: dim.into(), pos, tethers: vec![] });
    assert!(register_tether(&mut s, dim, pos, t.clone()));
    assert!(s.dirty && same_binding(&s.pastures, 114, "abc"));
    assert!(!register_tether(&mut s, dim, pos, t));
    let reloaded = from_json(&to_json(&s.pastures));
    assert_eq!(reloaded[0].tethers.len(), 1);
    assert_eq!(reloaded[0].tethers[0].pokemon, "slowpoke-id");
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
            let Some((total, mine)) = with(host, |st| st.pastures.iter().find(|q| q.dim == d && q.pos == pos)
                .map(|q| (q.tethers.len(), q.tethers.iter().filter(|t| t.player == player).count()))) else { return false };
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
            let entity = t.entity;
            let stored = set_tethering(host, player, &p.uuid, &id);
            let committed = stored && valid_base(host, level, pos) == Some(true)
                && with(host, |st| register_tether(st, &d, pos, t));
            if !committed {
                if stored { set_tethering(host, player, &p.uuid, ""); }
                if let Some(e) = entity.and_then(|id| host.entity(id)) { e.discard(host); }
                return false;
            }
            crate::advancements::on_pokemon(host, player, "cobblemon:pasture_use", &p);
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
            if t.conflict == on || !find(host, t.player, &t.pokemon).is_some_and(|p| crate::ai::pokemon_profile(&p)["do"] == true) {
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
        if let Some(e) = t.entity.and_then(|id| bound_entity(host, id, &t.id)) {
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

/// Block.isFaceFull for either horizontal face. Slice the collision shape at the
/// probes in Horizon's VoxelShape::calculate_face and cover each X strip along Z.
/// A bounding box alone would let a hollow frame or two disconnected posts pass.
fn standable_face(boxes: &[[f64; 6]]) -> bool {
    const EPS: f64 = 1e-7;
    for y in [1.0 - EPS, EPS] {
        let mut face: Vec<_> = boxes.iter().filter(|b| b[1] <= y && y < b[4]).collect();
        if face.is_empty() || face.iter().any(|b| b[0] < -EPS || b[2] < -EPS || b[3] > 1.0 + EPS || b[5] > 1.0 + EPS) {
            continue;
        }
        let mut xs = vec![0.0, 1.0];
        for b in &face {
            xs.extend([b[0], b[3]]);
        }
        xs.sort_unstable_by(f64::total_cmp);
        face.sort_unstable_by(|a, b| a[2].total_cmp(&b[2]));
        if xs.windows(2).all(|strip| {
            if strip[1] - strip[0] <= EPS {
                return true;
            }
            let mut end = 0.0_f64;
            for b in &face {
                if b[0] > strip[0] + EPS || b[3] < strip[1] - EPS {
                    continue;
                }
                if b[2] > end + EPS {
                    break;
                }
                end = end.max(b[5]);
            }
            end >= 1.0 - EPS
        }) {
            return true;
        }
    }
    false
}

#[test]
fn pasture_needs_one_complete_collision_face() {
    let left = [0., 0., 0., 0.5, 0.25, 1.];
    let right = [0.5, 0., 0., 1., 0.25, 1.];
    assert!(standable_face(&[right, left]));
    assert!(standable_face(&[[0., 0.5, 0., 1., 1., 1.]]));
    assert!(!standable_face(&[left, [0.5, 0.75, 0., 1., 1., 1.]]));
    assert!(!standable_face(&[left, [0.5, 0., 0.1, 1., 0.25, 1.]]));
    assert!(!standable_face(&[[0., 0.1, 0., 1., 0.9, 1.]]));
    assert!(!standable_face(&[]));
}

/// PokemonPastureBlockEntity.isSafeFloor: not air, and something to stand on, or water for a swimmer or water
/// walker, or lava for a lava swimmer or walker.
// shortcut: engine-blocked: block_shape supplies an empty collision context, without the pasture Pokémon.
fn safe_floor(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], profile: &Value) -> bool {
    let Some(state) = level.block_state(host, pos) else { return false };
    if host.block_states().is_air(state) != Some(false) {
        return false;
    }
    if level.block_shape(host, state, pos, BlockShapeKind::Collision).is_some_and(|boxes| standable_face(&boxes)) {
        return true;
    }
    let fluid = level.fluid_state(host, pos).filter(|f| f.amount > 0).map(|f| f.fluid.id(host)).unwrap_or_default();
    let flag = |k: &str| profile[k] == true;
    !fluid.is_empty() && (((flag("ww") || flag("sw")) && host.fluid_in_tag(&fluid, "minecraft:water") == Some(true))
        || ((flag("sl") || flag("wl")) && host.fluid_in_tag(&fluid, "minecraft:lava") == Some(true)))
}

/// Filter the level's world-space collision boxes by the suffocation rule at each
/// intersecting cell. Touching just the floor is not an overlap. Refuse unloaded cells.
fn suffocating_overlap(b: [f64; 6], shape: [f64; 6], mut check: impl FnMut([i32; 3]) -> Option<bool>) -> bool {
    let lo: [f64; 3] = std::array::from_fn(|i| b[i].max(shape[i]));
    let hi: [f64; 3] = std::array::from_fn(|i| b[i+3].min(shape[i+3]));
    if (0..3).any(|i| hi[i] - lo[i] <= 1e-7) {
        return false;
    }
    let cells = |i: usize| lo[i].floor() as i32..hi[i].ceil() as i32;
    cells(0).any(|x| cells(1).any(|y| cells(2).any(|z| check([x, y, z]).unwrap_or(true))))
}

pub(crate) fn collides(host: &dyn ServerHost, level: LevelRef, b: [f64; 6]) -> bool {
    let Some(shapes) = level.collision_boxes(host, b) else { return true };
    shapes.into_iter().any(|shape| suffocating_overlap(b, shape, |pos| {
        let state = level.block_state(host, pos)?;
        level.state_is_suffocating(host, state, pos)
    }))
}

#[cfg(test)]
#[test]
fn pasture_filters_non_suffocating_shapes_and_floor_contact() {
    let body = [-0.5, 1.0, 0.0, 0.5, 2.0, 1.0];
    let shape = [-1.0, 1.0, 0.0, 0.0, 2.0, 1.0];
    assert!(!suffocating_overlap(body, shape, |_| Some(false)));
    assert!(suffocating_overlap(body, shape, |p| Some(p == [-1, 1, 0])));
    assert!(suffocating_overlap(body, shape, |_| None));
    assert!(!suffocating_overlap(body, moved(shape, [0.0, -1.0, 0.0]), |_| Some(true)));
}

fn moved(b: [f64; 6], d: [f64; 3]) -> [f64; 6] {
    [b[0] + d[0], b[1] + d[1], b[2] + d[2], b[3] + d[0], b[4] + d[1], b[5] + d[2]]
}

/// PokemonPastureBlockEntity.makeSuitableY: inside blocks, the first free box up to 15 above with a safe floor under
/// it; in the open, the first box down to 15 below that meets ground over a safe floor. Kotlin's half-block x/z nudge
/// of the trial box is kept.
fn suitable_y(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], b: [f64; 6], profile: &Value) -> Option<[i32; 3]> {
    let at = |dy: i32| [pos[0], pos[1] + dy, pos[2]];
    if collides(host, level, b) {
        (1..=15).find(|&i| !collides(host, level, moved(b, [0.5, i as f64, 0.5])) && safe_floor(host, level, at(i - 1), profile)).map(at)
    } else {
        (1..=15).find(|&i| collides(host, level, moved(b, [0.5, -i as f64, 0.5])) && safe_floor(host, level, at(-i), profile)).map(|i| at(-i + 1))
    }
}

/// PokemonPastureBlockEntity.tether's spot: ceil(width)+1 blocks behind the block, then up to 6 steps further out
/// until makeSuitableY finds a floor; None when nothing fits.
fn spot(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], size: [f64; 2], profile: &Value) -> Option<[f64; 3]> {
    let [dx, dz] = facing(host, level, pos);
    let out = size[0].ceil() as i32 + 1;
    find_floor(host, level, pos, [dx, dz], out, size, profile)
}

/// Both the pasture and the resurrection tank walk six candidate boxes outwards.
/// Kotlin starts the tank half a width away and the pasture a full width away.
pub(crate) fn find_floor(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3],
    [dx, dz]: [i32; 2], out: i32, size: [f64; 2], profile: &Value) -> Option<[f64; 3]> {
    let ideal = [pos[0] + dx * out, pos[1], pos[2] + dz * out];
    let (hw, h) = (size[0] / 2.0, size[1]);
    let (cx, cz) = (ideal[0] as f64 + 0.5, ideal[2] as f64 + 0.5);
    let mut b = [cx - hw, ideal[1] as f64, cz - hw, cx + hw, ideal[1] as f64 + h, cz + hw];
    for i in 0..=5 {
        b = moved(b, [dx as f64, 0.0, dz as f64]);
        let at = [ideal[0] + dx * (i + 1), ideal[1], ideal[2] + dz * (i + 1)];
        if let Some(p) = suitable_y(host, level, at, b, profile) {
            return Some([p[0] as f64 + 0.5, p[1] as f64, p[2] as f64 + 0.5]);
        }
    }
    None
}

/// Where a new tether's entity is first put: the floor search's spot, else ceil(width)+1 behind the block.
fn back(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3], size: [f64; 2], profile: &Value) -> [f64; 3] {
    spot(host, level, pos, size, profile).unwrap_or_else(|| {
        let [dx, dz] = facing(host, level, pos);
        let out = size[0].ceil() as i32 + 1;
        [(pos[0] + dx * out) as f64 + 0.5, pos[1] as f64, (pos[2] + dz * out) as f64 + 0.5]
    })
}

fn size_of(host: &dyn ServerHost, e: mod_api::EntityRef) -> [f64; 2] {
    e.dimensions(host).unwrap_or([0.6, 0.85])
}

/// PokemonPastureBlockEntity.Tethering.canRoamTo tests the target block centre
/// against [base - radius, base + radius), including Y.
fn can_roam(base: [i32; 3], radius: i32, target: [f64; 3]) -> bool {
    (0..3).all(|i| {
        let delta = target[i].floor() + 0.5 - base[i] as f64;
        delta >= -(radius as f64) && delta < radius as f64
    })
}

/// AttackHostileMobsTask excludes Slime and AbstractPiglin subclasses and creepers.
fn eligible_hostile(id: &str, enemy: bool) -> bool {
    enemy && !matches!(id, "minecraft:slime" | "minecraft:magma_cube" | "minecraft:piglin"
        | "minecraft:piglin_brute" | "minecraft:creeper")
}

fn defend(host: &mut dyn ServerHost, entity: u32, on: bool) {
    let Some(mob) = host.entity(entity).and_then(|e| host.mob(e)) else { return };
    // Template target goals would bypass canRoamTo. Keep only melee movement.
    for g in mob.target_goals(&*host).unwrap_or_default() {
        mob.remove_target_goal(host, g.id);
    }
    let has_melee = mob.goals(&*host).unwrap_or_default().iter().any(|g| g.id == "melee_attack");
    if on && !has_melee {
        mob.add_goal(host, 2, &GoalSpec::MeleeAttack { speed: 1.2, follow_unseen: false });
    } else if !on {
        if has_melee {
            mob.remove_goal(host, "melee_attack");
        }
        if mob.target(&*host).is_some() {
            mob.set_target(host, None);
        }
    }
}

fn guard(host: &mut dyn ServerHost, id: u32, base: [i32; 3], dim: &str, tether: &str, tick: u32) {
    let Some(e) = host.entity(id) else { return };
    let Some(level) = e.level(&*host) else { return };
    if level.dimension().id(&*host).is_none_or(|d| d.as_str() != dim)
        || !e.tags(&*host).is_some_and(|t| t.iter().any(|v| v.strip_prefix("cobblemon_tether_") == Some(tether))) { return; }
    let Some(mob) = host.mob(e) else { return };
    let radius = WANDER();
    if let Some(old) = mob.target(&*host) {
        let target = old.entity();
        if old.health(&*host).is_some_and(|h| h > 0.0) && target.level(&*host) == Some(level)
            && target.position(&*host).is_some_and(|pos| can_roam(base, radius, pos)) {
            return;
        }
        mob.set_target(host, None);
        mob.stop(host);
    }
    // NearestLivingEntitySensor refreshes every 20 ticks. Stagger scans over the herd.
    if tick % 20 != id % 20 { return; }
    let (Some(pos), Some(observer)) = (e.position(&*host), host.living(e)) else { return };
    let mut best = None;
    let mut distance = f64::INFINITY;
    for other in level.entities_in(&*host, pos.map(|x| x - 16.0), pos.map(|x| x + 16.0)).unwrap_or_default() {
        if other.id() == id || host.mob(other).is_none() { continue; }
        let Some(kind) = other.kind(&*host).map(|k| k.id(&*host)) else { continue };
        if !eligible_hostile(&kind, host.entity_type_is_enemy(&kind)) { continue; }
        let Some(at) = other.position(&*host).filter(|p| can_roam(base, radius, *p)) else { continue };
        let d = (0..3).map(|i| (at[i] - pos[i]).powi(2)).sum::<f64>();
        if d >= distance { continue; }
        let Some(living) = host.living(other) else { continue };
        if living.health(&*host).is_some_and(|v| v > 0.0) && observer.has_line_of_sight(&*host, other) == Some(true) {
            best = Some(living);
            distance = d;
        }
    }
    if best.is_some() {
        mob.set_target(host, best);
    }
}

#[test]
fn pasture_defense_checks_target_block_and_enemy_class() {
    let base = [-4, 10, -7];
    assert!(can_roam(base, 2, [-6.0, 8.0, -5.01]));
    assert!(!can_roam(base, 2, [-6.01, 10.0, -7.0]));
    assert!(!can_roam(base, 2, [-4.0, 12.0, -7.0]));
    assert!(!can_roam(base, 2, [-4.0, 10.0, -5.0]));
    for id in ["slime", "magma_cube", "piglin", "piglin_brute", "creeper"] {
        assert!(!eligible_hostile(&format!("minecraft:{id}"), true));
    }
    assert!(eligible_hostile("minecraft:zombified_piglin", true));
    assert!(eligible_hostile("new:enemy", true));
    assert!(!eligible_hostile("minecraft:cow", false));
}

fn spawn(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], t: &Tether, p: &Pokemon) -> Option<u32> {
    let profile = crate::ai::pokemon_profile(p);
    let ideal = back(host, level, pos, [0.6, 0.85], profile);
    let e = level.spawn_mob(host, &format!("cobblemon:{}", p.species), ideal, SpawnReason::MobSummoned)?;
    // The spot needs the entity's own size (entity.refreshDimensions before the search).
    let size = size_of(host, e);
    let Some(at) = spot(host, level, pos, size, profile) else {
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
    if let Some(api) = crate::essentials_api::hooks() { (api.cleanup)(host, crate::config::get().safePastures); }
    let broken = std::mem::take(&mut *BROKEN.lock().unwrap());
    let (pastures, on_cycle, guards, tick) = with(host, |s| {
        s.ticks += 1;
        let mut guards = vec![];
        for p in &s.pastures {
            for t in &p.tethers {
                if let Some(id) = t.entity.filter(|_| t.conflict) {
                    guards.push((id, p.pos, p.dim.clone(), t.id.clone()));
                }
            }
        }
        let (pastures, on_cycle) = if s.ticks % UPDATE_TICKS() == 0 { (s.pastures.clone(), true) } else { (s.pastures.iter().filter(|p| broken.contains(&p.pos)).cloned().collect(), false) };
        (pastures, on_cycle, guards, s.ticks)
    });
    for (id, pos, dim, tether) in guards {
        guard(host, id, pos, &dim, &tether, tick);
    }
    for p in pastures {
        let Some(level) = host.level(&p.dim) else { continue };
        if level.can_spawn_entities_in_chunk(&*host, [p.pos[0] >> 4, p.pos[2] >> 4]) != Some(true) {
            continue;
        }
        let Some(valid) = valid_base(host, level, p.pos) else { continue };
        if !valid {
            release(host, &p.dim, p.pos, |_| true);
            let viewers: Vec<_> = with(host, |s| {
                s.pastures.retain(|q| !(q.dim == p.dim && q.pos == p.pos));
                s.dirty = true;
                let viewers = s.links.iter().filter(|l| l.1 == p.dim && l.2 == p.pos).map(|l| l.0).collect();
                s.links.retain(|l| l.1 != p.dim || l.2 != p.pos);
                viewers
            });
            for viewer in viewers {
                if pc::link(viewer) == Some((level, p.pos)) { pc::close_removed_pasture(host, viewer); }
            }
            continue;
        }
        if !on_cycle {
            continue;
        }
        // checkPokemon: the Pokémon left the PC, was released, or its tethering changed.
        let dead: Vec<String> = p.tethers.iter()
            .filter(|t| pc::with(host, t.player, |pc| {
                // On a PC read failure the callback is skipped. Keep the tether until a successful read.
                let stored = pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).find(|m| m.uuid == t.pokemon);
                (stored.is_none_or(|m| m.tethering != t.id), false)
            }))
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
            if wanted.is_none() && with(host, |s| s.pastures.iter().any(|q|
                q.dim == p.dim && q.pos != p.pos && q.tethers.iter().any(|t| t.id == id))) {
                continue;
            }
            let keep = wanted.is_some_and(|t| t.entity.is_none_or(|x| x == e.id() || bound_entity(host, x, &t.id).is_none()))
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
                None => t.entity.filter(|x| bound_entity(host, *x, &t.id).is_some()).or_else(|| find(host, t.player, &t.pokemon).and_then(|m| spawn(host, level, p.pos, t, &m))),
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
