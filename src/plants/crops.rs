//! The other plant blocks: VivichokeBlock and RevivalHerbBlock (CropBlock growth), HeartyGrainsBlock, the roots
//! (RootBlock, BigRootBlock, EnergyRootBlock), SaccharineLeafBlock, SaccharineLogBlock and
//! SaccharineLogSlatheredBlock, MintLitterBlock stacking, FlowerPotBlock for Cobblemon's 85 potted plants, the
//! axe strippables (CobblemonBlocks.strippedBlocks) and MulchItem.

use mod_api::{
    BlockPart, BlockPos, BlockState, BlockUpdateFlags, CanSurviveEvent, HostBlockStates, Direction, EquipmentSlot, Flow, Hand, Host,
    HostSide, Identifier, InteractionResult, IsBonemealSuccessEvent, IsValidBonemealTargetEvent, ItemPart, ItemStack,
    LevelHost, LevelRef, LevelSide, LevelTicksHost, LevelWriteHost, NeighborChangedEvent, PerformBonemealEvent,
    PlayerRef, RandomSource, RandomTickEvent, Registrar, ServerHost, SoundSource, StateForPlacementEvent,
    ToolAbility, ToolModifiedStateEvent, UpdateShapeEvent, UseItemOnEvent, UseOnEvent,
    UseWithoutItemEvent,
};

use super::{berry, data::POTS, prop};

const MINTS: [&str; 6] = ["red", "blue", "cyan", "pink", "green", "white"];
/// LevelEvent.PARTICLES_AND_SOUND_PLANT_GROWTH.
const PLANT_GROWTH_EVENT: i32 = 1505;
/// Config defaults: bigRootPropagationChance, energyRootChance, maxRootsInArea; RootBlock.MAX_PROPAGATING_LIGHT_LEVEL.
const ROOT_PROPAGATION: f64 = 0.5;
const ENERGY_ROOT_CHANCE: f32 = 0.25;
const MAX_ROOTS: usize = 9;
const MAX_ROOT_LIGHT: i32 = 11;
/// CobblemonBlocks.strippedBlocks.
const STRIPPED: [(&str, &str); 5] = [
    ("cobblemon:apricorn_wood", "cobblemon:stripped_apricorn_wood"),
    ("cobblemon:apricorn_log", "cobblemon:stripped_apricorn_log"),
    ("cobblemon:saccharine_wood", "cobblemon:stripped_saccharine_wood"),
    ("cobblemon:saccharine_log", "cobblemon:stripped_saccharine_log"),
    ("cobblemon:saccharine_log_slathered", "cobblemon:stripped_saccharine_log"),
];
const HORIZONTAL: [(Direction, &str, [i32; 3]); 4] = [
    (Direction::North, "north", [0, 0, -1]),
    (Direction::South, "south", [0, 0, 1]),
    (Direction::West, "west", [-1, 0, 0]),
    (Direction::East, "east", [1, 0, 0]),
];

pub(crate) fn register(r: &mut dyn Registrar) {
    part(r, "cobblemon:vivichoke_seeds", Crop { max: 7, meal: (1, 1) });
    part(r, "cobblemon:revival_herb", Crop { max: 8, meal: (2, 5) });
    part(r, "cobblemon:hearty_grains", Grains);
    for id in ["cobblemon:big_root", "cobblemon:energy_root"] {
        part(r, id, Root);
    }
    part(r, "cobblemon:saccharine_leaves", Leaves);
    part(r, "cobblemon:saccharine_log", Log);
    part(r, "cobblemon:saccharine_log_slathered", Slathered);
    for c in MINTS {
        part(r, &format!("cobblemon:{c}_mint_leaf_litter"), Litter);
    }
    part(r, "minecraft:flower_pot", Pot);
    for &(pot, _) in POTS {
        part(r, &format!("cobblemon:{pot}"), Potted);
    }
    for (log, _) in STRIPPED {
        part(r, log, Strippable);
    }
    for (i, m) in berry::MULCHES.iter().enumerate().take(8) {
        { let k = r.item_key(&format!("cobblemon:{m}_mulch")); r.item_part(k, Mulch(i)); }
    }
}

fn part<P: BlockPart>(r: &mut dyn Registrar, id: &str, p: P) {
    let k = r.block_key(id);
    r.block_part(k, p);
}

// ---- helpers ------------------------------------------------------------------------------------------------------

