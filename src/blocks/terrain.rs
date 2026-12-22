//! TerrainSeedBlock (electric/psychic/misty/grassy_seed): a farmland crop that grows over two halves and becomes its
//! flower at age 4. TerrainPlantBlock + TerrainPlantBlockEntity (voltaconia glows in thunder, verdroot in rain,
//! lucibell while an entity stands in it) and MistleafFlowerBlock + MistleafFlowerBlockEntity (glows by moon phase at
//! night, comparator output = glow). Light per GLOWING value is the block files' state_light.
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use mod_api::{
    AnalogOutputEvent, BlockEntityPart, BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockPart,
    BlockState, BlockUpdateFlags, CanSurviveEvent, EntityInsideEvent, Flow, HasAnalogOutputEvent, Host, HostBlockStates,
    IsBonemealSuccessEvent, IsValidBonemealTargetEvent, OnDestroyedByPlayerEvent, LevelHost, LevelRef, LevelSide, LevelTicksHost, LevelWriteHost,
    PerformBonemealEvent, RandomSource, RandomTickEvent, Registrar, ServerHost, UpdateShapeEvent,
};

use super::{add, be_level, id_at, is_air, prop, xyz};

/// TerrainSeedType: seed block → flower block.
const SEEDS: [(&str, &str); 4] = [
    ("cobblemon:electric_seed", "cobblemon:voltaconia"),
    ("cobblemon:psychic_seed", "cobblemon:lucibell"),
    ("cobblemon:misty_seed", "cobblemon:mistleaf"),
    ("cobblemon:grassy_seed", "cobblemon:verdroot"),
];
const MATURE_AGE: i32 = 4;
const LUCIBELL: &str = "cobblemon:lucibell";
const VOLTACONIA: &str = "cobblemon:voltaconia";
const VERDROOT: &str = "cobblemon:verdroot";
const MISTLEAF: &str = "cobblemon:mistleaf";
const PLANTS: [&str; 3] = [LUCIBELL, VOLTACONIA, VERDROOT];
/// TerrainPlantBlock.checkInside: scheduleTick(pos, this, 30) while something is inside.
const RECHECK: i64 = 30;

/// Lucibells an entity walked into this tick, by (dimension, pos): entity_inside cannot write both halves, so the
/// lower half's block entity tick runs checkInside for them.
static TOUCHED: Mutex<Option<HashSet<(String, [i32; 3])>>> = Mutex::new(None);
/// The game time of a glowing lucibell's next checkInside (its scheduled tick), by (dimension, lower pos).
static RECHECKS: Mutex<Option<HashMap<(String, [i32; 3]), i64>>> = Mutex::new(None);

/// Coordinates and game times are world-local even when two saves use the same dimension ID.
pub(crate) fn stop() {
    *TOUCHED.lock().unwrap() = None;
    *RECHECKS.lock().unwrap() = None;
}

pub(super) fn register(r: &mut dyn Registrar) {
    for (seed, _) in SEEDS {
        let k = r.block_key(seed);
        r.block_part(k, Seed);
    }
    let plants = r.block_entity_type("cobblemon:terrain_plant").blocks(&PLANTS).build();
    if let Err(e) = r.block_entity_part(&plants, Plant) {
        eprintln!("[cobblemon] terrain plant block entity: {e}");
    }
    let mistleaf = r.block_entity_type("cobblemon:mistleaf_flower").blocks(&[MISTLEAF]).build();
    if let Err(e) = r.block_entity_part(&mistleaf, Mistleaf) {
        eprintln!("[cobblemon] mistleaf block entity: {e}");
    }
}

