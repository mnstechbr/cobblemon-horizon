//! Cobblemon's plant blocks: berry bushes (`BerryBlock`, timers and mulch in berry.rs), mints (`MintBlock`),
//! apricorns (`ApricornBlock`), medicinal leek and galarica nut bush. One Part grows them by random
//! tick and bone meal, harvests ripe berries and apricorns by hand, and drops an apricorn whose
//! leaves are gone. The blocks tick because their JSON sets `random_ticks` (tools/convert.py,
//! tools/convert_plants.py). crops.rs has the other crops, saccharine, pots, stripping and mulch;
//! crystal.rs the tumblestones and type gems.

pub mod berry;
pub mod crops;
mod crystal;
pub(crate) mod flowers;
mod data;

use std::collections::HashMap;
use std::sync::OnceLock;

use mod_api::{
    self, BlockEntityPart, BlockGrowFeatureEvent, BlockKey, BlockPart, BlockPos, BlockState, BlockUpdateFlags,
    Direction, Flow, HostBlockStates, InteractionResult, IsBonemealSuccessEvent, IsValidBonemealTargetEvent,
    GameEventContext, ItemStack, LevelHost, LevelRandomHost, LevelSide, LevelTicksHost, LevelWriteHost,
    OnDestroyedByPlayerEvent, PerformBonemealEvent, RandomSource, RandomTickEvent, Registrar, ServerHost, SoundSource,
    UpdateShapeEvent, UseWithoutItemEvent,
};

#[derive(Clone, Copy)]
enum Kind {
    /// Grown by berry.rs through its block entity.
    Berry,
    Apricorn,
    /// Grows one age with chance `1/one_in` per tick; `light`: needs raw brightness >= 9.
    Crop { max: u8, one_in: i32, light: bool },
    /// NutBushBlock: light read above it, picked by hand at age 3, slows what walks in.
    NutBush,
}

impl Kind {
    fn max(self) -> u8 {
        match self {
            Kind::Berry => 5,
            Kind::Apricorn => 3,
            Kind::Crop { max, .. } => max,
            Kind::NutBush => 3,
        }
    }
}

static PLANTS: OnceLock<HashMap<BlockKey, Kind>> = OnceLock::new();

const APRICORNS: [&str; 7] = ["black", "blue", "green", "pink", "red", "white", "yellow"];
const MINTS: [&str; 6] = ["red", "blue", "cyan", "pink", "green", "white"];
pub(crate) fn register(r: &mut dyn Registrar) {
    let mut map = HashMap::new();
    let berry_ids: Vec<String> = data::BERRIES.iter().map(|b| format!("cobblemon:{}", b.name)).collect();
    for id in &berry_ids {
        map.insert(r.block_key(id), Kind::Berry);
    }
    // BerryBlockEntity: the bushes' timers, growth points and mulch.
    let ids: Vec<&str> = berry_ids.iter().map(String::as_str).collect();
    let be = r.block_entity_type("cobblemon:berry").blocks(&ids).build();
    if let Err(e) = r.block_entity_part(&be, BerryEntity) {
        eprintln!("[cobblemon] berry block entity not attached: {e:?}");
    }
    for c in APRICORNS {
        let id = format!("cobblemon:{c}_apricorn");
        map.insert(r.block_key(&id), Kind::Apricorn);
    }
    for c in MINTS {
        map.insert(r.block_key(&format!("cobblemon:{c}_mint")), Kind::Crop { max: 7, one_in: 8, light: true });
    }
    map.insert(r.block_key("cobblemon:medicinal_leek"), Kind::Crop { max: 3, one_in: 4, light: false });
    map.insert(r.block_key("cobblemon:galarica_nut_bush"), Kind::NutBush);
    for &key in map.keys() {
        r.block_part(key, PlantPart);
    }
    let _ = PLANTS.set(map);
    crops::register(r);
    crystal::register(r);
    flowers::register(r);
}

/// LevelWriteHost cannot emit game events. Preserve the state immediately after growth.
static GROWTH: std::sync::Mutex<Vec<(String, [i32; 3], BlockState)>> = std::sync::Mutex::new(Vec::new());

/// Sky attenuation at the latest server tick. LevelWriteHost only exposes raw_brightness.
static DARKEN: std::sync::Mutex<Vec<(String, i32)>> = std::sync::Mutex::new(Vec::new());

fn sky_darken(values: &[(String, i32)], dim: &str) -> i32 {
    values.iter().find(|(id, _)| id == dim).map_or(0, |(_, dark)| *dark)
}