fn add(p: [i32; 3], d: [i32; 3]) -> [i32; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

pub(super) fn id_at(level: &dyn LevelHost, pos: [i32; 3]) -> Option<String> {
    level.block_state(pos).and_then(|s| level.state_block(s).map(str::to_owned))
}

pub(super) fn is_air(id: &str) -> bool {
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

fn in_tag(level: &dyn LevelHost, pos: [i32; 3], tag: &str) -> bool {
    level.block_state(pos).is_some_and(|s| level.block_in_tag(s.block(), tag) == Some(true))
}

fn int_prop(level: &dyn LevelHost, state: BlockState, key: &str) -> i32 {
    prop(level, state, key).and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn rand_f(level: &mut dyn LevelWriteHost) -> f32 {
    level.with_random(|r| r.next_float()).unwrap_or(1.0)
}

fn rand_i(level: &mut dyn LevelWriteHost, bound: i32) -> i32 {
    level.with_random(|r| r.next_int_bound(bound).unwrap_or(0)).unwrap_or(0)
}

/// Mth.nextInt(random, lo, hi), inclusive.
fn rand_between(level: &mut dyn LevelWriteHost, lo: i32, hi: i32) -> i32 {
    level.with_random(|r| r.next_int_between_inclusive(lo, hi).unwrap_or(lo)).unwrap_or(lo)
}

fn side(level: LevelSide<'_>) -> &dyn LevelHost {
    match level {
        LevelSide::Server(l) | LevelSide::Client(l) => l,
    }
}

fn state_id(level: &dyn LevelHost, s: &str) -> Option<BlockState> {
    level.block_state_id(s)
}

fn sprop(host: &dyn ServerHost, state: BlockState, key: &str) -> Option<String> {
    let meta = host.block_states();
    state.property(&meta, key).ok().flatten().map(str::to_owned)
}

fn swith(host: &dyn ServerHost, state: BlockState, key: &str, value: &str) -> Option<BlockState> {
    let meta = host.block_states();
    state.with(&meta, key, value).ok()
}

fn item_id(host: &dyn ServerHost, stack: Option<&ItemStack>) -> String {
    stack.map(|s| s.item().id(host)).unwrap_or_default()
}

fn item(host: &dyn ServerHost, id: &str) -> Option<ItemStack> {
    let key = Identifier::parse(id).ok().and_then(|i| host.item_key(&i))?;
    Some(ItemStack::of(key))
}

fn level_of(host: &dyn ServerHost, dim: &mod_api::LevelDimension) -> Option<LevelRef> {
    host.level(&dim.key().id().to_string())
}

fn center(pos: [i32; 3]) -> [f64; 3] {
    pos.map(|c| c as f64 + 0.5)
}

/// stack.consume(1, player): nothing for players with infinite materials. True when the hand is now empty.
fn consume(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, stack: &ItemStack) -> bool {
    if player.has_infinite_materials(&*host) == Some(true) {
        return false;
    }
    let left = stack.clone().shrink(1);
    let empty = left.is_none();
    if let Some(l) = host.living(player.entity()) {
        let _ = l.set_hand_item(host, hand, left);
    }
    empty
}

/// After a consume: the hand takes `id` when it emptied, else the player gets it (addItem / giveOrDropItemStack).
fn give_back(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, emptied: bool, id: &str) {
    let Some(stack) = item(&*host, id) else { return };
    if emptied {
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, hand, Some(stack));
        }
    } else {
        let _ = player.give_stack(host, stack);
    }
}

/// CropBlock.getGrowthSpeed (RevivalHerbBlock.getMoistureAmount): farmland under and around speeds it up, rows of
/// the same crop slow it down.
fn growth_speed(level: &dyn LevelHost, pos: [i32; 3], block: &str) -> f32 {
    let mut speed = 1.0f32;
    let ground = add(pos, [0, -1, 0]);
    for x in -1..=1 {
        for z in -1..=1 {
            let p = add(ground, [x, 0, z]);
            let mut boost = 0.0;
            if let Some(s) = level.block_state(p) {
                if level.state_block(s) == Some("minecraft:farmland") {
                    boost = if int_prop(level, s, "moisture") > 0 { 3.0 } else { 1.0 };
                }
            }
            if x != 0 || z != 0 {
                boost /= 4.0;
            }
            speed += boost;
        }
    }
    let same = |d: [i32; 3]| id_at(level, add(pos, d)).as_deref() == Some(block);
    let x_axis = same([-1, 0, 0]) || same([1, 0, 0]);
    let z_axis = same([0, 0, -1]) || same([0, 0, 1]);
    if (x_axis && z_axis) || same([-1, 0, -1]) || same([1, 0, -1]) || same([1, 0, 1]) || same([-1, 0, 1]) {
        speed /= 2.0;
    }
    speed
}

// ---- vivichoke, revival herb ------------------------------------------------------------------------------------

/// CropBlock with `max` ages; `meal`: the bone meal age increase range (vivichoke 1, revival herb vanilla's 2-5).
struct Crop {
    max: i32,
    meal: (i32, i32),
}

#[mod_api::horizon_part]
impl BlockPart for Crop {
    /// CropBlock.randomTick.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        let age = int_prop(level, ev.state, "age");
        if level.raw_brightness(pos, 0) < 9 || age >= self.max {
            return Flow::Cancel;
        }
        let block = level.state_block(ev.state).unwrap_or_default().to_owned();
        let speed = growth_speed(level, pos, &block);
        if rand_i(level, (25.0 / speed) as i32 + 1) == 0 {
            level.set_block_property(pos, "age", &(age + 1).to_string(), 2);
        }
        Flow::Cancel
    }

    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        Some(int_prop(side(level), ev.state, "age") < self.max)
    }

    fn is_bonemeal_success(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    /// CropBlock.growCrops.
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        let age = int_prop(level, ev.state, "age");
        let new = (age + rand_between(level, self.meal.0, self.meal.1)).min(self.max);
        level.set_block_property(xyz(ev.pos), "age", &new.to_string(), 2);
    }
}

