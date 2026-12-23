//! Natural spawning: PlayerSpawner's cadence and zone, Spawner.calculateSpawnActionsForArea's cap,
//! CobblemonSpawningZoneGenerator's zone and influence detectors (influence.rs: habitat blocks, slathered saccharine
//! logs), AreaSpawnablePositionResolver with the grounded, seafloor, lavafloor, submerged and surface calculators
//! (height and depth included), SpawnDetail conditions, FlatSpawnablePositionWeightedSelector's choice,
//! PokemonHerdSpawnDetail (herds and their alpha leaders) and PlayerLevelRangeInfluence's levels, over spawns.json
//! (tools/convert_spawns.py). The same selection serves FixedAreaSpawner (Poké Snacks, activated habitats: `run_area`).
//! Also CobblemonAgingDespawner for every wild Pokémon entity, the wild AI (wild.rs) and /checkspawn, /spawnpokemon,
//! /spawnpokemonfrompool. Fishing spawns are in fishing.rs, bait effects in bait.rs, the habitat block in habitat.rs,
//! spawn rules in rules.rs, alphas and sizes in alpha.rs, the battle callbacks (alpha drops, Burmy) in callbacks.rs.
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::sync::{Mutex, OnceLock};

use mod_api::{BlockKey, BlockShapeKind, Host, LevelRef, LightLayer, ServerHost, SpawnReason, Text};
use serde_json::Value;

use crate::party::{self, rand};

pub mod alpha;
pub mod bait;
pub mod best_config;
pub mod callbacks;
pub mod fishing;
pub mod habitat;
pub mod habitat_client;
mod habitat_pools;
pub mod influence;
mod rules;
mod spawn_rules_data;
mod solidity;
pub use solidity::capture_state_solidity;
pub(crate) use solidity::state_solidity;
pub(crate) mod spawns;
pub mod wild;

use influence::{What, Zonal};

/// The area calculators in registration order (first that fits wins); weighed by best_config::type_weight.
const TYPES: [&str; 5] = ["grounded", "seafloor", "lavafloor", "submerged", "surface"];
/// Cobblemon config, spawningZoneDiameter.
#[allow(non_snake_case)]
fn ZONE() -> i32 {
    let c = crate::config::get();
    c.spawningZoneDiameter
}
/// Cobblemon config, spawningZoneHeight.
#[allow(non_snake_case)]
fn ZONE_HEIGHT() -> i32 {
    let c = crate::config::get();
    c.spawningZoneHeight
}
/// Cobblemon config, minimumSpawningZoneDistanceFromPlayer.
#[allow(non_snake_case)]
fn MIN_DIST() -> f64 {
    let c = crate::config::get();
    c.minimumSpawningZoneDistanceFromPlayer
}
/// Cobblemon config, maximumSpawningZoneDistanceFromPlayer.
#[allow(non_snake_case)]
fn MAX_DIST() -> f64 {
    let c = crate::config::get();
    c.maximumSpawningZoneDistanceFromPlayer
}
/// Cobblemon config, ticksBetweenSpawnAttempts.
#[allow(non_snake_case)]
fn TICKS_BETWEEN() -> i32 {
    let c = crate::config::get();
    (c.ticksBetweenSpawnAttempts as i32).max(1)
}
/// Cobblemon config, maximumSpawnsPerPass.
#[allow(non_snake_case)]
fn MAX_SPAWNS() -> usize {
    let c = crate::config::get();
    c.maximumSpawnsPerPass.max(0) as usize
}
/// Cobblemon config minimumDistanceBetweenEntities.
#[allow(non_snake_case)]
fn ENTITY_GAP() -> f64 {
    crate::config::get().minimumDistanceBetweenEntities
}
/// Cobblemon config, maxVerticalCorrectionBlocks.
#[allow(non_snake_case)]
fn MAX_CORRECTION() -> i32 {
    let c = crate::config::get();
    c.maxVerticalCorrectionBlocks
}
#[allow(non_snake_case)]
fn POKEMON_PER_CHUNK() -> f64 {
    let c = crate::config::get();
    c.pokemonPerChunk
}
/// Cobblemon config, maxNearbyBlocksHorizontalRange.
#[allow(non_snake_case)]
fn NEARBY_H() -> i32 {
    let c = crate::config::get();
    c.maxNearbyBlocksHorizontalRange
}
/// Cobblemon config, maxNearbyBlocksVerticalRange.
#[allow(non_snake_case)]
fn NEARBY_V() -> i32 {
    let c = crate::config::get();
    c.maxNearbyBlocksVerticalRange
}
const MAX_VERTICAL_SPACE: i32 = 8; // maxVerticalSpace
const OUT_TAG: &str = party::sendout::OUT_TAG;
/// SaccharineLogSlatheredInfluence.SACCHARINE_LOG_SLATHERED_MARKER.
pub(crate) const HONEY_MARKER: &str = "saccharine_log_slathered";

pub(crate) fn details() -> &'static [Value] {
    static D: OnceLock<Vec<Value>> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(spawns::JSON).unwrap_or_default())
}

fn rand_f() -> f64 {
    rand(1 << 24) as f64 / (1u32 << 24) as f64
}

/// Which spawner runs an attempt (what SpawningCondition.isPokeSnack and HabitatBlockEntity.affectSpawnable ask).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Spawner {
    Player,
    Snack,
    /// An activated habitat block's own FixedAreaSpawner, by the block's position.
    Habitat([i32; 3]),
    Fishing,
}

/// Ticks until each player's next attempt (PlayerSpawner.ticksUntilNextSpawn starts at 100).
static TIMERS: Mutex<Vec<(u128, i32)>> = Mutex::new(vec![]);
/// Wild Pokémon entities in loaded levels, for the despawner.
static TRACKED: Mutex<Vec<u32>> = Mutex::new(vec![]);

pub fn joined(kind: &str, entity: u32) {
    if kind.starts_with("cobblemon:") && !kind.starts_with("cobblemon:thrown_") {
        TRACKED.lock().unwrap().push(entity);
    }
}

pub fn left(entity: u32) {
    TRACKED.lock().unwrap().retain(|&e| e != entity);
    wild::left(entity);
}

fn is_pokemon(host: &dyn Host, e: mod_api::EntityRef) -> bool {
    e.kind(host).map(|k| k.id(host)).is_some_and(|k| k.starts_with("cobblemon:") && !k.starts_with("cobblemon:thrown_"))
}

pub fn tick(host: &mut dyn ServerHost) {
    let players = host.players().server_players();
    let due: Vec<u128> = {
        let mut t = TIMERS.lock().unwrap();
        t.retain(|(u, _)| players.iter().any(|p| p.uuid() == *u));
        let mut due = vec![];
        for p in &players {
            let i = t.iter().position(|(u, _)| *u == p.uuid()).unwrap_or_else(|| {
                t.push((p.uuid(), 100));
                t.len() - 1
            });
            t[i].1 -= 1;
            if t[i].1 <= 0 {
                t[i].1 = TICKS_BETWEEN();
                due.push(p.uuid());
            }
        }
        due
    };
    // ServerPlayerMixin.cobblemon$canSpawn: config enableSpawning and the doPokemonSpawning rule; despawning still runs.
    let due: Vec<u128> = due.into_iter()
        .filter(|&p| crate::config::get().enableSpawning && host.player(p).and_then(|p| p.level(&*host)).is_some_and(|l| {
            crate::gamerules::get(&*host, l, crate::gamerules::DO_POKEMON_SPAWNING, true)
                && !l.dimension().id(&*host).is_some_and(|d| crate::config::get().worldSpawningBlocklist.iter().any(|b| *b == d.to_string()))
        }))
        .collect();
    for p in due {
        if host.player(p).and_then(|p| p.is_spectator(&*host)) == Some(false) {
            spawn_for(host, p, MAX_SPAWNS());
        }
    }
    despawn(host);
    habitat::tick(host);
    influence::tick(host);
    let ids = TRACKED.lock().unwrap().clone();
    let wild: Vec<u32> = ids.into_iter()
        .filter(|&id| host.entity(id).is_some_and(|e| !e.tags(&*host).unwrap_or_default().iter().any(|t| t == OUT_TAG)))
        .collect();
    wild::tick(host, &wild);
}

/// CobblemonAgingDespawner with its config defaults; age is the entity's tick count.
#[allow(non_snake_case)]
fn should_despawn(age: i32, closest: f64) -> bool {
    let c = crate::config::get();
    let (NEAR, FAR, MIN_AGE, MAX_AGE) = (c.despawnerNearDistance, c.despawnerFarDistance, c.despawnerMinAgeTicks, c.despawnerMaxAgeTicks);
    if age < MIN_AGE || closest < NEAR {
        return false;
    }
    age > MAX_AGE || closest > FAR || age as f64 > (1.0 - (closest - NEAR) / (FAR - NEAR)) * (MAX_AGE - MIN_AGE) as f64
}