#[test]
fn root_light_uses_only_its_dimensions_sky() {
    let values = [("a".to_string(), 11), ("b".to_string(), 2)];
    assert_eq!(sky_darken(&values, "b"), 2);
    assert_eq!(sky_darken(&values, "a"), 11);
    assert_eq!(sky_darken(&values, "missing"), 0);
}

pub(crate) fn tick(host: &mut dyn ServerHost) {
    let mut values = std::mem::take(&mut *DARKEN.lock().unwrap());
    values.clear();
    for level in host.levels().list_levels() {
        if let (Some(id), Some(dark)) = (level.dimension().id(&*host), level.get_sky_darken(&*host)) {
            values.push((id, dark));
        }
    }
    *DARKEN.lock().unwrap() = values;
    let changes = std::mem::take(&mut *GROWTH.lock().unwrap());
    for (dim, pos, state) in changes {
        if let Some(level) = host.level(&dim) {
            let ctx = GameEventContext { source_entity: None, affected_state: Some(state) };
            let _ = level.game_event(host, "minecraft:block_change", pos.map(|v| v as f64 + 0.5), ctx);
        }
    }
    berry::tick(host);
}

/// BerryBlockEntity's type; its data is read and written by berry.rs.
struct BerryEntity;

#[mod_api::horizon_part]
impl BlockPart for BerryEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for BerryEntity {
    fn block_entity_update_tag(&self, ev: &mut mod_api::BlockEntityUpdateTagEvent<'_>) -> Option<mod_api::Compound> {
        berry::update_tag(&ev.entity.nbt)
    }

    fn block_entity_submit(&self, host: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntitySubmitEvent<'_>) {
        berry::submit(host, ev)
    }
}

fn kind_of(state: BlockState) -> Option<Kind> {
    PLANTS.get()?.get(&state.block()).copied()
}

/// A property of `state`, read from its serialized form (`ns:id[age=3,facing=north]`).
fn prop(level: &dyn LevelHost, state: BlockState, name: &str) -> Option<String> {
    let text = level.state_string(state)?;
    let (_, props) = text.trim_end_matches(']').split_once('[')?;
    props.split(',').find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned))
}