/// RevivalHerbBlock.canHaveMulchApplied + applyMulch: surprise mulch on an unmutated herb up to age 6 picks one
/// of the four mutations.
fn revival_mulch(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, mulch: usize) -> bool {
    let age: i32 = sprop(&*host, state, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
    if berry::MULCHES[mulch] != "surprise" || age > 6 || sprop(&*host, state, "mutation").as_deref() != Some("none") {
        return false;
    }
    let pick = ["mental", "power", "white", "mirror"][level.with_random(host, |r| r.next_int_bound(4).unwrap_or(0)).unwrap_or(0) as usize];
    let Some(s) = swith(&*host, state, "mutation", pick) else { return false };
    level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS).unwrap_or(false)
}

// ---- hearty grains ------------------------------------------------------------------------------------------------

const GRAINS: &str = "cobblemon:hearty_grains";
const GRAINS_MAX: i32 = 6;
const AGE_AFTER_HARVEST: i32 = 3;

struct Grains;

fn is_lower(level: &dyn LevelHost, pos: [i32; 3]) -> Option<BlockState> {
    let s = level.block_state(pos)?;
    (level.state_block(s) == Some(GRAINS) && prop(level, s, "half").as_deref() == Some("lower")).then_some(s)
}

/// getLowerHalf.
fn lower_half(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> Option<([i32; 3], BlockState)> {
    if prop(level, state, "half").as_deref() == Some("lower") {
        return Some((pos, state));
    }
    let below = add(pos, [0, -1, 0]);
    is_lower(level, below).map(|s| (below, s))
}

/// canGrow (canSurvive is the block's own rule, checked by its shape updates).
fn grains_can_grow(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    let age = int_prop(level, state, "age");
    let into = id_at(level, add(pos, [0, 1, 0])).is_some_and(|id| is_air(&id) || id == GRAINS);
    age < GRAINS_MAX && !(!into && age >= AGE_AFTER_HARVEST)
}

/// grow: the lower half ages; from age 4 the upper half grows (or ages) with it.
fn grains_grow(level: &mut dyn LevelWriteHost, pos: [i32; 3], state: BlockState, increment: i32) {
    if !grains_can_grow(level, pos, state) {
        return;
    }
    let new = (int_prop(level, state, "age") + increment).min(GRAINS_MAX);
    level.set_block_property(pos, "age", &new.to_string(), 2);
    if new >= AGE_AFTER_HARVEST + 1 {
        let above = add(pos, [0, 1, 0]);
        let Some(up) = level.block_state(above) else { return };
        let up_id = level.state_block(up).unwrap_or_default().to_owned();
        if is_air(&up_id) {
            if let Some(s) = state_id(level, &format!("{GRAINS}[age={new},half=upper]")) {
                level.set_block(above, s, BlockUpdateFlags::CLIENTS);
            }
        } else if up_id == GRAINS && prop(level, up, "half").as_deref() == Some("upper") {
            level.set_block_property(above, "age", &new.to_string(), 2);
        }
    }
}

/// canSurvive: the lower half on land (or, in a water source, water) plantable soil; the upper on a lower half.
fn grains_survive(level: &dyn LevelHost, pos: [i32; 3], state: BlockState) -> bool {
    if prop(level, state, "half").as_deref() == Some("upper") {
        return is_lower(level, add(pos, [0, -1, 0])).is_some();
    }
    let floor = add(pos, [0, -1, 0]);
    // FluidTags.WATER && isSource: a source of water is the water block's own fluid.
    let source_water = level.block_state_id("minecraft:water").and_then(|w| level.state_fluid_state(w)).map(|f| f.fluid);
    let water = level.fluid_state(pos).is_some_and(|f| f.source && Some(f.fluid) == source_water);
    let tag = if water { "cobblemon:hearty_grains_water_plantable" } else { "cobblemon:hearty_grains_land_plantable" };
    in_tag(level, floor, tag)
}

#[mod_api::horizon_part]
impl BlockPart for Grains {
    /// randomTick: the lower half grows one age with chance 1/16 in light 8+.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        if prop(level, ev.state, "half").as_deref() != Some("lower") || !grains_can_grow(level, pos, ev.state) {
            return Flow::Cancel;
        }
        if level.raw_brightness(pos, 0) >= 8 && rand_i(level, 16) == 0 {
            grains_grow(level, pos, ev.state, 1);
        }
        Flow::Cancel
    }

    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        let level = side(level);
        Some(lower_half(level, xyz(ev.pos), ev.state).is_some_and(|(p, s)| grains_can_grow(level, p, s)))
    }

    fn is_bonemeal_success(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        if let Some((p, s)) = lower_half(level, xyz(ev.pos), ev.state) {
            let inc = rand_between(level, 1, 3);
            grains_grow(level, p, s, inc);
        }
    }

    /// getSoundType: HEARTY_GRAINS_WATER_SOUNDS when waterlogged, else HEARTY_GRAINS_SOUNDS.
    fn sound_type(&self, _: &dyn mod_api::LoopContext, ev: &mut mod_api::SoundTypeEvent<'_>) {
        let wet = WET_GRAINS.get().is_some_and(|w| w.contains(&ev.state));
        let [brk, step, place, hit, fall] = if wet {
            ["cobblemon:block.hearty_grains.break_water", "minecraft:block.grass.step", "cobblemon:block.hearty_grains.place_water", "minecraft:block.grass.hit", "minecraft:block.grass.fall"]
        } else {
            ["cobblemon:block.hearty_grains.break", "cobblemon:block.hearty_grain_bale.step", "cobblemon:block.hearty_grains.place", "cobblemon:block.hearty_grain_bale.hit", "cobblemon:block.hearty_grain_bale.step"]
        };
        let s = &mut *ev.sound;
        (s.volume, s.pitch) = (0.6, 1.1);
        (s.break_sound, s.step, s.place, s.hit, s.fall) = (brk.into(), step.into(), place.into(), hit.into(), fall.into());
    }

    /// getStateForPlacement: waterlogged in a water source.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        Some(Some(crate::blocks::waterlogged(level, ev.state, &ev.fluid)))
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        Some(grains_survive(level, xyz(ev.pos), ev.state))
    }

    /// updateShape: air when it can't survive; a lower half past age 3 that lost its upper half drops back to age 3.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        if prop(level, ev.state, "waterlogged").as_deref() == Some("true") {
            level.schedule_fluid_tick(xyz(ev.pos), "minecraft:water", 5); // Fluids.WATER.getTickDelay
        }
        if !grains_survive(level, xyz(ev.pos), ev.state) {
            return level.block_state_id("minecraft:air");
        }
        if !matches!(ev.direction, Direction::Up) || prop(level, ev.state, "half").as_deref() != Some("lower") {
            return None;
        }
        if int_prop(level, ev.state, "age") > AGE_AFTER_HARVEST && level.state_block(ev.neighbour) != Some(GRAINS) {
            return level.state_with_property(ev.state, "age", &AGE_AFTER_HARVEST.to_string());
        }
        None
    }
}

