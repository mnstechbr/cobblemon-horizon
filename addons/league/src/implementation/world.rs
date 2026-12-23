//! Trainers in the world: where they appear, when they leave, spawner blocks and challenges on sight.
use super::{api, blocks, league, roaming, speech};
use league::{Encounter, Position, distance, location};
use mod_api::{BlockShapeKind, ClipBlock, ClipFluid, HostBlockStates, LevelRef, ServerHost, Text};
use roaming::{KINDS, Record, Roamer};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

static NOW: AtomicU64 = AtomicU64::new(0);
pub(super) fn now() -> u64 {
    NOW.load(Ordering::Relaxed)
}
/// Trainers count for a player inside this radius, and are considered seen inside the smaller one.
const NEAR: f64 = 128.0;
const SEEN: f64 = 64.0;

#[derive(Default)]
struct Memory {
    next: HashMap<u128, u64>,
    seen: HashMap<u32, u64>,
    sight: HashMap<(u32, u128), u64>,
    rest: HashMap<(u128, String), u64>,
    spawner: HashMap<String, u64>,
}
static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);
fn memory<T>(f: impl FnOnce(&mut Memory) -> T) -> T {
    f(MEMORY.lock().unwrap().get_or_insert_with(Memory::default))
}
pub(super) fn stop() {
    *MEMORY.lock().unwrap() = None;
    NOW.store(0, Ordering::Relaxed);
}

/// A trainer rests after a decided battle with the same player.
pub(super) fn rest(player: u128, key: String, ticks: u64) {
    let until = now() + ticks;
    memory(|m| {
        m.rest.retain(|_, t| *t > until.saturating_sub(ticks));
        m.rest.insert((player, key), until)
    });
}
pub(super) fn resting(player: u128, key: &str) -> bool {
    memory(|m| m.rest.get(&(player, key.to_string())).is_some_and(|t| *t > now()))
}

/// Can this item call trainers from a spawner?
pub(super) fn signature(id: &str) -> bool {
    id == league::CARD || KINDS.iter().any(|k| k.item == id) || roaming::extras().is_some_and(|e| e.list.iter().any(|r| r.item.as_deref() == Some(id)))
}

fn list(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', ' ']).map(|x| x.trim().trim_start_matches('#')).filter(|x| !x.is_empty())
}
fn dimension_allowed(c: &api::Config, dim: &str) -> bool {
    let mut allowed = list(&c.leagueDimensions).peekable();
    (allowed.peek().is_none() || allowed.any(|d| d == dim)) && !list(&c.leagueDimensionsBlocked).any(|d| d == dim) && !api::dimension_blocked(dim)
}
fn biome_allowed(c: &api::Config, in_tag: &dyn Fn(&str) -> bool) -> bool {
    let mut allowed = list(&c.leagueBiomes).peekable();
    (allowed.peek().is_none() || allowed.any(in_tag)) && !list(&c.leagueBiomesBlocked).any(in_tag)
}
/// The wait grows and the chance falls as a player's surroundings fill up.
fn pace(c: &api::Config, count: usize) -> (u64, f64) {
    let full = (count as f64 / f64::from(c.leagueMaxPerPlayer.max(1))).min(1.0);
    let mix = |a: i32, b: i32| f64::from(a) + (f64::from(b) - f64::from(a)) * full;
    (
        mix(c.leagueSpawnInterval, c.leagueSpawnIntervalMax.max(c.leagueSpawnInterval)) as u64,
        mix(c.leagueSpawnPercent, c.leagueSpawnMinPercent.min(c.leagueSpawnPercent)) / 100.0,
    )
}
fn range(c: &api::Config, level: u32) -> u32 {
    (level * c.leagueLevelRange as u32 / 100).max(4)
}
fn unit() -> f64 {
    f64::from(api::rand(1_000_000)) / 1_000_000.0
}