fn despawn(host: &mut dyn ServerHost) {
    let ids = TRACKED.lock().unwrap().clone();
    for id in ids {
        let Some(e) = host.entity(id) else {
            left(id);
            continue;
        };
        let (Some(age), Some(pos), Some(level)) = (e.tick_count(&*host), e.position(&*host), e.level(&*host)) else { continue };
        // Checked every tick in Cobblemon too; the cheap age test goes first.
        if age < crate::config::get().despawnerMinAgeTicks || crate::battle::wild::entity_in_battle(id) || crate::capture::busy(id) || e.is_passenger(&*host) == Some(true) {
            continue;
        }
        if e.tags(&*host).unwrap_or_default().iter().any(|t| t == OUT_TAG) || host.mob(e).and_then(|m| m.persistence_required(&*host)) != Some(false) {
            continue;
        }
        let closest = level.online_players(&*host).unwrap_or_default().iter()
            .filter_map(|p| p.entity().position(&*host))
            .map(|q| dist(pos, q))
            .fold(f64::MAX, f64::min);
        if should_despawn(age, closest) {
            e.discard(host);
            left(id);
        }
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn dist_i(a: [i32; 3], b: [i32; 3]) -> f64 {
    // Saved POIs can be millions of blocks away on the same axis.
    let delta = |i: usize| f64::from(a[i]) - f64::from(b[i]);
    (delta(0).powi(2) + delta(1).powi(2) + delta(2).powi(2)).sqrt()
}

/// A spawnable position: `p` is the floor block (grounded, seafloor, lavafloor), the fluid block (submerged) or the
/// fluid's top block (surface). `kind` indexes TYPES.
pub(crate) struct Spot {
    pub p: [i32; 3],
    pub kind: usize,
    pub light: i32,
    pub sky: i32,
    pub see_sky: bool,
    pub biome: String,
    pub base: BlockKey,
    pub fluid: Option<String>,
    /// SubmergedSpawnablePosition.fluid.isSource.
    pub source: bool,
    pub nearby: Vec<BlockKey>,
    /// AreaSpawnablePosition.height: the space above, and SubmergedSpawnablePosition/SurfaceSpawnablePosition.depth.
    pub height: i32,
    pub depth: i32,
    /// SpawnablePosition.markers (SaccharineLogSlatheredInfluence.affectSpawnablePosition).
    pub markers: Vec<&'static str>,
    /// The attempt's zone influences that apply here (ConditionalSpawningZoneInfluence.appliesTo), by index.
    pub on: Vec<usize>,
}

/// One zone block as SpawningZone.BlockData keeps it, plus what the calculators ask of it.
struct Cell {
    b: BlockKey,
    fluid: Option<String>,
    /// isWaterCondition / isLavaCondition: a source of that fluid.
    water: bool,
    lava: bool,
    /// fluidState.is(WATER / LAVA), source or not.
    water_any: bool,
    lava_any: bool,
    source: bool,
    solid: bool,
    air: bool,
    light: i32,
    sky: i32,
}

/// The zone: cells x-major, then y, then z; `None` is out of bounds or unloaded, which Cobblemon reads as stone.
struct Zone {
    base: [i32; 3],
    /// length (x), height (y), width (z).
    size: [i32; 3],
    cells: Vec<Option<Cell>>,
    sky_level: Vec<i32>,
}

impl Zone {
    fn idx(&self, p: [i32; 3]) -> Option<usize> {
        let (x, y, z) = (p[0] - self.base[0], p[1] - self.base[1], p[2] - self.base[2]);
        ((0..self.size[0]).contains(&x) && (0..self.size[1]).contains(&y) && (0..self.size[2]).contains(&z))
            .then(|| ((x * self.size[1] + y) * self.size[2] + z) as usize)
    }
    fn at(&self, p: [i32; 3]) -> Option<&Cell> {
        self.idx(p).and_then(|i| self.cells[i].as_ref())
    }
    /// SpawningZone.canSeeSky, false out of bounds.
    fn see_sky(&self, p: [i32; 3]) -> bool {
        self.idx(p).is_some() && p[1] >= self.sky_level[((p[0] - self.base[0]) * self.size[2] + p[2] - self.base[2]) as usize]
    }
    /// SpawningZone.heightSpace.
    fn height_space(&self, p: [i32; 3], cond: impl Fn(Option<&Cell>) -> bool, max: i32) -> i32 {
        let mut space = 1;
        while space <= max {
            let y = p[1] + space;
            if y >= self.base[1] + self.size[1] || !cond(self.at([p[0], y, p[2]])) {
                return space;
            }
            space += 1;
        }
        space
    }
    /// SpawningZone.depthSpace.
    fn depth_space(&self, p: [i32; 3], cond: impl Fn(Option<&Cell>) -> bool, max: i32) -> i32 {
        let mut space = 1;
        while space <= max {
            let y = p[1] - space;
            if y < self.base[1] || !cond(self.at([p[0], y, p[2]])) {
                return space;
            }
            space += 1;
        }
        space
    }
}

/// What one attempt reads from the world, read once.
pub(crate) struct Ctx<'a> {
    host: &'a dyn Host,
    level: LevelRef,
    day_time: i64,
    raining: bool,
    thundering: bool,
    seed: i64,
    dim: String,
    /// The attempt's spawner is a Poké Snack's (isPokeSnack).
    snack: bool,
    ids: HashMap<BlockKey, String>,
    tags: HashMap<(BlockKey, String), bool>,
    fluid_tags: HashMap<(String, String), bool>,
    biome_tags: HashMap<(String, String), bool>,
    structures: HashMap<[i32; 3], Vec<String>>,
    structure_tags: HashMap<(String, String), bool>,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(host: &'a dyn Host, level: LevelRef) -> Self {
        Ctx {
            host,
            level,
            day_time: level.day_time(host).unwrap_or(0),
            raining: level.is_raining(host).unwrap_or(false),
            thundering: level.is_thundering(host).unwrap_or(false),
            seed: level.seed(host).unwrap_or(0),
            dim: level.dimension().id(host).map(|d| d.as_str().to_owned()).unwrap_or_default(),
            snack: false,
            ids: HashMap::new(),
            tags: HashMap::new(),
            fluid_tags: HashMap::new(),
            biome_tags: HashMap::new(),
            structures: HashMap::new(),
            structure_tags: HashMap::new(),
        }
    }

    fn id(&mut self, b: BlockKey) -> &str {
        let host = self.host;
        self.ids.entry(b).or_insert_with(|| b.id(host))
    }

    fn block_fits(&mut self, cond: &str, b: BlockKey) -> bool {
        match cond.strip_prefix('#') {
            Some(tag) => {
                let host = self.host;
                *self.tags.entry((b, tag.to_owned())).or_insert_with(|| host.block_in_tag(b, tag).unwrap_or(false))
            }
            None => self.id(b) == cond,
        }
    }

    fn fluid_fits(&mut self, cond: &str, fluid: &str) -> bool {
        match cond.strip_prefix('#') {
            Some(tag) => {
                let host = self.host;
                *self.fluid_tags.entry((fluid.to_owned(), tag.to_owned())).or_insert_with(|| host.fluid_in_tag(fluid, tag).unwrap_or(false))
            }
            None => cond == fluid,
        }
    }

    fn biome_fits(&mut self, cond: &str, biome: &str) -> bool {
        match cond.strip_prefix('#') {
            Some(tag) => {
                let (host, level) = (self.host, self.level);
                *self.biome_tags.entry((biome.to_owned(), tag.to_owned())).or_insert_with(|| level.biome_in_tag(host, biome, tag).unwrap_or(false))
            }
            None => cond == biome,
        }
    }

    fn structures_fit(&mut self, p: [i32; 3], want: &[Value]) -> bool {
        let (host, level) = (self.host, self.level);
        let here = self.structures.entry(p).or_insert_with(|| {
            level.structures_at(host, p).unwrap_or_default().into_iter().filter(|s| s.in_piece).map(|s| s.structure).collect()
        });
        let cache = &mut self.structure_tags;
        structure_matches(want, here, |id, tag| {
            *cache.entry((id.to_owned(), tag.to_owned())).or_insert_with(|| {
                host.registry_entry("minecraft:worldgen/structure", id)
                    .and_then(|entry| host.registry_entry_in_tag(&entry, tag)) == Some(true)
            })
        })
    }
}

/// An unbound tag never widens a positive condition and never triggers an anticondition.
fn structure_matches(want: &[Value], here: &[String], mut in_tag: impl FnMut(&str, &str) -> bool) -> bool {
    want.iter().filter_map(Value::as_str).any(|cond| match cond.strip_prefix('#') {
        Some(tag) => !tag.is_empty() && here.iter().any(|id| in_tag(id, tag)),
        None => here.iter().any(|id| id == cond),
    })
}

#[test]
fn optional_structure_tags_require_a_matching_piece() {
    let here = ["cobblemon:ruins/rooted_arch_ruins".to_owned()];
    let tag = [Value::from("#cobblemon:ruins/arch")];
    assert!(!structure_matches(&tag, &[], |_, _| true));
    assert!(!structure_matches(&tag, &here, |_, _| false));
    assert!(structure_matches(&tag, &here, |id, name| id == here[0] && name == "cobblemon:ruins/arch"));
    assert!(!structure_matches(&[Value::from("#aether:dungeons")], &here, |_, name| name == "cobblemon:ruins/arch"));
    assert!(structure_matches(&[tag[0].clone(), Value::from(here[0].clone())], &here, |_, _| false));
}

#[test]
fn optional_structure_spawns_keep_their_conditions() {
    let count = |tag: &str| details().iter().filter(|d| {
        d["c"].as_array().is_some_and(|conditions| conditions.iter().any(|c| {
            c["structures"].as_array().is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(tag)))
        }))
    }).count();
    assert_eq!(count("#aether:dungeons"), 29);
    assert_eq!(count("#cobblemon:ruins/arch"), 6);
}