// ---- big root, energy root ----------------------------------------------------------------------------------------

struct Root;

/// Wistensu and gem clusters test the support behind the block, on the face pointing toward it.
pub(super) fn backing_face(level: &dyn LevelHost, state: BlockState, pos: [i32; 3]) -> Option<bool> {
    use mod_api::BlockFace;
    let (offset, face) = match prop(level, state, "facing")?.as_str() {
        "down" => ([0, 1, 0], BlockFace::Down),
        "up" => ([0, -1, 0], BlockFace::Up),
        "north" => ([0, 0, 1], BlockFace::North),
        "south" => ([0, 0, -1], BlockFace::South),
        "west" => ([1, 0, 0], BlockFace::West),
        "east" => ([-1, 0, 0], BlockFace::East),
        _ => return None,
    };
    level.face_sturdy(add(pos, offset), face, mod_api::SupportType::Full)
}

/// RootBlock.canGoOn checks the lower face. Only spreading also requires roots_spreadable.
fn ceiling_ok(level: &dyn LevelHost, pos: [i32; 3]) -> Option<bool> {
    level.face_sturdy(add(pos, [0, 1, 0]), mod_api::BlockFace::Down, mod_api::SupportType::Full)
}

fn can_spread_to(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    let free = id_at(level, pos).is_some_and(|id| is_air(&id)) || in_tag(level, pos, "minecraft:replaceable");
    free && ceiling_ok(level, pos) == Some(true) && in_tag(level, add(pos, [0, 1, 0]), "cobblemon:roots_spreadable")
}

