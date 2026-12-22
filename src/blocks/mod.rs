//! Work package 7, the block behaviours that had no code: terrain seeds and their flowers (terrain.rs), decorative
//! blocks' placement and use (decor.rs), Cobblemon's block sound types (sounds.rs), the habitat block drawing the
//! block it mimics (habitat.rs) and the Poké Cake's candles (candle.rs). Shapes, states, light and models are in the
//! block files, written by tools/convert_blocks.py.
use mod_api::{BlockPos, BlockState, Compound, Direction, LevelHost, LevelRef, Registrar, ServerHost, Tag};

pub(crate) mod candle;
pub(crate) mod decor;
mod decor_data;
pub(crate) mod habitat;
mod sounds;
mod sounds_data;
pub(crate) mod terrain;

/// Horizon stores sky in the low byte and block light in the next, in sixteenths.
fn pack_light(sky: i32, block: i32) -> u32 {
    ((sky.clamp(0, 15) as u32) << 4) | ((block.clamp(0, 15) as u32) << 12)
}

/// Missing chunks retain the original light. Zero means actual darkness.
pub(crate) fn adjacent_light(host: &dyn mod_api::ClientHost, pos: [i32; 3], face: &str) -> Option<u32> {
    let at = add(pos, offset(face));
    let level = host.local_player()?.entity().level(host)?;
    let sky = level.brightness(host, mod_api::LightLayer::Sky, at)?;
    let block = level.brightness(host, mod_api::LightLayer::Block, at)?;
    Some(pack_light(sky, block))
}

#[test]
fn adjacent_light_preserves_darkness_and_layer_order() {
    assert_eq!(pack_light(0, 0), 0);
    assert_eq!(pack_light(15, 0), 0x00f0);
    assert_eq!(pack_light(0, 11), 0xb000);
    assert_eq!(pack_light(15, 15), crate::FULL_BRIGHT);
    assert_eq!(add([2, 5, -1], offset("up")), [2, 6, -1]);
    assert_eq!(add([2, 5, -1], offset("west")), [1, 5, -1]);
}

pub(crate) fn register(r: &mut dyn Registrar) {
    terrain::register(r);
    decor::register(r);
    sounds::register(r);
    candle::register(r);
    // CobblemonBlocks.init's setFlammable(block, igniteOdds, burnOdds) for the apricorn and saccharine wood.
    for wood in ["apricorn", "saccharine"] {
        let mut odds = vec![(format!("{wood}_leaves"), 30, 60)];
        for b in ["log", "wood"] {
            odds.extend([(format!("{wood}_{b}"), 5, 5), (format!("stripped_{wood}_{b}"), 5, 5)]);
        }
        for b in ["planks", "fence", "fence_gate", "slab", "stairs"] {
            odds.push((format!("{wood}_{b}"), 5, 20));
        }
        if wood == "saccharine" {
            odds.push(("saccharine_log_slathered".into(), 5, 5));
        }
        for (id, ignite, burn) in odds {
            let k = r.block_key(&format!("cobblemon:{id}"));
            r.block_part(k, Flammable(ignite, burn));
        }
    }
}

struct Flammable(i32, i32);

#[mod_api::horizon_part]
impl mod_api::BlockPart for Flammable {
    fn fire_odds(&self, _: &dyn LevelHost, _: &mut mod_api::FireOddsEvent) -> Option<(i32, i32)> {
        Some((self.0, self.1))
    }
}


/// SimpleWaterloggedBlock placement: WATERLOGGED = the fluid at the spot is water (`type == Fluids.WATER`, a source).
/// The blocks' heavy_core template holds the water (getFluidState, updateShape's fluid tick, bucket pickup).
pub(crate) fn waterlogged(level: &dyn LevelHost, state: BlockState, fluid: &mod_api::FluidState) -> BlockState {
    let water = level.block_state_id("minecraft:water").and_then(|w| level.state_fluid_state(w));
    let wet = fluid.source && water.is_some_and(|w| w.fluid == fluid.fluid);
    level.state_with_property(state, "waterlogged", if wet { "true" } else { "false" }).unwrap_or(state)
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

fn add(p: [i32; 3], d: [i32; 3]) -> [i32; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

/// A property of `state`, read from its serialized form (`ns:id[age=3,half=lower]`).
fn prop(level: &dyn LevelHost, state: BlockState, name: &str) -> Option<String> {
    prop_of(&level.state_string(state)?, name)
}

fn prop_of(text: &str, name: &str) -> Option<String> {
    let (_, props) = text.trim_end_matches(']').split_once('[')?;
    props.split(',').find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned))
}

fn id_at(level: &dyn LevelHost, pos: [i32; 3]) -> Option<String> {
    level.block_state(pos).and_then(|s| level.state_block(s).map(str::to_owned))
}