/// TimeRange.timeRanges, or "a-b,c-d".
pub(crate) fn time_ranges(name: &str) -> Vec<(i64, i64)> {
    match name {
        "any" => vec![(0, 23999)],
        "day" => vec![(23460, 23999), (0, 12541)],
        "night" => vec![(12542, 23459)],
        "morning" => vec![(23000, 23999), (0, 4999)],
        "noon" => vec![(5000, 6999)],
        "afternoon" => vec![(7000, 12999)],
        "evening" => vec![(13000, 16999)],
        "midnight" => vec![(17000, 18999)],
        "predawn" => vec![(19000, 22999)],
        "dawn" => vec![(22300, 23999), (0, 166)],
        "dusk" => vec![(11834, 13701)],
        "twilight" => vec![(11834, 13701), (22300, 23999), (0, 166)],
        _ => name.split(',').filter_map(|r| {
            let mut it = r.split('-').map(|n| n.trim().parse::<i64>().ok());
            let a = it.next()??;
            Some((a, it.next().flatten().unwrap_or(a)))
        }).collect(),
    }
}

/// WorldgenRandom.seedSlimeChunk(x, z, seed, 987234911).nextInt(10) == 0, with Java's int overflow and LCG.
fn is_slime_chunk(seed: i64, x: i32, z: i32) -> bool {
    let s = seed
        .wrapping_add(x.wrapping_mul(x).wrapping_mul(4987142) as i64)
        .wrapping_add(x.wrapping_mul(5947611) as i64)
        .wrapping_add((z.wrapping_mul(z) as i64).wrapping_mul(4392871))
        .wrapping_add(z.wrapping_mul(389711) as i64)
        ^ 987234911;
    let mut r = (s ^ 0x5DEECE66D) & ((1 << 48) - 1);
    loop {
        r = (r.wrapping_mul(0x5DEECE66D).wrapping_add(0xB)) & ((1 << 48) - 1);
        let bits = (r >> 17) as i32;
        let v = bits % 10;
        if bits.wrapping_sub(v).wrapping_add(9) >= 0 {
            return v == 0;
        }
    }
}

/// SpawningCondition.fits + AreaTypeSpawningCondition + the grounded/seafloor/submerged/surface conditions. The
/// converter cuts each condition to the fields its position type's class has, so a key present here applies.
fn fits(c: &Value, s: &Spot, cx: &mut Ctx) -> bool {
    let num = |k: &str| c.get(k).and_then(Value::as_f64);
    let list = |k: &str| c.get(k).and_then(Value::as_array).filter(|a| !a.is_empty());
    let flag = |k: &str| c.get(k).and_then(Value::as_bool);
    if let Some(b) = list("biomes") {
        if !b.iter().filter_map(Value::as_str).any(|b| cx.biome_fits(b, &s.biome)) {
            return false;
        }
    }
    for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
        let v = s.p[i] as f64;
        if num(&format!("min{axis}")).is_some_and(|m| v < m) || num(&format!("max{axis}")).is_some_and(|m| v > m) {
            return false;
        }
    }
    if let Some(m) = list("moonPhase") {
        let phase = (cx.day_time / 24000).rem_euclid(8);
        if !m.iter().any(|v| v.as_i64() == Some(phase)) {
            return false;
        }
    }
    let out = |v: i32, lo: &str, hi: &str| num(lo).is_some_and(|m| (v as f64) < m) || num(hi).is_some_and(|m| (v as f64) > m);
    if out(s.light, "minLight", "maxLight") || out(s.sky, "minSkyLight", "maxSkyLight") {
        return false;
    }
    if out(s.height, "minHeight", "maxHeight") || out(s.depth, "minDepth", "maxDepth") {
        return false;
    }
    if flag("isPokeSnack").is_some_and(|v| v != cx.snack) || flag("fluidIsSource").is_some_and(|v| v != s.source) {
        return false;
    }
    if let Some(t) = c.get("timeRange").and_then(Value::as_str) {
        let now = cx.day_time.rem_euclid(24000);
        if !time_ranges(t).iter().any(|&(a, b)| (a..=b).contains(&now)) {
            return false;
        }
    }
    if flag("canSeeSky").is_some_and(|v| v != s.see_sky) || flag("isRaining").is_some_and(|v| v != cx.raining) || flag("isThundering").is_some_and(|v| v != cx.thundering) {
        return false;
    }
    if let Some(d) = list("dimensions") {
        if !d.iter().filter_map(Value::as_str).any(|d| d == cx.dim) {
            return false;
        }
    }
    if let Some(m) = list("markers") {
        if !m.iter().filter_map(Value::as_str).any(|m| s.markers.contains(&m)) {
            return false;
        }
    }
    if let Some(want) = list("structures") {
        if !cx.structures_fit(s.p, want) {
            return false;
        }
    }
    if let Some(f) = c.get("fluid").and_then(Value::as_str) {
        if !s.fluid.as_deref().is_some_and(|have| cx.fluid_fits(f, have)) {
            return false;
        }
    }
    if flag("isSlimeChunk") == Some(true) && !is_slime_chunk(cx.seed, s.p[0] >> 4, s.p[2] >> 4) {
        return false;
    }
    if let Some(n) = list("neededNearbyBlocks") {
        let mut ok = false;
        'outer: for cond in n.iter().filter_map(Value::as_str) {
            for &b in &s.nearby {
                if cx.block_fits(cond, b) {
                    ok = true;
                    break 'outer;
                }
            }
        }
        if !ok {
            return false;
        }
    }
    if let Some(n) = list("neededBaseBlocks") {
        if !n.iter().filter_map(Value::as_str).any(|cond| cx.block_fits(cond, s.base)) {
            return false;
        }
    }
    true
}

/// SpawnDetail.isSatisfiedBy.
fn satisfied(d: &Value, s: &Spot, cx: &mut Ctx) -> bool {
    let conds = d["c"].as_array().map(Vec::as_slice).unwrap_or_default();
    let antis = d["a"].as_array().map(Vec::as_slice).unwrap_or_default();
    (conds.is_empty() || conds.iter().any(|c| fits(c, s, cx))) && !antis.iter().any(|c| fits(c, s, cx))
}

/// SpawnablePosition.getWeight: the detail's weight times every weight multiplier whose condition fits.
fn weight(d: &Value, s: &Spot, cx: &mut Ctx) -> f64 {
    let mut w = d["w"].as_f64().unwrap_or(0.0);
    for m in d["m"].as_array().map(Vec::as_slice).unwrap_or_default() {
        if fits(&m[1], s, cx) {
            w *= m[0].as_f64().unwrap_or(1.0);
        }
    }
    w
}

fn weighted<T>(items: &[T], w: impl Fn(&T) -> f64) -> Option<usize> {
    let total: f64 = items.iter().map(&w).sum();
    if total <= 0.0 {
        return None;
    }
    let mut r = rand_f() * total;
    for (i, it) in items.iter().enumerate() {
        r -= w(it);
        if r < 0.0 {
            return Some(i);
        }
    }
    Some(items.len() - 1)
}