/// Loaded wandering trainers with their catalogue key and the block that called them.
pub(super) struct Wanderer {
    pub id: u32,
    pub key: String,
    pub visitor: bool,
    spawner: Option<String>,
    pub dim: String,
    pub at: Position,
}
pub(super) fn wanderers(host: &dyn ServerHost) -> Vec<Wanderer> {
    api::identities()
        .into_iter()
        .filter_map(|(id, _, marker)| {
            let marker = marker?;
            let key = marker["roaming"].as_str()?.to_string();
            let e = host.entity(id).filter(|_| api::is_npc(host, id))?;
            Some(Wanderer {
                id,
                key,
                visitor: marker["visitor"] == true,
                spawner: marker["spawner"].as_str().map(str::to_string),
                dim: e.level(host)?.dimension().id(host)?.to_string(),
                at: e.position(host)?,
            })
        })
        .collect()
}

/// Standing room on solid ground in a loaded column, closest to `y` first.
fn ground(host: &dyn ServerHost, level: LevelRef, [x, y, z]: [i32; 3], vertical: i32) -> Option<[f64; 3]> {
    let air = |y: i32| Some(host.block_states().is_air(level.block_state(host, [x, y, z])?).unwrap_or(false));
    air(y)?;
    for step in 0..=vertical * 2 {
        let at = y + if step % 2 == 0 { step / 2 } else { -(step + 1) / 2 };
        if air(at) != Some(true) || air(at + 1) != Some(true) {
            continue;
        }
        let Some(below) = level.block_state(host, [x, at - 1, z]) else { continue };
        let solid = level.block_shape(host, below, [x, at - 1, z], BlockShapeKind::Collision).is_some_and(|b| b.iter().any(|b| b[4] >= 0.99 && b[3] - b[0] >= 0.99 && b[5] - b[2] >= 0.99));
        if solid {
            return Some([f64::from(x) + 0.5, f64::from(at), f64::from(z) + 0.5]);
        }
    }
    None
}
fn free(host: &dyn ServerHost, level: LevelRef, [x, y, z]: [f64; 3]) -> bool {
    level.can_spawn_entities_in_chunk(host, [(x.floor() as i32) >> 4, (z.floor() as i32) >> 4]) == Some(true)
        && level.entities_in(host, [x - 0.5, y, z - 0.5], [x + 0.5, y + 2.0, z + 0.5]).is_some_and(|e| e.is_empty())
}
pub(super) fn around(host: &dyn ServerHost, level: LevelRef, center: Position, min: i32, max: i32, vertical: i32) -> Option<[f64; 3]> {
    for _ in 0..6 {
        let angle = unit() * std::f64::consts::TAU;
        let d = f64::from(min) + unit() * f64::from((max - min).max(0));
        let cell = [center[0] + angle.cos() * d, center[1], center[2] + angle.sin() * d].map(|v| v.floor() as i32);
        if let Some(at) = ground(host, level, cell, vertical).filter(|at| free(host, level, *at)) {
            return Some(at);
        }
    }
    None
}

pub(super) fn put_roamer(host: &mut dyn ServerHost, level: LevelRef, at: [f64; 3], r: &Roamer, visitor: bool, spawner: Option<&str>) -> Option<u32> {
    let e = level.spawn_mob(host, api::KIND, at, mod_api::SpawnReason::MobSummoned)?;
    let mut marker = json!({"type":"league","visitor":visitor,"roaming":r.key});
    if let Some(s) = spawner {
        marker["spawner"] = json!(s);
    }
    api::initialize(host, e.id(), league::ROAMING, r.level, marker, Some(r.name.clone()));
    Some(e.id())
}

pub(super) fn has_card(host: &dyn ServerHost, player: u128) -> bool {
    host.player(player).and_then(|p| p.inventory_slots(host)).unwrap_or_default().iter().any(|(_, s)| s.item().id(host).to_string() == league::CARD)
}

/// The strongest Pokémon carried, held down to the player's level cap.
fn strength(host: &mut dyn ServerHost, player: u128) -> Option<u32> {
    let level = api::load(host, player).iter().map(|m| m.level).max()?;
    Some(level.min(league::cap_of(player).unwrap_or(100)))
}