fn age(level: &dyn LevelHost, state: BlockState) -> Option<u8> {
    prop(level, state, "age")?.parse().ok()
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

/// Sets `age` (UPDATE_CLIENTS) at `pos`.
fn set_age(level: &mut dyn LevelWriteHost, pos: [i32; 3], age: u8) {
    level.set_block_property(pos, "age", &age.to_string(), 2);
}

struct PlantPart;

#[mod_api::horizon_part]
impl BlockPart for PlantPart {
    /// A new berry bush gets its block entity data at once (BerryBlockEntity's constructor).
    fn on_block_state_change(&self, side: mod_api::LevelSide, ev: &mut mod_api::OnBlockStateChangeEvent) {
        let mod_api::LevelSide::Server(_) = side else { return };
        if !ev.predicted && ev.old.block() != ev.new.block() && ev.state == ev.new && matches!(kind_of(ev.new), Some(Kind::Berry)) {
            berry::queue_placed(ev.dimension.key().id().to_string(), xyz(ev.pos));
        }
    }

    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let Some(kind) = kind_of(ev.state) else {
            return Flow::Continue;
        };
        let pos = xyz(ev.pos);
        let Some(age) = age(level, ev.state) else {
            return Flow::Cancel;
        };
        if age >= kind.max() {
            return Flow::Cancel;
        }
        let grows = match kind {
            // BerryBlock.randomTick: processTick and growHelper run in berry::tick with the block entity.
            Kind::Berry => {
                if prop(level, ev.state, "rooted").as_deref() != Some("true") {
                    berry::queue_random_tick(ev.dimension.key().id().to_string(), pos);
                }
                return Flow::Cancel;
            }
            Kind::Apricorn => roll(level, 5),
            Kind::Crop { one_in, light, .. } => {
                (!light || level.raw_brightness(pos, 0) >= 9) && roll(level, one_in)
            }
            Kind::NutBush => level.raw_brightness([pos[0], pos[1] + 1, pos[2]], 0) >= 9 && roll(level, 8),
        };
        if grows {
            set_age(level, pos, age + 1);
            if matches!(kind, Kind::NutBush) {
                if let Some(next) = level.block_state(pos).filter(|s| s.block() == ev.state.block() && self::age(level, *s) == Some(age + 1)) {
                    GROWTH.lock().unwrap().push((ev.dimension.key().id().to_owned(), pos, next));
                }
            }
        }
        Flow::Cancel
    }

    fn is_valid_bonemeal_target(
        &self,
        level: LevelSide<'_>,
        ev: &mut IsValidBonemealTargetEvent,
    ) -> Option<bool> {
        let kind = kind_of(ev.state)?;
        let level: &dyn LevelHost = match level {
            LevelSide::Server(l) | LevelSide::Client(l) => l,
        };
        Some(age(level, ev.state)? < kind.max())
    }

    fn is_bonemeal_success(&self, _: &mut dyn LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    /// One age per meal; a berry (growHelper with its `boneMealChance`) in berry::tick.
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        let (Some(kind), Some(age)) = (kind_of(ev.state), age(level, ev.state)) else {
            return;
        };
        if let Kind::Berry = kind {
            berry::queue_bone_meal(ev.dimension.key().id().to_string(), xyz(ev.pos));
            return;
        }
        if age < kind.max() {
            set_age(level, xyz(ev.pos), age + 1);
        }
    }

    /// Empty-hand harvest: a ripe berry bush drops its yield and goes back to flowering
    /// (age 3); a ripe apricorn drops its loot and starts over at age 0.
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        ev: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let kind = kind_of(ev.state)?;
        let pos = ev.click.pos;
        if let Kind::Berry = kind {
            return berry_use(host, ev);
        }
        let level = host.level(host.dimension())?;
        let player = host.player(ev.click.player).map(|p| p.entity());
        if let Kind::NutBush = kind {
            return pick_nuts(host, level, pos, ev.state, player).then_some(InteractionResult::Success);
        }
        do_harvest(host, level, pos, ev.state, player).then_some(InteractionResult::Success)
    }

    /// NutBushBlock.entityInside: living things other than foxes and bees get stuck (0.8, 0.75, 0.8).
    fn entity_inside(&self, host: &mut dyn LevelRandomHost, ev: &mut mod_api::EntityInsideEvent<'_>) {
        if !matches!(kind_of(ev.state), Some(Kind::NutBush))
            || !bush_slows(ev.kind, host.swept_entity().is_some_and(|entity| entity.living))
        {
            return;
        }
        ev.run_before(mod_api::InsideEffect::Freeze, mod_api::EntityWrite::StuckIn([0.8, 0.75, 0.8]));
    }

    /// BerryBlock.playerWillDestroy: a ripe bush broken outside creative drops its harvest.
    fn on_destroyed_by_player(&self, host: &mut dyn ServerHost, ev: &mut OnDestroyedByPlayerEvent<'_>) -> Option<bool> {
        if let Some(Kind::Berry) = kind_of(ev.state) {
            if let Some(player) = host.player(ev.player) {
                berry::player_will_destroy(host, player, ev.pos, ev.state);
            }
        }
        None
    }

    /// `ApricornBlock.updateShape`: the apricorn falls (with its drops) when the leaves on its
    /// `facing` side go.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let Kind::Apricorn = kind_of(ev.state)? else {
            return None;
        };
        let side = match ev.direction {
            Direction::North => "north",
            Direction::South => "south",
            Direction::West => "west",
            Direction::East => "east",
            _ => return None,
        };
        if prop(level, ev.state, "facing")? != side
            || level.state_block(ev.neighbour) == Some("cobblemon:apricorn_leaves")
        {
            return None;
        }
        level.block_state_id("minecraft:air")
    }
}

/// BerryBlock.useWithoutItem: a shovel scrapes off the mulch, bone meal on an unripe bush passes, a ripe bush
/// is harvested (BerryBlockEntity.harvest).
fn berry_use(host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
    let click = ev.click;
    let level = host.level(&click.dimension.key().id().to_string())?;
    let player = host.player(click.player)?;
    let main = host.living(player.entity())?.hand_item(&*host, mod_api::Hand::Main);
    let held = main.map(|s| s.item().id(&*host)).unwrap_or_default();
    // ShovelItem: the vanilla shovels.
    if held.starts_with("minecraft:") && held.ends_with("_shovel") && berry::remove_mulch(host, level, click.pos, ev.state) {
        return Some(InteractionResult::Success);
    }
    let ripe = {
        let meta = host.block_states();
        ev.state.property(&meta, "age").ok().flatten() == Some("5")
    };
    if !ripe {
        return None;
    }
    berry::harvest(host, level, click.pos, ev.state, Some(player.entity())).then_some(InteractionResult::Success)
}

