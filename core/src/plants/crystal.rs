//! TumblestoneBlock (GrowableStoneBlock): budding tumblestones grow small -> medium -> large -> cluster beside a
//! heat source. TypeGemCoreBlock + TypeGemClusterBlock: the deepslate crystal core grows type gem clusters on the
//! gem blocks connected to it, and full clusters become gem blocks.

use std::collections::{HashSet, VecDeque};

use mod_api::{
    BlockPart, BlockPos, BlockState, BlockUpdateFlags, Direction, Flow, LevelHost, LevelWriteHost, RandomSource,
    RandomTickEvent, Registrar, StateForPlacementEvent,
};

use super::crops::id_at;
use super::prop;

mod generation;

const COLOURS: [&str; 3] = ["", "sky_", "black_"];
const GEMS: [&str; 18] = [
    "normal", "fire", "water", "grass", "electric", "ice", "fighting", "poison", "ground", "flying", "psychic", "bug",
    "rock", "ghost", "dragon", "dark", "steel", "fairy",
];
const CORE: &str = "cobblemon:deepslate_crystal_core";
/// TumblestoneBlock.growthChance.
const TUMBLESTONE_CHANCE: i32 = 5;
/// Config defaults: typeGemMaxConnected, typeGemMinGrowth, typeGemGrowthChance, typeGemTickChance.
const MAX_CONNECTED: usize = 16;
const MIN_GROWTH: usize = 8;
const GROWTH_CHANCE: f32 = 0.1;
const TICK_CHANCE: f32 = 1.0;
/// Config default typeGemInitialExpansionCycles.
const INITIAL_EXPANSION_CYCLES: usize = 100;
/// Direction.entries order.
const DIRS: [(&str, [i32; 3]); 6] = [
    ("down", [0, -1, 0]),
    ("up", [0, 1, 0]),
    ("north", [0, 0, -1]),
    ("south", [0, 0, 1]),
    ("west", [-1, 0, 0]),
    ("east", [1, 0, 0]),
];

pub(crate) fn register(r: &mut dyn Registrar) {
    for c in COLOURS {
        for (stage, next) in [("small", "medium"), ("medium", "large")] {
            let k = r.block_key(&format!("cobblemon:{stage}_budding_{c}tumblestone"));
            r.block_part(k, Budding(format!("cobblemon:{next}_budding_{c}tumblestone")));
        }
        let k = r.block_key(&format!("cobblemon:large_budding_{c}tumblestone"));
        r.block_part(k, Budding(format!("cobblemon:{c}tumblestone_cluster")));
        let k = r.block_key(&format!("cobblemon:{c}tumblestone_cluster"));
        r.block_part(k, Budding(String::new()));
    }
    generation::register(r);
    let k = r.block_key(CORE);
    r.block_part(k, Core);
    for g in GEMS {
        let k = r.block_key(&format!("cobblemon:{g}_gem_cluster"));
        r.block_part(k, Cluster);
    }
}