/// Legacy BlockState.isSolid, also used for EjectButtonBlock wall attachment.
/// An unavailable shape is different from a known empty collision shape.
pub(crate) fn block_solidity(id: &str, collision: impl FnOnce() -> Option<Vec<[f64; 6]>>) -> Option<bool> {
    solidity::override_for(id).or_else(|| collision().map(|boxes| solid_bounds(&boxes)))
}

#[test]
fn solidity_uses_shape_only_when_needed() {
    assert_eq!(block_solidity("minecraft:oak_sign", || panic!("force-on")), Some(true));
    assert_eq!(block_solidity("minecraft:snow", || panic!("force-off")), Some(false));
    assert_eq!(block_solidity("minecraft:stone", || None), None);
    assert_eq!(block_solidity("minecraft:torch", || Some(vec![])), Some(false));
    assert_eq!(block_solidity("minecraft:stone_slab", || Some(vec![[0., 0., 0., 1., 0.5, 1.]])), Some(true));
}

/// BlockBehaviour.BlockStateBase.calculateSolid tests the enclosing box, not the top
/// face or the sum of the volumes. E.g. both half slabs have the same solidity.
fn solid_bounds(boxes: &[[f64; 6]]) -> bool {
    let Some((first, rest)) = boxes.split_first() else { return false };
    let mut bounds = *first;
    for b in rest {
        for axis in 0..3 {
            bounds[axis] = bounds[axis].min(b[axis]);
            bounds[axis + 3] = bounds[axis + 3].max(b[axis + 3]);
        }
    }
    let [x, y, z, max_x, max_y, max_z] = bounds;
    let height = max_y - y;
    height >= 1.0 || ((max_x - x) + height + (max_z - z)) / 3.0 >= 0.7291666666666666
}

#[test]
fn solid_uses_collision_extent_including_disjoint_boxes() {
    assert!(!solid_bounds(&[]));
    assert!(solid_bounds(&[[0., 0., 0., 1., 0.5, 1.]]));
    assert!(solid_bounds(&[[0., 0.5, 0., 1., 1., 1.]]));
    assert!(!solid_bounds(&[[0., 0., 0., 1., 0.125, 1.]]));
    assert!(solid_bounds(&[[0.4, 0., 0.4, 0.6, 1., 0.6]]));
    assert!(solid_bounds(&[[0., 0., 0., 0.1, 0.5, 0.1], [0.9, 0., 0.9, 1., 0.5, 1.]]));
}

/// CobblemonSpawningZoneGenerator.generate: blocks, light and the sky level per column, top down.
fn zone(cx: &mut Ctx, base: [i32; 3], size: [i32; 3]) -> Zone {
    let (host, level) = (cx.host, cx.level);
    let dark = level.get_sky_darken(host).unwrap_or(0);
    let mut solidity = HashMap::new();
    let mut z = Zone { base, size, cells: Vec::with_capacity((size[0] * size[1] * size[2]) as usize), sky_level: vec![i32::MAX; (size[0] * size[2]) as usize] };
    for dx in 0..size[0] {
        for dy in 0..size[1] {
            for dz in 0..size[2] {
                let p = [base[0] + dx, base[1] + dy, base[2] + dz];
                let cell = level.block_state(host, p).map(|state| {
                    let b = state.block();
                    let fluid = level.fluid_state(host, p).filter(|f| f.amount > 0);
                    let source = fluid.as_ref().is_some_and(|f| f.source);
                    let fluid = fluid.map(|f| f.fluid.id(host));
                    let water_any = fluid.as_deref().is_some_and(|f| cx.fluid_fits("#minecraft:water", f));
                    let lava_any = fluid.as_deref().is_some_and(|f| cx.fluid_fits("#minecraft:lava", f));
                    let id = cx.id(b).to_owned();
                    // Cache the live legacy bit for this zone only.
                    let solid = *solidity.entry(state).or_insert_with(|| {
                        state_solidity(&id, state, || host.block_state_string(state), || {
                            level.block_shape(host, state, p, BlockShapeKind::Collision)
                        }).unwrap_or(false)
                    });
                    // SpawnablePositionCalculator.isAirCondition: air, or not solid, not water and not a rail.
                    let air = id.ends_with(":air") || id.ends_with("_air") || (!solid && !water_any && !cx.block_fits("#minecraft:rails", b));
                    let sky = level.brightness(host, LightLayer::Sky, p).unwrap_or(0);
                    let light = level.brightness(host, LightLayer::Block, p).unwrap_or(0).max(sky - dark);
                    Cell { b, fluid, water: source && water_any, lava: source && lava_any, water_any, lava_any, source, solid, air, light, sky }
                });
                z.cells.push(cell);
            }
        }
        for dz in 0..size[2] {
            let top = [base[0] + dx, base[1] + size[1] - 1, base[2] + dz];
            if level.block(host, top).is_none() {
                continue;
            }
            let mut see = level.can_see_sky_from_below_water(host, top).unwrap_or(false);
            for dy in (0..size[1]).rev() {
                let p = [base[0] + dx, base[1] + dy, base[2] + dz];
                if see {
                    z.sky_level[(dx * size[2] + dz) as usize] = p[1];
                }
                let Some(c) = z.at(p) else { break };
                let (b, wet) = (c.b, c.fluid.is_some());
                if !wet && !cx.block_fits("#cobblemon:sees_sky", b) {
                    see = false;
                }
            }
        }
    }
    z
}

/// The area calculators, first that fits and that every influence allows there (isAllowedPosition: the spawn
/// rules' location components) wins; the position type's index in TYPES.
fn position_type(z: &Zone, p: [i32; 3], allowed: &mut dyn FnMut(usize) -> bool) -> Option<usize> {
    let here = z.at(p)?;
    let above = z.at([p[0], p[1] + 1, p[2]]);
    let below = z.at([p[0], p[1] - 1, p[2]]);
    let fits = [
        here.solid && above.is_some_and(|c| c.air),
        here.solid && above.is_some_and(|c| c.water),
        here.solid && above.is_some_and(|c| c.lava),
        (here.water && below.is_some_and(|c| c.water) && above.is_some_and(|c| c.water))
            || (here.lava && below.is_some_and(|c| c.lava) && above.is_some_and(|c| c.lava)),
        here.fluid.is_some() && above.is_some_and(|c| c.air),
    ];
    (0..fits.len()).find(|&i| fits[i] && allowed(i))
}

/// The calculators' height and depth (getHeight / getDepth with maxVerticalSpace).
fn height_depth(z: &Zone, p: [i32; 3], kind: usize) -> (i32, i32) {
    let up = [p[0], p[1] + 1, p[2]];
    let air = |c: Option<&Cell>| c.is_some_and(|c| c.air);
    match kind {
        0 => (z.height_space(up, air, MAX_VERTICAL_SPACE), 0),
        1 => (z.height_space(up, |c| c.is_some_and(|c| c.water), MAX_VERTICAL_SPACE), 0),
        2 => (z.height_space(up, |c| c.is_some_and(|c| c.lava), MAX_VERTICAL_SPACE), 0),
        3 => {
            let water = z.at(p).is_some_and(|c| c.water);
            let cond = |c: Option<&Cell>| c.is_some_and(|c| if water { c.water } else { c.lava });
            let max = (MAX_VERTICAL_SPACE + 1) / 2; // ceil(maxVerticalSpace / 2F)
            (z.height_space(p, cond, max), z.depth_space(p, cond, max))
        }
        _ => (z.height_space(up, air, MAX_VERTICAL_SPACE / 2), z.depth_space(p, |c| c.is_some_and(|c| c.fluid.is_some()), MAX_VERTICAL_SPACE / 2)),
    }
}

/// AreaSpawnablePosition.hasSpace with each type's isSafeSpace.
fn has_space(z: &Zone, s: &Spot, size: [i64; 2]) -> bool {
    let (w, h) = (size[0].max(1) as f64, size[1].max(1) as f64);
    let (x, y, zz) = (s.p[0] as f64, s.p[1], s.p[2] as f64);
    let (min_x, max_x) = ((x + 0.5 - (w - 1.0) / 2.0).floor() as i32 - 1, (x + 0.5 + (w + 1.0) / 2.0).ceil() as i32 + 1);
    let (min_z, max_z) = ((zz + 0.5 - (w - 1.0) / 2.0).floor() as i32 - 1, (zz + 0.5 + (w + 1.0) / 2.0).ceil() as i32 + 1);
    let max_y = (y as f64 + (h + 1.0) / 2.0).ceil() as i32 + 1;
    let here = z.at(s.p).and_then(|c| c.fluid.clone());
    (min_x..max_x).all(|bx| (y + 1..=max_y).all(|by| (min_z..max_z).all(|bz| {
        let c = z.at([bx, by, bz]);
        match TYPES[s.kind] {
            "seafloor" => c.is_some_and(|c| c.water_any),
            "lavafloor" => c.is_some_and(|c| c.lava_any),
            "submerged" => c.is_some_and(|c| c.fluid == here),
            _ => c.is_some_and(|c| !c.solid),
        }
    })))
}