/// ShearableBlock.attemptShear (ApricornBlock, BerryBlock, RootBlock): what a dispenser's shears do to the block
/// in front (ShearsDispenserBehaviorMixin). True when it was sheared; the shears' damage is the caller's.
pub(crate) fn attempt_shear(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3], state: BlockState) -> bool {
    let center = pos.map(|c| c as f64 + 0.5);
    let age = {
        let meta = host.block_states();
        state.property(&meta, "age").ok().flatten().map(str::to_owned)
    };
    match kind_of(state) {
        // BerryBlock: only a ripe bush.
        Some(Kind::Berry) => age.as_deref() == Some("5") && berry::harvest(host, level, pos, state, None),
        // ApricornBlock: a ripe apricorn drops (harvest) and starts over, with the shear sound.
        Some(Kind::Apricorn) => {
            if age.as_deref() != Some("3") {
                return false;
            }
            level.play_sound(host, "minecraft:entity.sheep.shear", center, SoundSource::Blocks, 1.0, 1.0);
            harvest_apricorn(host, level, pos, state);
            let _ = level.game_event(host, "minecraft:shear", center, GameEventContext::default());
            true
        }
        Some(Kind::Crop { .. } | Kind::NutBush) => false,
        // RootBlock (big and energy roots): always sheared.
        None => {
            let Some(id) = host.block_state_string(state) else { return false };
            let (to, drop) = if id.starts_with("cobblemon:energy_root") {
                ("cobblemon:big_root", "cobblemon:energy_root")
            } else if id.starts_with("cobblemon:big_root") {
                ("minecraft:hanging_roots", "minecraft:string")
            } else {
                return false;
            };
            level.play_sound(host, "minecraft:entity.sheep.shear", center, SoundSource::Blocks, 1.0, 1.0);
            if let Some(s) = host.block_state_id(to) {
                let _ = level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            }
            let key = mod_api::Identifier::parse(drop).ok().and_then(|i| host.item_key(&i));
            if let Some(st) = key.map(ItemStack::of) {
                let _ = level.pop_resource(host, pos, st);
            }
            let _ = level.game_event(host, "minecraft:shear", center, GameEventContext::default());
            true
        }
    }
}

/// ApricornBlock.harvest: Block.dropResources (the `blocks/<colour>_apricorn` loot table) and back to age 0, facing
/// kept. The state it set.
fn harvest_apricorn(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3], state: BlockState) -> Option<BlockState> {
    for st in level.block_drops(host, pos, None, None).ok().flatten().unwrap_or_default() {
        let _ = level.pop_resource(host, pos, st);
    }
    let reset = { let meta = host.block_states(); state.with(&meta, "age", "0").ok()? };
    let _ = level.set_block(host, pos, reset, BlockUpdateFlags::CLIENTS);
    Some(reset)
}

/// ApricornBlock.doHarvest (useWithoutItem and attack on a ripe apricorn): the harvest, BLOCK_CHANGE from the player
/// and the harvest sound.
fn do_harvest(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3], state: BlockState, player: Option<mod_api::EntityRef>) -> bool {
    if !matches!(kind_of(state), Some(Kind::Apricorn)) || { let meta = host.block_states(); state.property(&meta, "age").ok().flatten() != Some("3") } {
        return false;
    }
    let reset = harvest_apricorn(host, level, pos, state);
    let center = pos.map(|c| c as f64 + 0.5);
    let _ = level.game_event(host, "minecraft:block_change", center, GameEventContext { source_entity: player, affected_state: reset });
    level.play_sound(host, "cobblemon:block.apricorn.harvest", center, SoundSource::Blocks, 1.0, 1.0);
    true
}