fn add(p: [i32; 3], d: [i32; 3]) -> [i32; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

fn neg(d: [i32; 3]) -> [i32; 3] {
    [-d[0], -d[1], -d[2]]
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

fn dir_name(d: Direction) -> &'static str {
    match d {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

fn dir_vec(name: &str) -> [i32; 3] {
    DIRS.iter().find(|d| d.0 == name).map(|d| d.1).unwrap_or([0, 1, 0])
}

fn rand_f(level: &mut dyn LevelWriteHost) -> f32 {
    level.with_random(|r| r.next_float()).unwrap_or(1.0)
}

fn rand_i(level: &mut dyn LevelWriteHost, bound: i32) -> i32 {
    level.with_random(|r| r.next_int_bound(bound).unwrap_or(0)).unwrap_or(0)
}

fn set(level: &mut dyn LevelWriteHost, pos: [i32; 3], state: &str) {
    if let Some(s) = level.block_state_id(state) {
        level.set_block(pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

// ---- tumblestones -------------------------------------------------------------------------------------------------

/// A budding tumblestone and the block it grows into (empty: a cluster, the last stage).
struct Budding(String);

#[mod_api::horizon_part]
impl BlockPart for Budding {
    /// GrowableStoneBlock.randomTick: 1 in 5, with lava or a magma block in the 3x3x3 around, the next stage,
    /// keeping the facing and waterlogged.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        if self.0.is_empty() || rand_i(level, TUMBLESTONE_CHANCE) != 0 {
            return Flow::Cancel;
        }
        let heat = (-1..=1).any(|x| (-1..=1).any(|y| (-1..=1).any(|z| {
            let p = add(pos, [x, y, z]);
            level.block_state(p).is_some_and(|s| level.block_in_tag(s.block(), "cobblemon:tumblestone_heat_source") == Some(true))
        })));
        if heat {
            // every property the next stage shares: facing and waterlogged
            let facing = prop(level, ev.state, "facing").unwrap_or_else(|| "down".into());
            let wet = prop(level, ev.state, "waterlogged").unwrap_or_else(|| "false".into());
            set(level, pos, &format!("{}[facing={facing},waterlogged={wet}]", self.0));
        }
        Flow::Cancel
    }

    // getStateForPlacement, canSurvive and updateShape: the amethyst_cluster template's, the same as
    // GrowableStoneBlock's (tools/convert_blocks.py).
}

// ---- type gems ----------------------------------------------------------------------------------------------------

fn is_gem_block(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    level.block_state(pos).is_some_and(|s| level.block_in_tag(s.block(), "cobblemon:type_gem_blocks") == Some(true))
}

/// TypeGemCoreBlock.BLOCK_TO_CLUSTER.
fn cluster_of(gem_block: &str) -> Option<String> {
    let t = gem_block.strip_prefix("cobblemon:")?.strip_suffix("_gem_block")?;
    GEMS.contains(&t).then(|| format!("cobblemon:{t}_gem_cluster"))
}

/// getConnectedGemBlocks: `pos` and every type gem block joined to it face to face.
/// shortcut: capped at 4096 blocks so a huge gem build can't stall the tick.
fn connected(level: &dyn LevelHost, pos: [i32; 3]) -> Vec<[i32; 3]> {
    connected_from(pos, |p| is_gem_block(level, p))
}

fn connected_from(pos: [i32; 3], mut is_gem: impl FnMut([i32; 3]) -> bool) -> Vec<[i32; 3]> {
    let mut out = vec![pos];
    let mut seen = HashSet::from([pos]);
    let mut queue = VecDeque::from([pos]);
    while let Some(cur) = queue.pop_front() {
        for (_, d) in DIRS {
            let n = add(cur, d);
            if seen.insert(n) && is_gem(n) {
                out.push(n);
                queue.push_back(n);
                if out.len() >= 4096 {
                    return out;
                }
            }
        }
    }
    out
}

/// getConnectedClusters: the clusters of the right type on the connected gem blocks.
fn connected_clusters(level: &dyn LevelHost, gems: &[[i32; 3]]) -> Vec<([i32; 3], BlockState)> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    for &g in gems {
        let Some(expected) = id_at(level, g).and_then(|id| cluster_of(&id)) else { continue };
        for (_, d) in DIRS {
            let p = add(g, d);
            if !seen.insert(p) {
                continue;
            }
            if let Some(s) = level.block_state(p) {
                if level.state_block(s) == Some(expected.as_str()) {
                    out.push((p, s));
                }
            }
        }
    }
    out
}

/// decideClusterGrowthType: none 25%, full 50%, stunted 25%; no full ones on a gem mass past 16 blocks.
fn decide_growth(level: &mut dyn LevelWriteHost, pos: [i32; 3]) -> &'static str {
    growth_type(connected(level, pos).len(), level.with_random(|r| r.next_double()).unwrap_or(0.0))
}

fn growth_type(size: usize, roll: f64) -> &'static str {
    if size > MAX_CONNECTED {
        if roll <= 0.5 { "none" } else { "stunted" }
    } else if roll <= 0.25 {
        "none"
    } else if roll <= 0.75 {
        "full"
    } else {
        "stunted"
    }
}

/// addClustersToBlock: each open face of a gem block may (10%) sprout a cluster of its type.
fn add_clusters(level: &mut dyn LevelWriteHost, pos: [i32; 3]) {
    let gem = id_at(level, pos).unwrap_or_default();
    for (name, d) in DIRS {
        if rand_f(level) < GROWTH_CHANCE {
            let growth = decide_growth(level, pos);
            let Some(cluster) = cluster_of(&gem) else { return };
            let n = add(pos, d);
            if id_at(level, n).as_deref() == Some("minecraft:air") {
                set(level, n, &format!("{cluster}[facing={name},growth_type={growth},stage=0]"));
            }
        }
    }
}

/// TypeGemClusterBlock.gemClusterCanGrow.
fn cluster_can_grow(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    let growth = prop(level, state, "growth_type").unwrap_or_default();
    let stage = prop(level, state, "stage").unwrap_or_default();
    if growth == "none" || (growth == "stunted" && stage == "3") {
        return false;
    }
    let facing = prop(level, state, "facing").unwrap_or_default();
    let support = id_at(level, add(pos, neg(dir_vec(&facing)))).unwrap_or_default();
    cluster_of(&support).is_some() || support == CORE
}

/// TypeGemClusterBlock.advanceGrowth: one stage, and a grown cluster becomes its gem block.
/// (Upstream first marks a cluster with a gem beside it stunted, then overwrites it with the gem block in the same
/// call, so only the gem block is set here; its addClustersToBlock gets the cluster's state and adds nothing.)
fn advance(level: &mut dyn LevelWriteHost, pos: [i32; 3], state: BlockState) {
    if !cluster_can_grow(level, pos, state) {
        return;
    }
    let stage: i32 = prop(level, state, "stage").and_then(|s| s.parse().ok()).unwrap_or(0);
    if stage < 3 {
        level.set_block_property(pos, "stage", &(stage + 1).to_string(), 3);
        return;
    }
    let id = level.state_block(state).unwrap_or_default().to_owned();
    if let Some(t) = id.strip_suffix("_gem_cluster") {
        set(level, pos, &format!("{t}_gem_block"));
    }
}

/// growClusters: the clusters facing away from a gem block may (10%) advance on random ticks.
fn grow_clusters(level: &mut dyn LevelWriteHost, pos: [i32; 3]) {
    for (name, d) in DIRS {
        let n = add(pos, d);
        let Some(s) = level.block_state(n) else { continue };
        if !level.state_block(s).is_some_and(|id| id.ends_with("_gem_cluster")) {
            continue;
        }
        let roll = prop(level, s, "facing").as_deref() == Some(name) && rand_f(level) < GROWTH_CHANCE;
        if roll {
            advance(level, n, s);
        }
    }
}

struct Core;

#[mod_api::horizon_part]
impl BlockPart for Core {
    /// TypeGemCoreBlock.randomTick: a small gem mass with no full cluster gets one; then every connected gem
    /// block may sprout clusters and grow those on it (expand).
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        if rand_f(level) >= TICK_CHANCE {
            return Flow::Cancel;
        }
        let gems = connected(level, pos);
        let clusters = connected_clusters(level, &gems);
        let full = clusters.iter().filter(|(_, s)| prop(&*level, *s, "growth_type").as_deref() == Some("full")).count();
        if full == 0 && gems.len() < MIN_GROWTH && !clusters.is_empty() {
            let (p, _) = clusters[rand_i(level, clusters.len() as i32) as usize];
            level.set_block_property(p, "growth_type", "full", 3);
        }
        for g in gems {
            add_clusters(level, g);
            grow_clusters(level, g);
        }
        Flow::Cancel
    }
}