/// hasReachedSpreadCap: 9 roots in the 9x3x9 around.
fn spread_cap(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    let mut n = 0;
    for x in -4..=4 {
        for y in -1..=1 {
            for z in -4..=4 {
                if in_tag(level, add(pos, [x, y, z]), "cobblemon:roots") {
                    n += 1;
                    if n >= MAX_ROOTS {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// spreadFrom: a random free side gets a big root (25% an energy root).
fn spread(level: &mut dyn LevelWriteHost, pos: [i32; 3]) {
    let mut dirs: Vec<[i32; 3]> = HORIZONTAL.iter().map(|d| d.2).collect();
    while !dirs.is_empty() {
        let d = dirs.remove(rand_i(level, dirs.len() as i32) as usize);
        let adj = add(pos, d);
        if can_spread_to(level, adj) {
            let id = if rand_f(level) < ENERGY_ROOT_CHANCE { "cobblemon:energy_root" } else { "cobblemon:big_root" };
            if let Some(s) = state_id(level, id) {
                level.set_block(adj, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            }
            break;
        }
    }
}

#[mod_api::horizon_part]
impl BlockPart for Root {
    /// randomTick: 50% to spread in darkness (raw light below 11) under the area cap.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        let roll = level.with_random(|r| r.next_double()).unwrap_or(1.0);
        if roll < ROOT_PROPAGATION {
            let dark = super::sky_darken(&super::DARKEN.lock().unwrap(), ev.dimension.key().id());
            if level.raw_brightness(pos, dark) < MAX_ROOT_LIGHT && !spread_cap(level, pos) {
                spread(level, pos);
            }
        }
        Flow::Cancel
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        ceiling_ok(level, xyz(ev.pos))
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        if matches!(ev.direction, Direction::Up) && ceiling_ok(level, xyz(ev.pos)) == Some(false) {
            return level.block_state_id("minecraft:air");
        }
        None
    }

    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        let level = side(level);
        Some(HORIZONTAL.iter().any(|d| can_spread_to(level, add(xyz(ev.pos), d.2))))
    }

    fn is_bonemeal_success(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        spread(level, xyz(ev.pos));
    }

    /// useWithoutItem with shears: a big root becomes hanging roots and drops string; an energy root becomes a
    /// big root and drops an energy root.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let player = host.player(click.player)?;
        let main = host.living(player.entity())?.hand_item(&*host, Hand::Main);
        if item_id(&*host, main.as_ref()) != "minecraft:shears" {
            return None;
        }
        let level = level_of(&*host, &click.dimension)?;
        let energy = host.block_state_string(ev.state)?.starts_with("cobblemon:energy_root");
        let (to, drop) = if energy { ("cobblemon:big_root", "cobblemon:energy_root") } else { ("minecraft:hanging_roots", "minecraft:string") };
        level.play_sound(host, "minecraft:entity.sheep.shear", center(click.pos), SoundSource::Blocks, 1.0, 1.0);
        if let Some(s) = host.block_state_id(to) {
            let _ = level.set_block(host, click.pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
        if let Some(stack) = item(&*host, drop) {
            let _ = level.pop_resource(host, click.pos, stack);
        }
        if let Some(l) = host.living(player.entity()) {
            let _ = l.hurt_and_break(host, EquipmentSlot::MainHand, 1);
        }
        Some(InteractionResult::Success)
    }
}

// ---- saccharine leaves and logs -----------------------------------------------------------------------------------

const LEAVES: &str = "cobblemon:saccharine_leaves";

struct Leaves;

#[mod_api::horizon_part]
impl BlockPart for Leaves {
    /// randomTick: honey drips down (50%) to the first leaves below within 10 blocks that aren't full; the leaves'
    /// own tick (decay) runs after.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        let pos = xyz(ev.pos);
        let age = int_prop(level, ev.state, "age");
        if age > 0 && rand_i(level, 2) == 0 {
            for i in 1..=10 {
                let below = add(pos, [0, -i, 0]);
                let Some(s) = level.block_state(below) else { break };
                let id = level.state_block(s).unwrap_or_default().to_owned();
                if is_air(&id) {
                    continue;
                }
                if id == LEAVES {
                    let below_age = int_prop(level, s, "age");
                    if below_age < 2 {
                        level.set_block_property(pos, "age", &(age - 1).to_string(), 2);
                        level.set_block_property(below, "age", &(below_age + 1).to_string(), 2);
                    }
                }
                break;
            }
        }
        Flow::Continue
    }

    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        let level = side(level);
        Some(int_prop(level, ev.state, "age") < 2 && prop(level, ev.state, "waterlogged").as_deref() != Some("true"))
    }

    fn is_bonemeal_success(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        let age = (int_prop(level, ev.state, "age") + 1).min(2);
        level.set_block_property(xyz(ev.pos), "age", &age.to_string(), 2);
    }

    /// useItemOn: a glass bottle takes the honey of full leaves; a honey bottle fills them.
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        if sprop(&*host, ev.state, "waterlogged").as_deref() == Some("true") {
            return None;
        }
        let stack = click.stack?.clone();
        let id = item_id(&*host, Some(&stack));
        let age: i32 = sprop(&*host, ev.state, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
        let player = host.player(click.player)?;
        let level = level_of(&*host, &click.dimension)?;
        let (sound, new_age) = if id == "minecraft:glass_bottle" && age == 2 {
            let emptied = consume(host, player, click.hand, &stack);
            give_back(host, player, click.hand, emptied, "minecraft:honey_bottle");
            ("minecraft:item.bottle.fill", "0")
        } else if id == "minecraft:honey_bottle" && age < 2 {
            if player.is_creative(&*host) != Some(true) {
                let emptied = consume(host, player, click.hand, &stack);
                give_back(host, player, click.hand, emptied, "minecraft:glass_bottle");
            }
            ("minecraft:block.honey_block.place", "2")
        } else {
            return None;
        };
        level.play_sound(host, sound, center(click.pos), SoundSource::Blocks, 1.0, 1.0);
        if let Some(s) = swith(&*host, ev.state, "age", new_age) {
            let _ = level.set_block(host, click.pos, s, BlockUpdateFlags::CLIENTS);
        }
        Some(InteractionResult::Success)
    }
}

/// SaccharineLogBlock.changeLogType: the new log, and the bottle goes back as an empty one.
fn change_log(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, player: PlayerRef, hand: Hand, stack: &ItemStack) {
    let _ = level.set_block(host, pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    if player.has_infinite_materials(&*host) != Some(true) {
        consume(host, player, hand, stack);
        if let Some(b) = item(&*host, "minecraft:glass_bottle") {
            let _ = player.give_stack(host, b);
        }
    }
}

fn face_name(face: [i32; 3]) -> Option<&'static str> {
    HORIZONTAL.iter().find(|d| d.2 == face).map(|d| d.1)
}

/// SaccharineLogSlatheredBlock.useItemOn on the clicking client: a potion on the honey side throws 40 splash
/// particles at random points of that face (spawnParticlesAtBlockFace).
pub fn splash(host: &mut dyn mod_api::ClientHost, click: &mod_api::BlockClick) {
    let Some(stack) = click.stack else { return };
    let Some(level) = host.level(click.dimension.key().id()) else { return };
    let hit = level.block_state(&*host, click.pos).is_some_and(|s| s.block().id(&*host) == SLATHERED)
        && stack.item().id(&*host) == "minecraft:potion"
        && level.block_property(&*host, click.pos, "facing").as_deref() == face_name(click.hit.face).map(str::to_string).as_deref();
    let Some(key) = crate::fishing::splash_key() else { return };
    if !hit {
        return;
    }
    for _ in 0..40 {
        let at = [0, 1, 2].map(|i| click.pos[i] as f64 + if click.hit.face[i] == 0 { crate::molang::random() } else { (click.hit.face[i] > 0) as u8 as f64 });
        host.add_particle(&mod_api::ParticleOptions::simple(key), at, [0.0; 3]);
    }
}

/// A honey type 0-5 (kotlin.random, not the level's).
fn honey_type() -> u32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (t / 7) % 6
}

struct Log;

#[mod_api::horizon_part]
impl BlockPart for Log {
    /// useItemOn: a honey bottle on the side of an upright log slathers that side (unless water stands there).
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let stack = click.stack?.clone();
        if item_id(&*host, Some(&stack)) != "minecraft:honey_bottle" || sprop(&*host, ev.state, "axis").as_deref() != Some("y") {
            return None;
        }
        let facing = face_name(click.hit.face)?;
        let level = level_of(&*host, &click.dimension)?;
        if level.fluid_state(&*host, add(click.pos, click.hit.face)).is_some_and(|f| f.amount > 3) {
            return None;
        }
        let player = host.player(click.player)?;
        let new = host.block_state_id(&format!("cobblemon:saccharine_log_slathered[facing={facing},honey_type={}]", honey_type()))?;
        change_log(host, level, click.pos, new, player, click.hand, &stack);
        level.play_sound(host, "minecraft:block.honey_block.place", center(click.pos), SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Success)
    }
}

const SLATHERED: &str = "cobblemon:saccharine_log_slathered";

struct Slathered;

/// The slathered log back to a plain upright log.
fn unslathered(level: &dyn LevelHost) -> Option<BlockState> {
    level.block_state_id("cobblemon:saccharine_log[axis=y]")
}

#[mod_api::horizon_part]
impl BlockPart for Slathered {
    /// getStateForPlacement: facing the placer, a random honey type.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let facing = ["north", "east", "south", "west"][(((crate::blocks::placement_yaw(ev.context.source) / 90.0 + 0.5).floor() as i32) & 3) as usize];
        Some(level.block_state_id(&format!("{SLATHERED}[facing={facing},honey_type={}]", honey_type())))
    }

    /// useItemOn: a water bottle on the honey side washes it off (the splash is drawn by `splash` on the client).
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let stack = click.stack?.clone();
        // Upstream compares with PotionContents.createItemStack(POTION, WATER).item, which is any potion.
        if item_id(&*host, Some(&stack)) != "minecraft:potion" || sprop(&*host, ev.state, "facing").as_deref() != face_name(click.hit.face) {
            return None;
        }
        let level = level_of(&*host, &click.dimension)?;
        let player = host.player(click.player)?;
        let new = host.block_state_id("cobblemon:saccharine_log[axis=y]")?;
        level.play_sound(host, "minecraft:entity.generic.swim", center(click.pos), SoundSource::Blocks, 1.0, 1.0);
        change_log(host, level, click.pos, new, player, click.hand, &stack);
        Some(InteractionResult::Success)
    }

    /// Slathered log: wash immediately when fluid reaches the honey face.
    /// The event carries the changed block type but not its position.
    fn neighbor_changed(&self, level: &mut dyn LevelWriteHost, ev: &mut NeighborChangedEvent) {
        let pos = xyz(ev.pos);
        let Some(facing) = prop(level, ev.state, "facing") else { return };
        let Some(d) = HORIZONTAL.iter().find(|d| d.1 == facing) else { return };
        if level.fluid_state(add(pos, d.2)).is_some_and(|f| f.amount > 3) {
            if let Some(s) = unslathered(level) {
                level.play_sound("minecraft:entity.generic.swim", center(pos), 4 /* SoundSource.BLOCKS ordinal */, 1.0, 1.0);
                level.set_block(pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            }
        }
    }
}

// ---- mint leaf litter ---------------------------------------------------------------------------------------------

fn next_litter_amount(amount: i32) -> Option<i32> {
    (1..4).contains(&amount).then(|| amount + 1)
}

#[test]
fn litter_does_not_overflow_or_consume_a_fifth_leaf() {
    assert_eq!(next_litter_amount(1), Some(2));
    assert_eq!(next_litter_amount(3), Some(4));
    assert_eq!(next_litter_amount(4), None);
}

struct Litter;

fn litter_support(level: &dyn LevelHost, pos: [i32; 3]) -> Option<bool> {
    level.face_sturdy(add(pos, [0, -1, 0]), mod_api::BlockFace::Up, mod_api::SupportType::Full)
}

#[mod_api::horizon_part]
impl BlockPart for Litter {
    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        litter_support(level, xyz(ev.pos))
    }

    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        if litter_support(level, xyz(ev.pos)) == Some(false) {
            return level.block_state_id("minecraft:air");
        }
        None
    }

    /// getStateForPlacement: facing the placer.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let facing = ["north", "east", "south", "west"][(((crate::blocks::placement_yaw(ev.context.source) / 90.0 + 0.5).floor() as i32) & 3) as usize];
        Some(level.state_with_property(ev.state, "facing", facing))
    }

    /// canBeReplaced + getStateForPlacement: the same leaf on the litter adds one leaf, up to 4.
    /// shortcut: engine-blocked: use_item_on covers direct clicks, not arbitrary canBeReplaced placement contexts.
    /// MintLitterBlock.canBeReplaced accepts even MAX_AMOUNT, so a normal click on four
    /// tries to place in the same cell. The unchanged state fails instead of placing next door.
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let stack = click.stack?.clone();
        let block = host.block_state_string(ev.state)?;
        let leaf = block.split('[').next()?.strip_suffix("_litter")?.to_owned();
        let player = host.player(click.player)?;
        if item_id(&*host, Some(&stack)) != leaf || player.is_secondary_use_active(&*host) == Some(true) {
            return None;
        }
        let amount: i32 = sprop(&*host, ev.state, "amount").and_then(|a| a.parse().ok()).unwrap_or(1);
        let Some(next) = next_litter_amount(amount) else { return Some(InteractionResult::Fail) };
        let level = level_of(&*host, &click.dimension)?;
        let s = swith(&*host, ev.state, "amount", &next.to_string())?;
        if !matches!(level.set_block(host, click.pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS), Ok(true)) {
            return Some(InteractionResult::Fail);
        }
        consume(host, player, click.hand, &stack);
        level.play_sound(host, "cobblemon:block.mint.place", center(click.pos), SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Success)
    }
}