fn int_prop(level: &dyn LevelHost, state: BlockState, key: &str) -> i32 {
    prop(level, state, key).and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn side(level: LevelSide<'_>) -> &dyn LevelHost {
    match level {
        LevelSide::Server(l) | LevelSide::Client(l) => l,
    }
}

fn seed_of(level: &dyn LevelHost, state: BlockState) -> Option<(&'static str, &'static str)> {
    let id = level.state_block(state)?;
    SEEDS.iter().copied().find(|(s, _)| *s == id)
}

/// isLower: this seed's block, lower half.
fn is_lower(level: &dyn LevelHost, pos: [i32; 3], seed: &str) -> Option<BlockState> {
    let s = level.block_state(pos)?;
    (level.state_block(s) == Some(seed) && prop(level, s, "half").as_deref() == Some("lower")).then_some(s)
}

/// getLowerHalf.
fn lower_half(level: &dyn LevelHost, pos: [i32; 3], state: BlockState, seed: &str) -> Option<([i32; 3], BlockState)> {
    if prop(level, state, "half").as_deref() == Some("lower") {
        return Some((pos, state));
    }
    let below = add(pos, [0, -1, 0]);
    is_lower(level, below, seed).map(|s| (below, s))
}

/// canSurvive: the lower half on farmland, the upper over a lower half.
fn survives(level: &dyn LevelHost, pos: [i32; 3], state: BlockState, seed: &str) -> bool {
    if prop(level, state, "half").as_deref() == Some("upper") {
        return is_lower(level, add(pos, [0, -1, 0]), seed).is_some();
    }
    id_at(level, add(pos, [0, -1, 0])).as_deref() == Some("minecraft:farmland")
}

/// canGrow: not mature, surviving, and (at age 4) room above.
fn can_grow(level: &dyn LevelHost, pos: [i32; 3], state: BlockState, seed: &str) -> bool {
    let age = int_prop(level, state, "age");
    let into = id_at(level, add(pos, [0, 1, 0])).is_some_and(|id| is_air(&id) || id == seed);
    age < MATURE_AGE && survives(level, pos, state, seed) && !(!into && age >= MATURE_AGE)
}

/// grow: age up; from age 2 the upper half; at age 4 the flower's two halves.
fn grow(level: &mut dyn LevelWriteHost, pos: [i32; 3], state: BlockState, increment: i32) {
    let Some((seed, flower)) = seed_of(level, state) else { return };
    if !can_grow(level, pos, state, seed) {
        return;
    }
    let new = (int_prop(level, state, "age") + increment).min(MATURE_AGE);
    level.set_block_property(pos, "age", &new.to_string(), 2);
    let above = add(pos, [0, 1, 0]);
    if new >= 2 {
        if let Some(up) = level.block_state(above) {
            let up_id = level.state_block(up).unwrap_or_default().to_owned();
            if is_air(&up_id) {
                if let Some(s) = level.block_state_id(&format!("{seed}[age={new},half=upper]")) {
                    level.set_block(above, s, BlockUpdateFlags::CLIENTS);
                }
            } else if prop(level, up, "half").as_deref() == Some("upper") {
                level.set_block_property(above, "age", &new.to_string(), 2);
            }
        }
    }
    if new == MATURE_AGE {
        let glow = if flower == MISTLEAF { "0" } else { "false" };
        for (p, half) in [(above, "upper"), (pos, "lower")] {
            if let Some(s) = level.block_state_id(&format!("{flower}[glowing={glow},half={half}]")) {
                level.set_block(p, s, BlockUpdateFlags::CLIENTS);
            }
        }
    }
}

struct Seed;

#[mod_api::horizon_part]
impl BlockPart for Seed {
    /// playerWillDestroy: in creative, preventDropFromBottomPart (an upper half takes its lower half along, no
    /// drops; the block holds no fluid, so air); outside creative the drops are the loot table's, as dropResources.
    /// The effect needs the old state of the lower half even though it is sent after the replacement.
    fn on_destroyed_by_player(&self, host: &mut dyn ServerHost, ev: &mut OnDestroyedByPlayerEvent<'_>) -> Option<bool> {
        let player = host.player(ev.player)?;
        if player.is_creative(&*host) != Some(true) {
            return None;
        }
        let level = player.level(&*host)?;
        let meta = host.block_states();
        if ev.state.property(&meta, "half").ok().flatten() != Some("upper") {
            return None;
        }
        let below = add(ev.pos, [0, -1, 0]);
        let lower = level.block_state(&*host, below)?;
        if lower.block() == ev.state.block() && lower.property(&meta, "half").ok().flatten() == Some("lower") {
            drop(meta);
            let air = host.block_state_id("minecraft:air")?;
            let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS | BlockUpdateFlags::SUPPRESS_DROPS;
            if level.set_block(host, below, air, flags).unwrap_or(false) {
                let _ = level.block_break_effect(host, below, lower);
            }
        }
        None
    }

    /// randomTick: the lower half grows one age with chance 1/32 in raw light 9+ (CropBlock.hasSufficientLight).
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        let Some((seed, _)) = seed_of(level, ev.state) else { return Flow::Continue };
        if prop(level, ev.state, "half").as_deref() != Some("lower") || !can_grow(level, pos, ev.state, seed) {
            return Flow::Cancel;
        }
        let roll = level.with_random(|r| r.next_int_bound(32).unwrap_or(1)).unwrap_or(1);
        if level.raw_brightness(pos, 0) >= 9 && roll == 0 {
            grow(level, pos, ev.state, 1);
        }
        Flow::Cancel
    }

    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        let level = side(level);
        let (seed, _) = seed_of(level, ev.state)?;
        Some(lower_half(level, xyz(ev.pos), ev.state, seed).is_some_and(|(p, s)| can_grow(level, p, s, seed)))
    }

    fn is_bonemeal_success(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    /// performBonemeal: getBonemealAgeIncrease is 1.
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        let Some((seed, _)) = seed_of(level, ev.state) else { return };
        if let Some((p, s)) = lower_half(level, xyz(ev.pos), ev.state, seed) {
            grow(level, p, s, 1);
        }
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        let (seed, _) = seed_of(level, ev.state)?;
        Some(survives(level, xyz(ev.pos), ev.state, seed))
    }

    /// updateShape: below age 2 its own canSurvive, from age 2 CropBlock's (the same canSurvive): air when it fails.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let (seed, _) = seed_of(level, ev.state)?;
        if survives(level, xyz(ev.pos), ev.state, seed) {
            return None;
        }
        level.block_state_id("minecraft:air")
    }
}