/// NutBushBlock.useWithoutItem: a ripe bush gives 1-2 galarica nuts and goes back to age 1.
fn pick_nuts(host: &mut dyn ServerHost, level: mod_api::LevelRef, pos: [i32; 3], state: BlockState, player: Option<mod_api::EntityRef>) -> bool {
    if { let meta = host.block_states(); state.property(&meta, "age").ok().flatten() != Some("3") } {
        return false;
    }
    let n = 1 + level.with_random(host, |r| r.next_int_bound(2).unwrap_or(0)).unwrap_or(0);
    let key = mod_api::Identifier::parse("cobblemon:galarica_nuts").ok().and_then(|i| host.item_key(&i));
    if let Some(st) = key.and_then(|k| ItemStack::new(k, n as u32)) {
        let _ = level.pop_resource(host, pos, st);
    }
    let pitch = 0.8 + level.with_random(host, |r| r.next_float()).unwrap_or(0.5) * 0.4;
    let center = pos.map(|c| c as f64 + 0.5);
    level.play_sound(host, "minecraft:block.sweet_berry_bush.pick_berries", center, SoundSource::Blocks, 1.0, pitch);
    let reset = { let meta = host.block_states(); state.with(&meta, "age", "1").ok() };
    if let Some(s) = reset {
        let _ = level.set_block(host, pos, s, BlockUpdateFlags::CLIENTS);
    }
    let _ = level.game_event(host, "minecraft:block_change", center, GameEventContext { source_entity: player, affected_state: reset });
    true
}

/// Hooks::left_click_block: ApricornBlock.attack harvests a ripe apricorn (the dig goes on).
pub(crate) fn left_click_block(host: &mut dyn ServerHost, ev: &mut mod_api::LeftClickBlockEvent) {
    let player = host.players().acting_player().map(|p| p.entity());
    if let Some(level) = host.level(host.dimension()) {
        do_harvest(host, level, ev.pos, ev.state, player);
    }
}

fn roll(level: &mut dyn LevelWriteHost, one_in: i32) -> bool {
    level.with_random(|r| r.next_int_bound(one_in).unwrap_or(1)) == Some(0)
}

/// Apricorn and saccharine saplings (oak template) grow their own Cobblemon tree.
pub(crate) fn block_grow_feature(level: &mut dyn LevelRandomHost, ev: &mut BlockGrowFeatureEvent<'_>) {
    let Some(id) = level.block_state(xyz(ev.pos)).and_then(|s| level.state_block(s)) else {
        return;
    };
    let tree = match id.strip_suffix("_sapling") {
        Some("cobblemon:saccharine") => "cobblemon:saccharine_tree".to_owned(),
        Some(a) if a.starts_with("cobblemon:") && a.ends_with("_apricorn") => format!("{a}_tree"),
        _ => return,
    };
    *ev.feature = Some(tree);
}

#[cfg(test)]
mod tests {
    #[test]
    fn berry_table_is_sane() {
        let b = super::data::BERRIES;
        assert_eq!(b.len(), 70);
        assert!(b.iter().all(|b| b.base_yield.0 <= b.base_yield.1 && b.bone_meal_chance > 0.0 && b.growth_time.0 > 0 && b.refresh_rate.0 > 0));
    }
}

// ---- MedicinalLeekItem ------------------------------------------------------------------------------------------

/// MedicinalLeekItem.use calls getPlayerPOVHitResult with ClipContext.Fluid.SOURCE_ONLY.
fn source_hit(host: &dyn mod_api::Host, level: mod_api::LevelRef, eye: [f64; 3], dir: [f64; 3], reach: f64) -> Option<([i32; 3], [i32; 3])> {
    let end: [f64; 3] = std::array::from_fn(|i| eye[i] + dir[i] * reach);
    let block = level.clip(host, eye, end, mod_api::ClipBlock::Outline, mod_api::ClipFluid::SourceOnly)?;
    let face = match block.face {
        mod_api::BlockFace::Down => [0, -1, 0],
        mod_api::BlockFace::Up => [0, 1, 0],
        mod_api::BlockFace::North => [0, 0, -1],
        mod_api::BlockFace::South => [0, 0, 1],
        mod_api::BlockFace::West => [-1, 0, 0],
        mod_api::BlockFace::East => [1, 0, 0],
        _ => [0, 1, 0],
    };
    // A miss still places from the ray's end (BlockHitResult.miss keeps the end's block).
    Some((if block.miss { end.map(|v| v.floor() as i32) } else { block.block }, face))
}