struct Cluster;

#[mod_api::horizon_part]
impl BlockPart for Cluster {
    fn can_survive(&self, level: &dyn LevelHost, ev: &mut mod_api::CanSurviveEvent) -> Option<bool> {
        super::crops::backing_face(level, ev.state, xyz(ev.pos))
    }

    fn update_shape(&self, level: &mut dyn mod_api::LevelTicksHost, ev: &mut mod_api::UpdateShapeEvent) -> Option<BlockState> {
        let facing = prop(level, ev.state, "facing")?;
        if dir_vec(dir_name(ev.direction)) == neg(dir_vec(&facing))
            && super::crops::backing_face(level, ev.state, xyz(ev.pos)) == Some(false)
        {
            return level.block_state_id("minecraft:air");
        }
        None
    }

    /// getStateForPlacement: facing the clicked face; it grows (full) only when placed on the crystal core.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let face = dir_name(ev.context.face);
        let behind = add(xyz(ev.context.pos), neg(dir_vec(face)));
        let growth = if id_at(level, behind).as_deref() == Some(CORE) { "full" } else { "none" };
        let s = level.state_with_property(ev.state, "facing", face)?;
        let s = level.state_with_property(s, "stage", "0")?;
        Some(level.state_with_property(s, "growth_type", growth))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gem_mapping() {
        assert_eq!(super::cluster_of("cobblemon:fire_gem_block").as_deref(), Some("cobblemon:fire_gem_cluster"));
        assert_eq!(super::cluster_of("cobblemon:deepslate_crystal_core"), None);
    }
}