// ---- flower pots --------------------------------------------------------------------------------------------------

fn pot_for(item: &str) -> Option<&'static str> {
    let item = item.strip_prefix("cobblemon:")?;
    POTS.iter().find(|p| p.1 == item).map(|p| p.0)
}

/// The vanilla flower pot: a Cobblemon plant goes in (FlowerPotBlock.useItemOn with POTTED_BY_CONTENT).
struct Pot;

#[mod_api::horizon_part]
impl BlockPart for Pot {
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let stack = click.stack?.clone();
        let pot = pot_for(&item_id(&*host, Some(&stack)))?;
        let level = level_of(&*host, &click.dimension)?;
        let player = host.player(click.player)?;
        let s = host.block_state_id(&format!("cobblemon:{pot}"))?;
        let _ = level.set_block(host, click.pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        let _ = player.award_stat(host, mod_api::StatType::Custom, "minecraft:pot_flower", 1);
        consume(host, player, click.hand, &stack);
        Some(InteractionResult::Success)
    }
}

/// A potted Cobblemon plant: an empty hand takes the plant back out.
struct Potted;

#[mod_api::horizon_part]
impl BlockPart for Potted {
    /// A plant on a full pot is consumed as a click and does nothing (vanilla's CONSUME).
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        pot_for(&item_id(&*host, ev.click.stack)).map(|_| InteractionResult::Consume)
    }

    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let block = host.block_state_string(ev.state)?;
        let pot = block.split('[').next()?.strip_prefix("cobblemon:")?.to_owned();
        let content = POTS.iter().find(|p| p.0 == pot)?.1;
        let level = level_of(&*host, &click.dimension)?;
        let player = host.player(click.player)?;
        if let Some(stack) = item(&*host, &format!("cobblemon:{content}")) {
            let _ = player.give_stack(host, stack);
        }
        let s = host.block_state_id("minecraft:flower_pot")?;
        let _ = level.set_block(host, click.pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        Some(InteractionResult::Success)
    }
}