fn spots(cx: &mut Ctx, z: &Zone, others: &[[f64; 3]], infl: &[Zonal], spawner: Spawner) -> Vec<Spot> {
    let mut out = vec![];
    let ruled = rules::any(spawner);
    for dx in 0..z.size[0] {
        for dy in 0..z.size[1] {
            for dz in 0..z.size[2] {
                let p = [z.base[0] + dx, z.base[1] + dy, z.base[2] + dz];
                if others.iter().any(|o| dist(*o, [p[0] as f64, p[1] as f64, p[2] as f64]) < ENTITY_GAP()) {
                    continue;
                }
                let Some(kind) = position_type(z, p, &mut |k| !ruled || rules::position_allowed(spawner, p, k, cx)) else { continue };
                let here = z.at(p).unwrap();
                let up = [p[0], p[1] + 1, p[2]];
                // shortcut: nearby blocks skip the stone Cobblemon reads one past the zone's far edges; only matters for a
                // neededNearbyBlocks of stone at the zone's rim.
                let mut nearby: Vec<BlockKey> = vec![];
                for nx in (p[0] - NEARBY_H())..=(p[0] + NEARBY_H()) {
                    for ny in (p[1] - NEARBY_V())..=(p[1] + NEARBY_V()) {
                        for nz in (p[2] - NEARBY_H())..=(p[2] + NEARBY_H()) {
                            if let Some(c) = z.at([nx, ny, nz]) {
                                if !nearby.contains(&c.b) {
                                    nearby.push(c.b);
                                }
                            }
                        }
                    }
                }
                let (height, depth) = height_depth(z, p, kind);
                let on: Vec<usize> = (0..infl.len()).filter(|&i| infl[i].applies(p)).collect();
                let markers = if on.iter().any(|&i| matches!(infl[i].what, What::Honey { .. })) { vec![HONEY_MARKER] } else { vec![] };
                out.push(Spot {
                    p,
                    kind,
                    light: z.at(up).map_or(0, |c| c.light),
                    sky: z.at(up).map_or(0, |c| c.sky),
                    see_sky: z.see_sky(up),
                    biome: cx.level.biome_at(cx.host, p).unwrap_or_default(), // SpawnablePosition.biome: world.getBiome(position)
                    base: here.b,
                    fluid: here.fluid.clone(),
                    source: here.source,
                    nearby,
                    height,
                    depth,
                    markers,
                    on,
                });
            }
        }
    }
    out
}

/// One detail as an attempt sees it: the detail, and the influence that injected it (a natural habitat's spawns).
#[derive(Clone, Copy)]
pub(crate) struct Entry<'a> {
    pub d: &'a Value,
    pub from: Option<usize>,
}

/// The attempt's details: the spawner's pool (the world's, or `own`) and every natural habitat's injected spawns.
fn pool<'a>(own: Option<&'a [Value]>, infl: &'a [Zonal]) -> Vec<Entry<'a>> {
    let mut out: Vec<Entry> = own.unwrap_or(details()).iter().map(|d| Entry { d, from: None }).collect();
    for (i, z) in infl.iter().enumerate() {
        if let What::Habitat(h) = &z.what {
            out.extend(h.injected().iter().map(|d| Entry { d, from: Some(i) }));
        }
    }
    out
}

/// Spawner.getMatchingSpawns' influence part at one spot: an injected detail only where its habitat applies, and
/// every applying influence's affectSpawnable.
fn allowed(e: &Entry, s: &Spot, infl: &[Zonal], spawner: Spawner) -> bool {
    if e.from.is_some_and(|i| !s.on.contains(&i)) {
        return false;
    }
    s.on.iter().all(|&i| infl[i].allows(e.from == Some(i), spawner))
}

/// Per detail of a bucket: the spots it is satisfied by, with their weights (SeparatedSelectionData + postFilter),
/// each weight times `bias(species)` (the spawner's SpawnBaitInfluence.affectWeight).
fn options(cx: &mut Ctx, z: &Zone, spots: &[Spot], bucket: &str, pool: &[Entry], infl: &[Zonal], spawner: Spawner, bias: &dyn Fn(&str) -> f64) -> Vec<(usize, Vec<(usize, f64)>)> {
    pool.iter().enumerate()
        .filter(|(_, e)| e.d["b"].as_str() == Some(bucket))
        .filter_map(|(i, e)| {
            let d = e.d;
            let kind = TYPES.iter().position(|t| d["p"].as_str() == Some(*t))?;
            let size = [d["z"][0].as_i64().unwrap_or(1), d["z"][1].as_i64().unwrap_or(1)];
            let f = d["s"].as_str().map_or(1.0, bias);
            let ruled = rules::any(spawner);
            let at: Vec<(usize, f64)> = spots.iter().enumerate()
                .filter(|(_, s)| s.kind == kind && allowed(e, s, infl, spawner))
                .filter_map(|(si, s)| {
                    let ok = satisfied(d, s, cx) && ((size[0] <= 1 && size[1] <= 1) || has_space(z, s, size))
                        && (!ruled || rules::allows(spawner, d, s, cx));
                    // The spawner's influences in order: the bait's affectWeight, then the spawn rules'.
                    let w = weight(d, s, cx) * f;
                    ok.then(|| (si, if ruled { rules::affect_weight(spawner, d, s, cx, w) } else { w }))
                })
                .filter(|x| x.1 > 0.0)
                .collect();
            (!at.is_empty()).then_some((i, at))
        })
        .collect()
}

fn best(o: &(usize, Vec<(usize, f64)>)) -> f64 {
    o.1.iter().map(|x| x.1).fold(0.0, f64::max)
}

/// FlatSpawnablePositionWeightedSelector.selectSpawnAction: a position type by weight times its detail count, a detail
/// by its best weight, then a spot by its weight.
fn select(options: &[(usize, Vec<(usize, f64)>)], pool: &[Entry]) -> Option<(usize, usize)> {
    let kinds: Vec<(&str, usize)> = TYPES.iter().map(|t| (*t, options.iter().filter(|o| pool[o.0].d["p"].as_str() == Some(t)).count())).collect();
    let kind = kinds[weighted(&kinds, |k| best_config::type_weight(k.0) * k.1 as f64)?].0;
    let of_kind: Vec<&(usize, Vec<(usize, f64)>)> = options.iter().filter(|o| pool[o.0].d["p"].as_str() == Some(kind)).collect();
    let (detail, at) = of_kind[weighted(&of_kind, |o| best(*o))?];
    Some((*detail, at[weighted(at, |x| x.1)?].0))
}

/// PlayerLevelRangeInfluence.affectAction with TYPICAL_VARIATION 5, minimumLevelRangeMax 10, maxPokemonLevel 100.
fn spawn_level(lo: u32, hi: u32, party_max: Option<u32>, r: impl Fn(u32) -> u32) -> u32 {
    let (plo, phi) = party_max.map_or((1, 10), |m| ((m.saturating_sub(5)).max(1), (m + 5).max(10).min(100)));
    let (a, b) = (lo.max(plo), hi.min(phi));
    let width = hi.saturating_sub(lo) as f32;
    let (a, b) = if a <= b {
        (a, b)
    } else if lo > phi {
        (lo, (lo as f32 + width / 4.0) as u32)
    } else {
        ((lo as f32 + 3.0 * width / 4.0) as u32, hi)
    };
    a + r(b.saturating_sub(a) + 1)
}

/// A chosen spawn (SpawnAction): the pool entry and spot, and for a Pokémon its properties, level range and held item
/// (None: EmptySpawnAction). `member`: the herdable it came from.
struct Action {
    e: usize,
    si: usize,
    mon: Option<(String, i32, i32, Option<String>)>,
    member: Option<usize>,
    /// PokemonSpawnDetail.drops (`amount|entries`).
    drops: Option<String>,
}

/// PokemonHerdSpawnDetail over one herd detail's "h" list and the actions chosen so far.
struct Herd<'a> {
    h: &'a [Value],
}