fn spawn_for(host: &mut dyn ServerHost, player: u128, keys: &mut Vec<Encounter>, all: &mut Vec<Wanderer>, c: &api::Config) {
    let Some(p) = host.player(player) else { return };
    if p.is_spectator(&*host) != Some(false) || p.entity().is_alive(&*host) != Some(true) || api::in_battle(player) {
        return;
    }
    let Some((dim, pos)) = location(&*host, player) else { return };
    let count = all.iter().filter(|w| w.dim == dim && distance(w.at, pos) <= NEAR).count() + keys.iter().filter(|k| k.4 && k.2 == dim && distance(k.3, pos) <= NEAR).count();
    let (wait, chance) = pace(c, count);
    if memory(|m| *m.next.entry(player).or_insert(now() + 100) > now()) {
        return;
    }
    memory(|m| m.next.insert(player, now() + wait));
    let total = all.len() + keys.iter().filter(|k| k.4).count();
    if count >= c.leagueMaxPerPlayer as usize || total >= c.leagueMaxTotal as usize || unit() >= chance || !dimension_allowed(c, &dim) || c.leagueNeedsCard && !has_card(&*host, player) {
        return;
    }
    let Some(level) = p.level(&*host) else { return };
    if !api::rule(&*host, level, api::DO_POKEMON_SPAWNING, true) {
        return;
    }
    let Some(at) = around(&*host, level, pos, c.leagueDistanceMin, c.leagueDistanceMax, c.leagueDistanceVertical) else { return };
    let cell = at.map(|v| v.floor() as i32);
    if blocks::repelled(&dim, cell) {
        return;
    }
    let biome = level.biome_at(&*host, cell).unwrap_or_default();
    let (Some(data), Some(want)) = (p.persistent_data(&*host), strength(host, player)) else { return };
    let in_tag = |tag: &str| level.biome_in_tag(&*host, &biome, tag) == Some(true);
    if !biome_allowed(c, &in_tag) {
        return;
    }
    // The next league trainer first, then someone of the region.
    if let Some(next) = league::wanted(&data) {
        let there = keys.iter().any(|k| k.1 == next && k.2 == dim && distance(k.3, pos) <= NEAR);
        if !there && unit() < 0.35 {
            if let Some(e) = league::put(host, player, level, &dim, at, next) {
                keys.push(e);
            }
            return;
        }
    }
    let record = Record::read(&data);
    let mut options = roaming::candidates(want, range(c, want), &league::series(&data), &biome, &in_tag, &record, league::freeroam(&data));
    let unique = f64::from(c.leagueUniqueRadius);
    options.retain(|(r, _)| !all.iter().any(|w| w.key == r.key && w.dim == dim && distance(w.at, at) <= unique));
    let Some(r) = roaming::pick(&options, unit()) else { return };
    if let Some(id) = put_roamer(host, level, at, &r, true, None) {
        all.push(Wanderer { id, key: r.key, visitor: true, spawner: None, dim, at });
    }
}