/// MedicinalLeekItem.use: the leek plants on the block above the water source (or block) looked at, through
/// BlockItem.place: the clicked spot if replaceable, else the one past the hit face; the leek must survive there
/// (MedicinalLeekBlock.mayPlaceOn: the block under it in medicinal_leek_plantable holding a full water source).
fn leek_spot(host: &dyn mod_api::Host, player: mod_api::PlayerRef) -> Option<(mod_api::LevelRef, [i32; 3])> {
    let e = player.entity();
    let (eye, dir, level) = (e.eye_position(host)?, e.view_vector(host)?, e.level(host)?);
    let reach = if player.is_creative(host) == Some(true) { 5.0 } else { 4.5 };
    let (cell, face) = source_hit(host, level, eye, dir, reach)?;
    let replaceable = |c: [i32; 3]| level.block_state(host, c).is_some_and(|s| host.block_in_tag(s.block(), "minecraft:replaceable") == Some(true));
    let above = [cell[0], cell[1] + 1, cell[2]];
    let at = if replaceable(above) { above } else { [above[0] + face[0], above[1] + face[1], above[2] + face[2]] };
    let below = [at[0], at[1] - 1, at[2]];
    let floor = level.block_state(host, below)?;
    let water = host.block_state_id("minecraft:water").and_then(|w| host.state_fluid_state(w)).map(|f| f.fluid);
    let survives = host.block_in_tag(floor.block(), "cobblemon:medicinal_leek_plantable") == Some(true)
        && level.fluid_state(host, below).is_some_and(|f| f.amount == 8 && Some(f.fluid) == water);
    (replaceable(at) && survives).then_some((level, at))
}

/// MedicinalLeekItem.useOn returns PASS: clicking a block never places the leek there; the click goes on to
/// `use` (right_click_item below), which plants it only above a water source.
pub(crate) fn right_click_block(side: &mod_api::HostSide, ev: &mut mod_api::RightClickBlockEvent<'_>) {
    let host: &dyn mod_api::Host = match side {
        mod_api::HostSide::Server(h) => &**h,
        mod_api::HostSide::Client(h) => &**h,
    };
    if ev.click.stack.is_some_and(|s| s.item().id(host) == "cobblemon:medicinal_leek") {
        *ev.use_item = mod_api::TriState::False;
    }
}

/// Hooks::right_click_item for the medicinal leek: plant it (both sides, so the client doesn't start eating), else
/// the item's own use (eating).
pub(crate) fn right_click_item(side: mod_api::HostSide, ev: &mut mod_api::RightClickItemEvent<'_>) -> Flow {
    let host: &dyn mod_api::Host = match &side {
        mod_api::HostSide::Server(h) => &**h,
        mod_api::HostSide::Client(h) => &**h,
    };
    if ev.click.stack.item().id(host) != "cobblemon:medicinal_leek" {
        return Flow::Continue;
    }
    let player = match &side {
        mod_api::HostSide::Server(h) => h.player(ev.click.player),
        mod_api::HostSide::Client(h) => h.local_player(),
    };
    let Some(player) = player else { return Flow::Continue };
    let Some((level, at)) = leek_spot(host, player) else { return Flow::Continue };
    if let mod_api::HostSide::Server(host) = side {
        let Some(state) = host.block_state_id("cobblemon:medicinal_leek") else { return Flow::Continue };
        let _ = level.set_block(host, at, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        // SoundType MEDICINAL_LEEK_SOUNDS (volume 1, pitch 1.1): (1 + 1) / 2 and 1.1 * 0.8.
        level.play_sound(host, "cobblemon:block.medicinal_leek.plant", at.map(|c| c as f64 + 0.5), SoundSource::Blocks, 1.0, 0.88);
        let ctx = GameEventContext { source_entity: Some(player.entity()), affected_state: Some(state) };
        let _ = level.game_event(host, "minecraft:block_place", at.map(|c| c as f64 + 0.5), ctx);
        if player.is_creative(&*host) != Some(true) {
            if let Some(l) = host.living(player.entity()) {
                let stack = l.hand_item(&*host, ev.click.hand);
                let _ = l.set_hand_item(host, ev.click.hand, stack.and_then(|s| s.shrink(1)));
            }
        }
    }
    *ev.cancellation_result = InteractionResult::Success;
    Flow::Cancel
}

fn bush_slows(kind: &str, living: bool) -> bool {
    living && !matches!(kind, "minecraft:fox" | "minecraft:bee")
}

#[test]
fn nut_bush_uses_living_flag_before_applying_drag() {
    for kind in ["minecraft:player", "minecraft:cow", "cobblemon:wooloo", "other:creature"] {
        assert!(bush_slows(kind, true));
    }
    for kind in ["minecraft:fox", "minecraft:bee"] {
        assert!(!bush_slows(kind, true));
    }
    for kind in ["minecraft:item", "minecraft:arrow", "other:projectile"] {
        assert!(!bush_slows(kind, false));
    }
}