impl Herd<'_> {
    fn member(&self, i: usize) -> &Value {
        &self.h[i]
    }
    fn range(v: &Value) -> Option<(i32, i32)> {
        Some((v[0].as_i64()? as i32, v[1].as_i64()? as i32))
    }
    /// getHerdMemberCounts: herdable (the first with the action's properties) â†’ actions.
    fn counts(&self, e: usize, actions: &[Action]) -> Vec<usize> {
        let mut c = vec![0; self.h.len()];
        for a in actions.iter().filter(|a| a.e == e) {
            if let Some((props, ..)) = &a.mon {
                if let Some(i) = self.h.iter().position(|m| m[0].as_str() == Some(props)) {
                    c[i] += 1;
                }
            }
        }
        c
    }
    /// getValidHerdMembers.
    fn valid(&self, e: usize, actions: &[Action], level: i32) -> Vec<usize> {
        let counts = self.counts(e, actions);
        (0..self.h.len())
            .filter(|&i| {
                let m = self.member(i);
                counts[i] < m[5].as_u64().unwrap_or(10) as usize && Self::range(&m[4]).map_or(true, |(a, b)| (a..=b).contains(&level))
            })
            .collect()
    }
    fn lacks_leader(&self, e: usize, actions: &[Action], level: i32) -> bool {
        let counts = self.counts(e, actions);
        let possible = self.valid(e, actions, level).iter().any(|&i| self.member(i)[6] == true);
        possible && !(0..self.h.len()).any(|i| self.member(i)[6] == true && counts[i] > 0)
    }
    fn for_role(&self, e: usize, actions: &[Action], level: i32, leader: bool) -> Vec<usize> {
        let (li, fi) = (6, 7);
        self.valid(e, actions, level).into_iter().filter(|&i| if leader { self.member(i)[li] == true } else { self.member(i)[fi] != false }).collect()
    }
}

fn rand_in(lo: i32, hi: i32) -> i32 {
    if hi <= lo { lo } else { lo + rand((hi - lo + 1) as u32) as i32 }
}

/// SpawningSelector.select: up to `max` actions, buckets drawn from `buckets` (a herd's guaranteedBucket once one
/// is picked), each detail's onSelection applied.
fn choose(cx: &mut Ctx, z: &Zone, spots: &[Spot], pool: &[Entry], buckets: &[(&str, f64)], infl: &[Zonal], spawner: Spawner, bias: &dyn Fn(&str) -> f64, max: usize) -> Vec<Action> {
    let used: HashSet<&str> = pool.iter().filter_map(|e| e.d["b"].as_str()).collect();
    let buckets: Vec<(&str, f64)> = buckets.iter().copied().filter(|(b, _)| used.contains(b)).collect();
    let mut per_bucket: HashMap<String, Vec<(usize, Vec<(usize, f64)>)>> = HashMap::new();
    let mut alive = vec![true; spots.len()];
    let mut removed: HashSet<usize> = HashSet::new();
    let mut only: Option<usize> = None;
    let mut guaranteed: Option<String> = None;
    let mut herd_level: HashMap<usize, i32> = HashMap::new();
    let mut actions: Vec<Action> = vec![];
    while actions.len() < max {
        let bucket = match &guaranteed {
            Some(b) => b.clone(),
            None => {
                let Some(bi) = weighted(&buckets, |b| b.1) else { break };
                buckets[bi].0.to_owned()
            }
        };
        let opts = per_bucket.entry(bucket.clone()).or_insert_with(|| options(cx, z, spots, &bucket, pool, infl, spawner, bias));
        for (_, at) in opts.iter_mut() {
            at.retain(|(si, _)| alive[*si]);
        }
        opts.retain(|(e, at)| !at.is_empty() && !removed.contains(e) && only.map_or(true, |o| o == *e));
        let Some((e, si)) = select(opts, pool) else { break };
        let d = pool[e].d;
        let s = &spots[si];
        if let Some(h) = d["h"].as_array() {
            let herd = Herd { h };
            let level = *herd_level.entry(e).or_insert_with(|| {
                let (a, b) = Herd::range(&d["l"]).unwrap_or((1, 100));
                rand_in(a, b)
            });
            // createSpawnAction.
            let leader = herd.lacks_leader(e, &actions, level);
            let cands = herd.for_role(e, &actions, level, leader);
            let mi = weighted(&cands, |&i| herd.member(i)[1].as_f64().unwrap_or(1.0)).map_or(0, |k| cands[k]);
            let m = herd.member(mi);
            let size = [m[9][0].as_i64().unwrap_or(1), m[9][1].as_i64().unwrap_or(1)];
            let action = if !has_space(z, s, size) {
                Action { e, si, mon: None, member: None, drops: None }
            } else {
                let lv = Herd::range(&m[2]).map_or(level, |(a, b)| level.clamp(a, b.max(a)));
                let (lo, hi) = Herd::range(&m[3]).map_or((lv, lv), |(a, b)| (lv + a, lv + b));
                let props = m[0].as_str().unwrap_or_default().to_owned();
                Action { e, si, mon: Some((props, lo, hi, m[8].as_str().map(str::to_owned))), member: Some(mi), drops: None }
            };
            // onSelection.
            only = Some(e);
            guaranteed = Some(bucket);
            let min = d["d"].as_f64().unwrap_or(1.0);
            for (i, o) in spots.iter().enumerate() {
                if dist_i(o.p, s.p) < min {
                    alive[i] = false;
                }
            }
            let count = actions.iter().filter(|a| a.e == e).count() + 1;
            let lacks = herd.lacks_leader(e, &actions, level);
            if count >= d["x"].as_u64().unwrap_or(10) as usize || herd.for_role(e, &actions, level, lacks).is_empty() {
                removed.insert(e);
            }
            actions.push(action);
        } else {
            let mon = d["s"].as_str().map(|sp| {
                let q = d["q"].as_str().unwrap_or(sp).to_owned();
                (q, d["l"][0].as_i64().unwrap_or(1) as i32, d["l"][1].as_i64().unwrap_or(1) as i32, None)
            });
            // SpawnDetail.onSelection: no other spawn this pass within minimumDistanceBetweenEntities.
            let sp = s.p;
            for (i, o) in spots.iter().enumerate() {
                if dist_i(o.p, sp) < ENTITY_GAP() {
                    alive[i] = false;
                }
            }
            actions.push(Action { e, si, mon, member: None, drops: d["r"].as_str().map(str::to_owned) });
        }
    }
    actions
}

/// The PokemonProperties keys this port's party::parse_properties leaves out but a spawn uses: held_item and alpha.
fn extra_props(props: &str) -> (Option<String>, bool) {
    let mut held = None;
    let mut alpha = false;
    for w in props.split_whitespace() {
        match w.split_once('=') {
            Some(("held_item", v)) => held = Some(v.to_owned()),
            Some(("alpha" | "is_alpha", v)) => alpha = !matches!(v, "false" | "no"),
            None if w == "alpha" => alpha = true,
            _ => {}
        }
    }
    (held, alpha)
}

/// PokemonSpawnAction.createEntity + the action's influences' affectSpawn: the Pokémon (level from the player's party
/// unless the properties name one), placed on top of the spot. The entity id.
fn complete(host: &mut dyn ServerHost, level: LevelRef, s: &Spot, action: &Action, party_max: Option<u32>, infl: &mut [Zonal], adjust: &mut dyn FnMut(&mut party::Pokemon)) -> Option<(u32, String)> {
    let (props, lo, hi, held) = action.mon.as_ref()?;
    let has_level = props.split_whitespace().any(|w| w.starts_with("level=") || w.starts_with("lvl=") || w.starts_with("l="));
    let full = if has_level { props.clone() } else { format!("{props} level={}", spawn_level((*lo).max(1) as u32, (*hi).max(1) as u32, party_max, rand)) };
    let mut mon = party::parse_properties(&full)?;
    // PokemonProperties.apply already ran isAlpha's setter and initializeScale (1 for an alpha).
    let (held_prop, _) = extra_props(props);
    if let Some(item) = held.clone().or(held_prop) {
        mon.set_held_item(item, true);
    }
    let p = s.p;
    let at = [p[0] as f64 + 0.5, p[1] as f64 + 1.0, p[2] as f64 + 0.5];
    // SingleEntitySpawnAction.run: the ENTITY_SPAWN callbacks (marks) before the entity's afterSpawn influences
    // (the spawner's bait, then the zone's).
    party::marks::on_spawn(&*host, level, at, &mut mon);
    adjust(&mut mon);
    let e = level.spawn_mob(host, &format!("cobblemon:{}", mon.species), at, SpawnReason::Natural)?;
    // Not in Cobblemon (its spot checks the hitbox fits): a spot too small for the hitbox would suffocate the Pokémon.
    crate::safe_pos::place(host, e, at);
    for &i in &s.on {
        infl[i].affect(host, level, e.id(), &mut mon);
    }
    party::entity_save(host, e.id(), &mon);
    if let Some(t) = &action.drops {
        party::drops::set_spawn_table(e.id(), t);
    }
    Some((e.id(), mon.species.clone()))
}