// ---- axe stripping ------------------------------------------------------------------------------------------------

struct Strippable;

#[mod_api::horizon_part]
impl BlockPart for Strippable {
    /// AxeItem's STRIPPABLES entries: the stripped block, keeping the axis (the slathered log stands upright).
    fn tool_modified_state(&self, host: &dyn Host, ev: &mut ToolModifiedStateEvent<'_>) -> Flow {
        if !matches!(ev.tool.ability, ToolAbility::AxeStrip) {
            return Flow::Continue;
        }
        let Some(text) = host.block_state_string(ev.state) else { return Flow::Continue };
        let id = text.split('[').next().unwrap_or_default();
        let Some(&(_, to)) = STRIPPED.iter().find(|(from, _)| *from == id) else { return Flow::Continue };
        let axis = text.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix("axis=")).unwrap_or("y");
        if let Some(s) = host.block_state_id(&format!("{to}[axis={axis}]")) {
            *ev.final_state = Some(s);
        }
        Flow::Continue
    }
}

// ---- mulch --------------------------------------------------------------------------------------------------------

/// MulchItem: applies its variant to a Mulchable block (berry bushes, revival herbs).
struct Mulch(usize);

#[mod_api::horizon_part]
impl ItemPart for Mulch {
    fn use_on(&self, host: HostSide<'_>, ev: &mut UseOnEvent<'_>) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else { return None };
        let player = host.player(ev.player)?;
        let level = player.level(&*host)?;
        let state = level.block_state(&*host, ev.pos)?;
        let id = host.block_state_string(state)?;
        let applied = if id.starts_with("cobblemon:revival_herb") {
            revival_mulch(host, level, ev.pos, state, self.0)
        } else if berry::data(id.split('[').next()?.strip_prefix("cobblemon:")?).is_some() {
            berry::apply_mulch(host, level, ev.pos, state, self.0)
        } else {
            false
        };
        if !applied {
            return None;
        }
        level.level_event(host, PLANT_GROWTH_EVENT, ev.pos, 0);
        consume(host, player, ev.hand, ev.stack);
        Some(InteractionResult::Success)
    }
}

/// Waterlogged hearty grains states: sound_type gets no host to read the property.
static WET_GRAINS: std::sync::OnceLock<Vec<BlockState>> = std::sync::OnceLock::new();

pub fn cache_wet_grains(host: &dyn mod_api::Host) {
    WET_GRAINS.get_or_init(|| {
        (0..7).flat_map(|a| ["lower", "upper"].map(move |h| (a, h)))
            .filter_map(|(a, h)| host.block_state_id(&format!("cobblemon:hearty_grains[age={a},half={h},waterlogged=true]")))
            .collect()
    });
}