/// Sets property `glowing` of the block at `pos` to `value` when it differs.
fn set_glowing(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], value: &str, flags: BlockUpdateFlags) {
    let Some(state) = level.block_state(&*host, pos) else { return };
    let Some(text) = host.block_state_string(state) else { return };
    if super::prop_of(&text, "glowing").as_deref() == Some(value) {
        return;
    }
    let old = super::prop_of(&text, "glowing").unwrap_or_default();
    let new = text.replace(&format!("glowing={old}"), &format!("glowing={value}"));
    if let Some(s) = host.block_state_id(&new) {
        let _ = level.set_block(host, pos, s, flags);
    }
}

fn entities_at(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    // TerrainPlantBlock.AABB.
    let min = [pos[0] as f64 + 0.125, pos[1] as f64, pos[2] as f64 + 0.125];
    let max = [pos[0] as f64 + 0.875, pos[1] as f64 + 1.0, pos[2] as f64 + 0.875];
    level.entities_in(host, min, max).is_some_and(|v| !v.is_empty())
}

/// checkInside on the lower half: both halves glow while an entity is in either one; while lit it checks again in
/// 30 ticks.
fn check_inside(host: &mut dyn ServerHost, level: LevelRef, dim: &str, pos: [i32; 3]) {
    let above = add(pos, [0, 1, 0]);
    let upper = level.block_state(&*host, above).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with(LUCIBELL) && s.contains("half=upper"));
    let inside = entities_at(&*host, level, pos) || (upper && entities_at(&*host, level, above));
    let value = if inside { "true" } else { "false" };
    set_glowing(host, level, pos, value, BlockUpdateFlags::CLIENTS);
    if upper {
        set_glowing(host, level, above, value, BlockUpdateFlags::CLIENTS);
    }
    let mut map = RECHECKS.lock().unwrap();
    let map = map.get_or_insert_with(HashMap::new);
    if inside {
        map.insert((dim.to_owned(), pos), level.game_time(&*host).unwrap_or(0) + RECHECK);
    } else {
        map.remove(&(dim.to_owned(), pos));
    }
}

// Only lower halves drain TOUCHED. Never queue a second key for a non-ticking cell.
fn lucibell_base(pos: [i32; 3], half: Option<&str>) -> Option<[i32; 3]> {
    match half {
        Some("upper") => Some(add(pos, [0, -1, 0])),
        Some("lower") => Some(pos),
        _ => None,
    }
}

#[test]
fn lucibell_queues_one_lower_cell() {
    assert_eq!(lucibell_base([3, 5, 7], Some("upper")), Some([3, 4, 7]));
    assert_eq!(lucibell_base([3, 4, 7], Some("lower")), Some([3, 4, 7]));
    assert_eq!(lucibell_base([3, 5, 7], None), None);
}

struct Plant;

#[mod_api::horizon_part]
impl BlockPart for Plant {
    fn is_valid_bonemeal_target(&self, _: LevelSide<'_>, _: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        Some(false)
    }

    fn on_block_state_change(&self, side: LevelSide, ev: &mut mod_api::OnBlockStateChangeEvent) {
        let LevelSide::Server(level) = side else { return };
        if ev.predicted || ev.old.block() == ev.new.block() || level.state_block(ev.old) != Some(LUCIBELL) {
            return;
        }
        if level.state_property(ev.old, "half") == Some("lower") {
            let key = (ev.dimension.key().id().to_string(), xyz(ev.pos));
            if let Some(set) = TOUCHED.lock().unwrap().as_mut() {
                set.remove(&key);
            }
            if let Some(map) = RECHECKS.lock().unwrap().as_mut() {
                map.remove(&key);
            }
        }
    }