/// Spawner.constrainArea: the zone's base re-centred in height on a floor with room above it, or None if not loaded.
fn constrain(host: &dyn Host, level: LevelRef, base: [i32; 3], size: [i32; 3]) -> Option<[i32; 3]> {
    let mid = [base[0] + size[0] / 2, base[1] + size[1] / 2, base[2] + size[2] / 2];
    if !level.is_loaded(host, mid) {
        return None;
    }
    let start = |y: i32| {
        let (b, a) = ([mid[0], y, mid[2]], [mid[0], y + 1, mid[2]]);
        level.is_loaded(host, b) && level.is_loaded(host, a)
            && level.has_collisions(host, [a[0] as f64, a[1] as f64, a[2] as f64, a[0] as f64 + 1.0, a[1] as f64 + 1.0, a[2] as f64 + 1.0]) == Some(false)
            && level.block(host, b).is_some_and(|k| !k.id(host).ends_with("air"))
    };
    let y = (0..=MAX_CORRECTION()).flat_map(|o| [mid[1] + o, mid[1] - o]).find(|&y| start(y))?;
    Some([base[0], y - size[1] / 2, base[2]])
}

/// PlayerSpawner.getZoneInput, including its PI - theta quirk for westward movement: the zone's base corner.
fn player_zone(center: [f64; 3], v: [f64; 3]) -> [i32; 3] {
    let r = MIN_DIST() + rand_f() * (MAX_DIST() - MIN_DIST());
    let temp = (v[2] / v[0]).atan() + (rand_f() - 0.5) * PI;
    let theta = if v[0].hypot(v[2]) < 0.1 { rand_f() * 2.0 * PI } else if v[0] < 0.0 { PI - temp } else { temp };
    let (x, z) = (center[0] + r * theta.cos(), center[2] + r * theta.sin());
    [(x - ZONE() as f64 / 2.0).ceil() as i32, (center[1] - ZONE_HEIGHT() as f64 / 2.0).ceil() as i32, (z - ZONE() as f64 / 2.0).ceil() as i32]
}

/// One area spawner's settings (Spawner + its own influences).
pub(crate) struct Area<'a> {
    pub spawner: Spawner,
    pub buckets: &'a [(&'a str, f64)],
    /// maxPokemonPerChunk, compared with max(config pokemonPerChunk, this).
    pub per_chunk: f64,
    pub max_spawns: usize,
    /// The spawner's own pool (an activated habitat's), else the world's.
    pub pool: Option<&'a [Value]>,
    /// SpawnBaitInfluence.affectWeight by species.
    pub bias: &'a dyn Fn(&str) -> f64,
    /// The spawner's influences' affectSpawn.
    pub adjust: &'a mut dyn FnMut(&mut party::Pokemon),
}

/// Spawner.runForArea over the zone at `base` of `size`: the cap, the zone, its influences, the selection and the
/// spawns. The spawned entities and species.
pub(crate) fn run_area(host: &mut dyn ServerHost, level: LevelRef, base: [i32; 3], size: [i32; 3], player: Option<u128>, area: Area) -> Vec<(u32, String)> {
    let Some(base) = constrain(&*host, level, base, size) else { return vec![] };
    // The cap: Pokémon in a 3x3-chunk column around the zone.
    let c = [base[0] as f64 + size[0] as f64 / 2.0, (base[1] + size[1] / 2) as f64, base[2] as f64 + size[2] as f64 / 2.0];
    let around = level.entities_in(&*host, [c[0] - 24.0, c[1] - 500.0, c[2] - 24.0], [c[0] + 24.0, c[1] + 500.0, c[2] + 24.0]).unwrap_or_default();
    if around.iter().filter(|e| is_pokemon(&*host, **e)).count() as f64 / 9.0 >= area.per_chunk.max(POKEMON_PER_CHUNK()) {
        return vec![];
    }
    let me = player.and_then(|p| host.player(p)).map(|p| p.entity().id());
    let others: Vec<[f64; 3]> = level
        .entities_in(&*host, [base[0] as f64 - ENTITY_GAP(), base[1] as f64 - ENTITY_GAP(), base[2] as f64 - ENTITY_GAP()],
            [(base[0] + size[0]) as f64 + ENTITY_GAP(), (base[1] + size[1]) as f64 + ENTITY_GAP(), (base[2] + size[2]) as f64 + ENTITY_GAP()])
        .unwrap_or_default()
        .into_iter()
        .filter(|e| Some(e.id()) != me)
        .filter_map(|e| e.position(&*host))
        .collect();
    let party_max = player.and_then(|p| party::load(host, p).iter().map(|m| m.level).max());
    let center = [base[0] + size[0] / 2, base[1] + size[1] / 2, base[2] + size[2] / 2];
    let mut infl = influence::detect(&*host, level, center, size, area.spawner);
    let mut cx = Ctx::new(&*host, level);
    cx.snack = area.spawner == Spawner::Snack;
    let z = zone(&mut cx, base, size);
    let spots = spots(&mut cx, &z, &others, &infl, area.spawner);
    if spots.is_empty() {
        return vec![];
    }
    let actions = {
        let pool = pool(area.pool, &infl);
        choose(&mut cx, &z, &spots, &pool, area.buckets, &infl, area.spawner, area.bias, area.max_spawns)
    };
    drop(cx);
    let adjust = area.adjust;
    actions.iter().filter_map(|a| complete(host, level, &spots[a.si], a, party_max, &mut infl, adjust)).collect()
}

/// Spawner.runForArea for one player's zone; the species spawned.
fn spawn_for(host: &mut dyn ServerHost, player: u128, max_spawns: usize) -> Vec<String> {
    let Some(p) = host.player(player) else { return vec![] };
    let me = p.entity();
    let (Some(center), Some(level)) = (me.position(&*host), me.level(&*host)) else { return vec![] };
    let v = me.velocity(&*host).unwrap_or_default();
    let base = player_zone(center, v);
    let area = Area { spawner: Spawner::Player, buckets: &best_config::get().world, per_chunk: POKEMON_PER_CHUNK(), max_spawns, pool: None, bias: &|_: &str| 1.0, adjust: &mut |_: &mut party::Pokemon| {} };
    run_area(host, level, base, [ZONE(), ZONE_HEIGHT(), ZONE()], Some(player), area).into_iter().map(|(_, s)| s).collect()
}

/// PokeSnackBlockEntity's FixedAreaSpawner (radius 8) for one Pokémon around `center`, levels by `player`'s party.
/// The entity spawned.
pub(crate) fn spawn_in_area(
    host: &mut dyn ServerHost,
    level: LevelRef,
    center: [i32; 3],
    player: Option<u128>,
    buckets: &[(&str, f64)],
    per_chunk: f64,
    weight: &dyn Fn(&str) -> f64,
    adjust: &mut dyn FnMut(&mut party::Pokemon),
) -> Option<u32> {
    const RADIUS: i32 = 8;
    let base = [center[0] - RADIUS, center[1] - RADIUS, center[2] - RADIUS];
    let area = Area { spawner: Spawner::Snack, buckets, per_chunk, max_spawns: 1, pool: None, bias: weight, adjust };
    run_area(host, level, base, [RADIUS * 2 + 1; 3], player, area).first().map(|s| s.0)
}

pub const CHECK: &str = "checkspawn";
pub const FROM_POOL: &str = "spawnpokemonfrompool";
pub const FROM_POOL_ALIAS: &str = "forcespawn";

pub const COMMANDS: [&str; 3] = [CHECK, FROM_POOL, FROM_POOL_ALIAS];

pub fn register_commands(out: &mut Vec<mod_api::Command>) {
    out.push(mod_api::Command::op(&format!("{CHECK} <bucket:word>"), 2));
    for l in [FROM_POOL, FROM_POOL_ALIAS] {
        out.push(mod_api::Command::op(l, 2));
        out.push(mod_api::Command::op(&format!("{l} <amount:integer>"), 2));
    }
}