fn run_spawners(host: &mut dyn ServerHost, ready: Vec<blocks::Ready>, all: &mut Vec<Wanderer>, keys: &mut Vec<Encounter>, c: &api::Config) {
    let near = f64::from(c.leagueDistanceMax) * 2.0 / 3.0;
    for b in ready {
        let name = blocks::text(&b.at);
        let center = [f64::from(b.at.1[0]) + 0.5, f64::from(b.at.1[1]) + 1.0, f64::from(b.at.1[2]) + 0.5];
        // One trainer at a time, standing on the block.
        if all.iter().any(|w| w.spawner.as_deref() == Some(&name)) || keys.iter().any(|k| k.2 == b.at.0 && distance(k.3, center) < 3.0) {
            continue;
        }
        let wait = memory(|m| *m.spawner.entry(name.clone()).or_insert(0));
        if wait > now() {
            continue;
        }
        let who = host
            .players()
            .server_players()
            .into_iter()
            .filter_map(|p| Some((location(&*host, p.uuid())?, p)))
            .filter(|((dim, _), p)| *dim == b.at.0 && p.is_spectator(&*host) == Some(false))
            .map(|((_, pos), p)| (distance(pos, center), p))
            .filter(|(d, _)| *d <= near)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, p)) = who else { continue };
        memory(|m| m.spawner.insert(name.clone(), now() + if b.forced { 20 } else { c.leagueSpawnInterval as u64 }));
        if !b.forced && unit() >= f64::from(c.leagueSpawnPercent) / 100.0 {
            continue;
        }
        let Some(level) = host.level(&b.at.0) else { continue };
        let [x, y, z] = b.at.1;
        let clear = [y + 1, y + 2].into_iter().all(|h| level.block_state(&*host, [x, h, z]).and_then(|s| host.block_states().is_air(s)) == Some(true));
        if !clear || !free(&*host, level, center) {
            continue;
        }
        let (Some(data), Some(want)) = (p.persistent_data(&*host), strength(host, p.uuid())) else { continue };
        let record = Record::read(&data);
        let item = &b.items[api::rand(b.items.len() as u32) as usize];
        if item == league::CARD {
            if let Some(next) = league::wanted(&data) {
                if let Some(e) = league::put(host, p.uuid(), level, &b.at.0, center, next) {
                    keys.push(e);
                }
            }
            continue;
        }
        // A spawner ignores the biome: the item alone decides who comes.
        let mut options: Vec<(Roamer, f64)> = vec![];
        for kind in KINDS.iter().enumerate().filter(|(_, k)| k.item == *item).map(|(i, _)| i) {
            options.extend(roaming::of_kind(kind, want, range(c, want), &record));
        }
        let extras = roaming::extras();
        options.extend(extras.iter().flat_map(|e| &e.list).filter(|r| r.item.as_ref() == Some(item) && record.allows(r)).map(|r| (r.clone(), r.weight.max(0.001))));
        let Some(r) = roaming::pick(&options, unit()) else { continue };
        if let Some(id) = put_roamer(host, level, center, &r, true, Some(&name)) {
            all.push(Wanderer { id, key: r.key, visitor: true, spawner: Some(name), dim: b.at.0, at: center });
        }
    }
}

/// Removes trainers nobody has been close to for a while.
fn leave(host: &mut dyn ServerHost, all: &mut Vec<Wanderer>, keys: &mut Vec<Encounter>, enabled: bool, limit: u64) {
    let players: Vec<(String, Position, Option<usize>)> = host
        .players()
        .server_players()
        .into_iter()
        .filter_map(|p| {
            let (dim, pos) = location(&*host, p.uuid())?;
            Some((dim, pos, p.persistent_data(&*host).and_then(|d| league::wanted(&d))))
        })
        .collect();
    let mut gone = |id: u32, wanted: bool| {
        if api::npc_in_battle(id) || enabled && wanted {
            memory(|m| m.seen.insert(id, now()));
            return false;
        }
        let last = memory(|m| *m.seen.entry(id).or_insert(now()));
        if enabled && now().saturating_sub(last) < limit {
            return false;
        }
        if let Some(e) = host.entity(id) {
            e.discard(host);
        }
        api::remove_visitor(id);
        memory(|m| m.seen.remove(&id));
        true
    };
    all.retain(|w| !w.visitor || !gone(w.id, players.iter().any(|(d, p, _)| *d == w.dim && distance(*p, w.at) <= SEEN)));
    keys.retain(|(id, i, dim, at, visitor)| !visitor || !gone(*id, players.iter().any(|(d, p, next)| d == dim && *next == Some(*i) && distance(*p, *at) <= NEAR)));
}