fn is_air(id: &str) -> bool {
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

/// shortcut: approximate the legacy isSolid flag only. Face support is queried separately.
fn solid(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    level.block_state(pos).is_some() && !replaceable(level, pos)
}

/// BlockState.canBeReplaced for a placement: air or #minecraft:replaceable (grass, snow layers, fluids...).
pub(crate) fn replaceable(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    let Some(s) = level.block_state(pos) else { return false };
    level.state_block(s).is_some_and(is_air) || level.block_in_tag(s.block(), "minecraft:replaceable") == Some(true)
}

fn dir_name(d: Direction) -> &'static str {
    match d {
        Direction::North => "north",
        Direction::South => "south",
        Direction::East => "east",
        Direction::West => "west",
        Direction::Up => "up",
        _ => "down",
    }
}

fn opposite(d: &str) -> &'static str {
    match d {
        "north" => "south",
        "south" => "north",
        "east" => "west",
        "west" => "east",
        "up" => "down",
        _ => "up",
    }
}

fn offset(d: &str) -> [i32; 3] {
    match d {
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "east" => [1, 0, 0],
        "west" => [-1, 0, 0],
        "up" => [0, 1, 0],
        _ => [0, -1, 0],
    }
}

/// Horizontal placement direction, including DirectionalPlaceContext's north fallback.
pub(crate) fn placement_yaw(source: mod_api::PlacementSource) -> f32 {
    use mod_api::PlacementSource::*;
    match source {
        Player { yaw, .. } => yaw,
        Directional { direction: Direction::South } => 0.0,
        Directional { direction: Direction::West } => 90.0,
        Directional { direction: Direction::East } => -90.0,
        _ => 180.0,
    }
}

/// DirectionalPlaceContext always looks down first.
pub(crate) fn placement_pitch(source: mod_api::PlacementSource) -> f32 {
    match source {
        mod_api::PlacementSource::Player { pitch, .. } => pitch,
        _ => 90.0,
    }
}

pub(crate) fn screen_slot(position: [f32; 2]) -> Option<mod_api::ScreenSlot> {
    Some(mod_api::ScreenSlot { position, no_item_icon: None })
}

/// Direction.fromYRot(yaw).opposite: the horizontal side facing the placer.
fn facing_placer(yaw: f32) -> &'static str {
    match ((yaw / 90.0 + 0.5).floor() as i32) & 3 {
        0 => "north",
        1 => "east",
        2 => "south",
        _ => "west",
    }
}

/// BlockPlaceContext.getNearestLookingDirections (Direction.orderedByNearest): the six directions by how closely the
/// player looks along them.
fn nearest_looking(source: mod_api::PlacementSource) -> Vec<&'static str> {
    if let mod_api::PlacementSource::Directional { direction } = source {
        return match direction {
            Direction::Up => vec!["down", "up", "north", "east", "south", "west"],
            Direction::North => vec!["down", "north", "east", "west", "up", "south"],
            Direction::South => vec!["down", "south", "east", "west", "up", "north"],
            Direction::West => vec!["down", "west", "south", "up", "north", "east"],
            Direction::East => vec!["down", "east", "south", "up", "north", "west"],
            _ => vec!["down", "north", "east", "south", "west", "up"],
        };
    }
    let (yaw, pitch) = (placement_yaw(source), placement_pitch(source));
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    let look = [-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()];
    let mut dirs: Vec<(&'static str, f32)> = ["north", "south", "east", "west", "up", "down"]
        .into_iter()
        .map(|d| {
            let o = offset(d);
            (d, look[0] * o[0] as f32 + look[1] * o[1] as f32 + look[2] * o[2] as f32)
        })
        .collect();
    dirs.sort_by(|a, b| b.1.total_cmp(&a.1));
    dirs.into_iter().map(|(d, _)| d).collect()
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

/// The level of a block entity during its tick: the one saved in its data ("dim"), else the first level whose block
/// at `pos` is `block` (saved then; the bool says the data changed).
fn be_level(host: &dyn ServerHost, nbt: &mut Compound, pos: [i32; 3], block: &[&str]) -> Option<(LevelRef, bool)> {
    if let Some(level) = str_of(nbt, "dim").and_then(|d| host.level(&d)) {
        return Some((level, false));
    }
    let level = host.levels().list_levels().into_iter().find(|l| {
        l.block_state(host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| {
            let id = s.split('[').next().unwrap_or_default().to_owned();
            block.contains(&id.as_str())
        })
    })?;
    let dim = level.dimension().id(host)?;
    nbt.insert("dim".into(), Tag::String(dim.as_str().into()));
    Some((level, true))
}