pub fn run_command(host: &mut dyn ServerHost, source: &mod_api::CommandSource, command: &mod_api::CommandInvocation) -> Text {
    let mod_api::CommandSource::Player { player, .. } = source else { return Text::literal("A player must run this.") };
    let text = |k: &str| match command.argument(k) {
        Some(mod_api::CommandArgumentValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    match command.literals.first().map(String::as_str) {
        Some(CHECK) => check_spawns(host, player.uuid(), &text("bucket")),
        _ => {
            let n = match command.argument("amount") {
                Some(mod_api::CommandArgumentValue::Integer(n)) => *n,
                _ => 1,
            };
            spawn_from_pool(host, player.uuid(), n)
        }
    }
}

/// One zone snapshot for both the command and the optional Pokédex view.
/// The weights are conditional on the bucket, not absolute per-tick chances.
pub(crate) fn local_weights(host: &dyn ServerHost, level: mod_api::LevelRef, pos: [f64; 3], buckets: &[&str]) -> Vec<Vec<(String, f64)>> {
    local_details(host, level, pos, buckets).into_iter().map(|rows| rows.into_iter().map(|(n, w, _)| (n, w)).collect()).collect()
}

/// local_weights with the details that gave each name its weight.
pub(crate) fn local_details(host: &dyn ServerHost, level: mod_api::LevelRef, pos: [f64; 3], buckets: &[&str]) -> Vec<Vec<(String, f64, Vec<Value>)>> {
    let base = [(pos[0] - ZONE() as f64 / 2.0).ceil() as i32, (pos[1] - ZONE_HEIGHT() as f64 / 2.0).ceil() as i32, (pos[2] - ZONE() as f64 / 2.0).ceil() as i32];
    let size = [ZONE(), ZONE_HEIGHT(), ZONE()];
    let infl = influence::detect(&*host, level, [base[0] + ZONE() / 2, base[1] + ZONE_HEIGHT() / 2, base[2] + ZONE() / 2], size, Spawner::Player);
    let mut cx = Ctx::new(&*host, level);
    let z = zone(&mut cx, base, size);
    let spots = spots(&mut cx, &z, &[], &infl, Spawner::Player);
    let pool = pool(None, &infl);
    buckets.iter().map(|bucket| {
        let opts = options(&mut cx, &z, &spots, bucket, &pool, &infl, Spawner::Player, &|_| 1.0);
        // getTotalWeights: each detail's best weight times its type's share of the present types' weight.
        let present: f64 = TYPES.iter().filter(|t| opts.iter().any(|o| pool[o.0].d["p"].as_str() == Some(t))).map(|t| best_config::type_weight(t)).sum();
        let mut named: Vec<(String, f64, Vec<Value>)> = vec![];
        for o in &opts {
            // getName: the species' name; a herd's is its id; an empty detail has no displayName and id "", so Cobblemon
            // lists it as ": n%".
            let d = pool[o.0].d;
            let name = match (d["s"].as_str(), d["n"].as_str()) {
                (Some(s), _) => format!("cobblemon.species.{s}.name"),
                (None, Some(n)) => format!("#{n}"),
                _ => String::new(),
            };
            let w = best(o) * best_config::type_weight(d["p"].as_str().unwrap_or("")) / present;
            match named.iter_mut().find(|n| n.0 == name) {
                Some(n) => { n.1 += w; n.2.push(d.clone()) }
                None => named.push((name, w, vec![d.clone()])),
            }
        }
        named
    }).collect()
}

/// /checkspawn <bucket>: CheckSpawnsCommand over the zone centred on the player, as percentages per detail name.
pub fn check_spawns(host: &mut dyn ServerHost, player: u128, bucket: &str) -> Text {
    let Some(p) = host.player(player) else { return Text::literal("A player must run this.") };
    let (Some(pos), Some(level)) = (p.entity().position(&*host), p.entity().level(&*host)) else { return Text::literal("") };
    if !best_config::get().world.iter().any(|b| b.0 == bucket) {
        return Text::translate("cobblemon.command.checkspawns.invalid-bucket", vec![]);
    }
    let mut named = local_weights(host, level, pos, &[bucket]).pop().unwrap_or_default();
    let total: f64 = named.iter().map(|n| n.1).sum();
    if named.is_empty() || total <= 0.0 {
        return Text::translate("cobblemon.command.checkspawns.nothing", vec![]).with_style(crate::battle::ui::style(false, false, Some("red")));
    }
    named.sort_by(|a, b| b.1.total_cmp(&a.1));
    // The underlined header goes as its own message; the list is the command's line.
    let mut header = Text::translate("cobblemon.command.checkspawns.spawns", vec![]);
    let mut st = mod_api::text::TextStyle::default();
    st.underlined = Some(true);
    header = header.with_style(st);
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, header);
    }
    let fmt = vec!["%s: %s"; named.len()].join(", ");
    let mut args = vec![];
    for (n, w) in &named {
        args.push(match n.strip_prefix('#') {
            _ if n.is_empty() => Text::literal(""),
            Some(id) => Text::literal(id),
            None => Text::translate(n, vec![]),
        });
        let pct = w / total * 100.0;
        args.push(Text::literal(format!("{pct:.2}%")).with_style(crate::battle::ui::style(false, false, Some(percent_colour(pct)))));
    }
    Text::translate(&fmt, args)
}

/// CheckSpawnsCommand.applyColour.
fn percent_colour(pct: f64) -> &'static str {
    match pct {
        p if p < 0.01 => "light_purple",
        p if p < 0.1 => "red",
        p if p < 5.0 => "yellow",
        _ => "green",
    }
}

/// /spawnpokemonfrompool [amount]: a normal spawn pass of one, `amount` times; the last result's line.
pub fn spawn_from_pool(host: &mut dyn ServerHost, player: u128, amount: i32) -> Text {
    let mut line = Text::translate("cobblemon.command.spawnpokemonfrompool.unable_to_spawn", vec![]);
    for _ in 0..amount.max(1) {
        line = match spawn_for(host, player, 1).pop() {
            Some(s) => Text::translate("cobblemon.command.spawnpokemonfrompool", vec![Text::translate(&format!("cobblemon.species.{s}.name"), vec![])]),
            None => Text::translate("cobblemon.command.spawnpokemonfrompool.unable_to_spawn", vec![]),
        };
    }
    line
}

#[cfg(test)]
#[test]
fn rules() {
    assert_eq!(time_ranges("day"), vec![(23460, 23999), (0, 12541)]);
    assert_eq!(time_ranges("100-200"), vec![(100, 200)]);
    assert!(!should_despawn(599, 200.0));
    assert!(!should_despawn(5000, 31.0));
    assert!(should_despawn(3601, 40.0));
    assert!(should_despawn(700, 97.0));
    // 64 blocks away: halfway, so older than 1500 ticks goes.
    assert!(!should_despawn(1400, 64.0) && should_despawn(1600, 64.0));
    // Seed 0: chunk (0,0) is not a slime chunk, a chunk Minecraft's own seed-0 maps show as one is.
    let n = (-20..20).flat_map(|x| (-20..20).map(move |z| (x, z))).filter(|&(x, z)| is_slime_chunk(0, x, z)).count();
    assert!((100..220).contains(&n), "about one chunk in ten: {n}");
    assert!(!details().is_empty() && details().iter().all(|d| d["w"].is_number() && (TYPES.contains(&d["p"].as_str().unwrap()) || d["p"] == "fishing")));
    // Herds: every alpha herd has a boss-bucket alpha leader.
    let alpha: Vec<&Value> = details().iter().filter(|d| d["h"].as_array().is_some_and(|h| h.iter().any(|m| extra_props(m[0].as_str().unwrap()).1))).collect();
    assert!(alpha.len() > 100 && alpha.iter().all(|d| d["s"].is_null()));
    assert_eq!(extra_props("pyroar female held_item=cobblemon:fire_gem alpha=true"), (Some("cobblemon:fire_gem".into()), true));
    assert!(details().iter().any(|d| d["c"].as_array().is_some_and(|c| c.iter().any(|c| c["isPokeSnack"] == true))));
    // Level influence: no party is 1-10; above the player's range the low quarter, below it the high quarter.
    let lo = |_| 0;
    assert_eq!(spawn_level(5, 32, None, lo), 5);
    assert_eq!(spawn_level(5, 32, Some(20), lo), 15);
    assert_eq!(spawn_level(30, 50, None, |n| n - 1), 35);
    assert_eq!(spawn_level(1, 9, Some(60), lo), 7);
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("spawn::TIMERS", TIMERS.lock().map_or(0, |g| g.len())));
    out.push(("spawn::TRACKED", TRACKED.lock().map_or(0, |g| g.len())));
}