/// A trainer that keeps seeing a fitting player asks for a battle by itself.
fn sight(host: &mut dyn ServerHost, all: &[Wanderer], keys: &[Encounter], c: &api::Config) {
    let reach = f64::from(c.leagueSightDistance);
    let mut looking = vec![];
    let trainers = all
        .iter()
        .filter_map(|w| Some((w.id, w.key.clone(), None, roaming::level(&w.key)?, w.dim.as_str(), w.at)))
        .chain(keys.iter().filter(|k| k.4 && k.1 != usize::MAX).map(|k| (k.0, league::rest_key(k.1), Some(k.1), league::level(k.1), k.2.as_str(), k.3)));
    for (id, key, index, level, dim, at) in trainers {
        if api::npc_in_battle(id) || api::npc_in_dialogue(id) {
            continue;
        }
        for p in host.players().server_players() {
            let player = p.uuid();
            let Some((d, pos)) = location(&*host, player) else { continue };
            if d != dim || distance(pos, at) > reach || api::in_battle(player) || api::player_in_dialogue(player) || resting(player, &key) {
                continue;
            }
            if p.is_spectator(&*host) != Some(false) || p.is_creative(&*host) != Some(false) || p.entity().is_alive(&*host) != Some(true) {
                continue;
            }
            let Some(data) = p.persistent_data(&*host) else { continue };
            let willing = match index {
                Some(i) => league::wanted(&data) == Some(i),
                None => roaming::get(&key).is_some_and(|r| Record::read(&data).allows(&r)),
            };
            let team = api::load(host, player);
            let Some(best) = team.iter().filter(|m| m.hp > 0).map(|m| m.level).max() else { continue };
            let cap = league::cap_of(player).unwrap_or(100);
            if !willing || best.abs_diff(level) > c.leagueSightLevels as u32 || team.iter().any(|m| m.level > cap) {
                continue;
            }
            let eye = |p: Position| [p[0], p[1] + 1.6, p[2]];
            let Some(world) = p.level(&*host) else { continue };
            if world.clip(&*host, eye(at), eye(pos), ClipBlock::Collider, ClipFluid::None).is_none_or(|h| !h.miss) {
                continue;
            }
            looking.push((id, player));
        }
    }
    let ready: Vec<(u32, u128)> = memory(|m| {
        m.sight.retain(|k, _| looking.contains(k));
        for k in &looking {
            m.sight.entry(*k).or_insert(now());
        }
        let due: Vec<_> = m.sight.iter().filter(|(_, t)| now() - **t >= c.leagueSightTicks as u64).map(|(k, _)| *k).collect();
        for k in &due {
            m.sight.remove(k);
        }
        due
    });
    for (npc, player) in ready {
        if !api::in_battle(player) && !api::npc_in_battle(npc) {
            league::challenge(host, player, npc);
        }
    }
}

/// While the card is in the hand: who is next, how far, and which way to turn.
fn guide(host: &mut dyn ServerHost, keys: &[Encounter]) {
    for p in host.players().server_players() {
        let holding = host.living(p.entity()).and_then(|l| l.hand_item(&*host, mod_api::Hand::Main)).is_some_and(|s| s.item().id(&*host).to_string() == league::CARD);
        if !holding {
            continue;
        }
        let Some((dim, pos)) = location(&*host, p.uuid()) else { continue };
        let Some(next) = p.persistent_data(&*host).and_then(|d| league::wanted(&d)) else { continue };
        let target = keys.iter().filter(|k| k.1 == next && k.2 == dim).min_by(|a, b| distance(a.3, pos).total_cmp(&distance(b.3, pos)));
        let Some(k) = target else { continue };
        let yaw = p.entity().rotation(&*host).map_or(0.0, |r| f64::from(r[0]));
        let line = format!("{}  {}  ·  {:.0} m", arrow(k.3[0] - pos[0], k.3[2] - pos[2], yaw), league::name(next), distance(k.3, pos));
        let _ = p.action_bar(host, Text::literal(line));
    }
}
fn arrow(dx: f64, dz: f64, yaw: f64) -> &'static str {
    let turn = ((-dx).atan2(dz).to_degrees() - yaw).rem_euclid(360.0);
    ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"][((turn + 22.5) / 45.0) as usize % 8]
}