    /// entityInside: an unlit lucibell (either half) asks its lower half to checkInside.
    /// shortcut: engine-blocked: the check runs at the lower half's next block entity tick, a tick later than
    /// upstream: entity_inside gets a LevelRandomHost, which cannot write a neighbouring block.
    fn entity_inside(&self, level: &mut dyn mod_api::LevelRandomHost, ev: &mut EntityInsideEvent<'_>) {
        if level.is_client_side() || level.state_block(ev.state) != Some(LUCIBELL)
            || level.state_property(ev.state, "glowing") == Some("true") {
            return;
        }
        let Some(pos) = lucibell_base(xyz(ev.pos), level.state_property(ev.state, "half")) else { return };
        TOUCHED.lock().unwrap().get_or_insert_with(HashSet::new).insert((ev.dimension.to_owned(), pos));
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for Plant {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if PLANTS.contains(&ev.block) {
            ev.ticks = true;
        }
    }

    /// TerrainPlantBlockEntity.serverTick (voltaconia: isThundering; verdroot: isRaining and not thundering) and, for
    /// a lucibell's lower half, the entityInside / scheduled checkInside.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let Some((level, changed)) = be_level(&*host, &mut ev.entity.nbt, pos, &PLANTS) else { return };
        if !changed {
            *ev.reply = BlockEntityTickReply::Unchanged;
        }
        let Some(text) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) else { return };
        let id = text.split('[').next().unwrap_or_default().to_owned();
        let wanted = match id.as_str() {
            VOLTACONIA => Some(level.is_thundering(&*host) == Some(true)),
            VERDROOT => Some(level.is_raining(&*host) == Some(true) && level.is_thundering(&*host) != Some(true)),
            _ => None,
        };
        if let Some(w) = wanted {
            set_glowing(host, level, pos, if w { "true" } else { "false" }, BlockUpdateFlags::CLIENTS);
            return;
        }
        if id != LUCIBELL || super::prop_of(&text, "half").as_deref() != Some("lower") {
            return;
        }
        let Some(dim) = level.dimension().id(&*host) else { return };
        let key = (dim.clone(), pos);
        let touched = TOUCHED.lock().unwrap().as_mut().is_some_and(|s| s.remove(&key));
        let now = level.game_time(&*host).unwrap_or(0);
        let lit = super::prop_of(&text, "glowing").as_deref() == Some("true");
        // The block state survives a restart, the in-memory timer does not.
        let due = RECHECKS.lock().unwrap().as_ref().and_then(|m| m.get(&key).copied()).map_or(lit, |t| now >= t);
        if (touched && !lit) || due {
            check_inside(host, level, &dim, pos);
        }
    }
}

/// MistleafFlowerBlockEntity: the glow for the moon phase at night (dayTime % 24000 in 12542..=23459), else 0.
fn mistleaf_glow(day_time: i64) -> i32 {
    let night = (12542..=23459).contains(&day_time.rem_euclid(24000));
    if !night {
        return 0;
    }
    // Level.getMoonPhase: (dayTime / 24000) % 8.
    match (day_time / 24000).rem_euclid(8) {
        4 => 1,
        5 => 3,
        6 => 5,
        7 => 7,
        0 => 8,
        1 => 6,
        2 => 4,
        _ => 2,
    }
}

struct Mistleaf;

#[mod_api::horizon_part]
impl BlockPart for Mistleaf {
    fn is_valid_bonemeal_target(&self, _: LevelSide<'_>, _: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        Some(false)
    }

    fn has_analog_output(&self, level: &dyn LevelHost, ev: &mut HasAnalogOutputEvent) {
        if level.state_block(ev.state) == Some(MISTLEAF) {
            ev.output = true;
        }
    }

    /// getAnalogOutputSignal: the GLOWING value.
    fn analog_output(&self, level: &dyn LevelHost, ev: &mut AnalogOutputEvent) {
        if level.state_block(ev.state) == Some(MISTLEAF) {
            ev.output = int_prop(level, ev.state, "glowing");
        }
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for Mistleaf {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == MISTLEAF {
            ev.ticks = true;
        }
    }

    /// serverTick: each half sets its own GLOWING (UPDATE_ALL).
    /// Levels without their own clock have no local moon cycle.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let Some((level, changed)) = be_level(&*host, &mut ev.entity.nbt, pos, &[MISTLEAF]) else { return };
        if !changed {
            *ev.reply = BlockEntityTickReply::Unchanged;
        }
        let glow = level.clock_time(&*host).map_or(0, mistleaf_glow);
        set_glowing(host, level, pos, &glow.to_string(), BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

#[cfg(test)]
mod tests {
    use super::mistleaf_glow;

    #[test]
    fn moon_glow() {
        assert_eq!(mistleaf_glow(6000), 0);
        assert_eq!(mistleaf_glow(18000), 8);
        assert_eq!(mistleaf_glow(4 * 24000 + 18000), 1);
        assert_eq!(mistleaf_glow(3 * 24000 + 23459), 2);
        assert_eq!(mistleaf_glow(3 * 24000 + 23460), 0);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("blocks::terrain::TOUCHED", TOUCHED.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("blocks::terrain::RECHECKS", RECHECKS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