pub(super) fn tick(host: &mut dyn ServerHost) {
    let now = NOW.fetch_add(1, Ordering::Relaxed) + 1;
    let enabled = api::enabled();
    let ready = blocks::tick(host, now);
    if enabled || now == 100 {
        speech::tick(host, now);
    }
    super::association::tick(host, now, enabled);
    if now % 20 != 0 {
        return;
    }
    league::refresh_all(host);
    let mut keys = league::trainers(&*host);
    let mut all = wanderers(&*host);
    if !enabled && keys.is_empty() && all.is_empty() {
        return;
    }
    let c = api::settings();
    leave(host, &mut all, &mut keys, enabled, c.leagueDespawnTicks as u64);
    if !enabled {
        return;
    }
    league::approach(host);
    if api::spawning_enabled() {
        for p in host.players().server_players() {
            spawn_for(host, p.uuid(), &mut keys, &mut all, &c);
        }
        run_spawners(host, ready, &mut all, &mut keys, &c);
    }
    guide(host, &keys);
    if c.leagueSight {
        sight(host, &all, &keys, &c);
    }
}

/// Markers for the card's map.
pub(super) fn markers(host: &dyn ServerHost, dim: &str, pos: Position, record: &Record) -> Vec<Value> {
    wanderers(host)
        .into_iter()
        .filter(|w| w.dim == dim && distance(w.at, pos) <= SEEN)
        .filter_map(|w| {
            let r = roaming::get(&w.key)?;
            Some(json!({"roam":true,"beaten":record.defeats(&w.key) > 0,"kind":r.kind,"label":format!("{} · {}", r.name, r.level),"dx":w.at[0]-pos[0],"dz":w.at[2]-pos[2],"xyz":w.at.map(|v| v.floor() as i32)}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawning_slows_down_as_the_area_fills() {
        let c = api::Config::default();
        assert_eq!(pace(&c, 0), (180, 0.85));
        let (wait, chance) = pace(&c, 12);
        assert!(wait == 2400 && (chance - 0.10).abs() < 1e-9);
        assert_eq!(pace(&c, 50).0, 2400);
        assert!(pace(&c, 6).0 > 180 && pace(&c, 6).0 < 2400);
        assert_eq!((range(&c, 8), range(&c, 100)), (4, 25));
    }

    #[test]
    fn dimension_and_biome_lists() {
        let mut c = api::Config::default();
        assert!(dimension_allowed(&c, "minecraft:overworld") && !dimension_allowed(&c, "minecraft:the_nether"));
        c.leagueDimensions = String::new();
        c.leagueDimensionsBlocked = "minecraft:the_end, other:place".into();
        assert!(dimension_allowed(&c, "minecraft:the_nether") && !dimension_allowed(&c, "minecraft:the_end") && !dimension_allowed(&c, "other:place"));
        let river = |t: &str| t == "minecraft:is_river";
        assert!(biome_allowed(&c, &river));
        c.leagueBiomes = "#minecraft:is_forest".into();
        assert!(!biome_allowed(&c, &river));
        c.leagueBiomes = "#minecraft:is_forest,minecraft:is_river".into();
        assert!(biome_allowed(&c, &river));
        c.leagueBiomesBlocked = "minecraft:is_river".into();
        assert!(!biome_allowed(&c, &river));
    }

    #[test]
    fn arrow_turns_with_the_player() {
        // Yaw 0 looks at +Z, yaw 90 at -X.
        assert_eq!(arrow(0.0, 10.0, 0.0), "↑");
        assert_eq!(arrow(-10.0, 0.0, 0.0), "→");
        assert_eq!(arrow(-10.0, 0.0, 90.0), "↑");
        assert_eq!(arrow(10.0, 0.0, 0.0), "←");
        assert_eq!(arrow(0.0, -10.0, 0.0), "↓");
        assert_eq!(arrow(-10.0, 10.0, 0.0), "↗");
    }

    #[test]
    fn signature_items_are_known() {
        for k in KINDS {
            assert!(signature(k.item));
        }
        assert!(signature(league::CARD) && !signature("minecraft:dirt"));
    }
}
