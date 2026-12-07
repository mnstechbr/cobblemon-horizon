//! The decorative flowers' code. PomohanaFlowerBlock (pink petals), LobailaFlowerBlock (tall flower) and
//! PauvilleaFlowerBlock's facing and survival come from their JSON templates (tools/convert_blocks.py); here are
//! Pauvillea's bone meal (drops a copy of itself) and WistensuFlowerHeadBlock / WistensuFlowerVineBlock, the
//! downward growing vine with its ROOT and FACING (WistensuFlowerBlock.kt) over the weeping vines templates.

use mod_api::{
    BlockPart, BlockPos, BlockState, BlockUpdateFlags, CanSurviveEvent, Direction, Flow, IsBonemealSuccessEvent,
    IsValidBonemealTargetEvent, LevelHost, LevelRandomHost, LevelSide, LevelTicksHost, LevelWriteHost,
    PerformBonemealEvent, RandomSource, RandomTickEvent, Registrar, StateForPlacementEvent, UpdateShapeEvent,
};

use super::crops::{id_at, is_air};
use super::prop;

const HEAD: &str = "cobblemon:wistensu";
const VINE: &str = "cobblemon:wistensu_vine";
pub(crate) const PAUVILLEA: &str = "cobblemon:pauvillea";
/// GrowingPlantHeadBlock.MAX_AGE.
const MAX_AGE: i32 = 25;
/// WistensuFlowerHeadBlock's growPerTickProbability.
const GROW_CHANCE: f64 = 0.1;

pub(crate) fn register(r: &mut dyn Registrar) {
    let k = r.block_key(HEAD);
    r.block_part(k, Wistensu { head: true });
    let k = r.item_key(HEAD);
    r.item_part(k, WistensuItem);
    let k = r.block_key(VINE);
    r.block_part(k, Wistensu { head: false });
    let k = r.block_key(PAUVILLEA);
    r.block_part(k, Pauvillea);
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

fn rel(p: [i32; 3], dy: i32) -> [i32; 3] {
    [p[0], p[1] + dy, p[2]]
}

fn dir(name: &str) -> [i32; 3] {
    match name {
        "down" => [0, -1, 0],
        "up" => [0, 1, 0],
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "west" => [-1, 0, 0],
        _ => [1, 0, 0],
    }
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

fn is_wistensu(id: Option<&str>) -> bool {
    matches!(id, Some(HEAD | VINE))
}

fn wistensu_at(level: &dyn LevelHost, pos: [i32; 3]) -> bool {
    is_wistensu(id_at(level, pos).as_deref())
}

/// copyStateValues: ROOT and FACING of `from` onto `to`.
fn copy_values(level: &dyn LevelHost, to: BlockState, from: BlockState) -> Option<BlockState> {
    let s = level.state_with_property(to, "root", &prop(level, from, "root")?)?;
    level.state_with_property(s, "facing", &prop(level, from, "facing")?)
}

/// getGrowIntoState: AGE cycled, ROOT false, FACING down.
fn grow_into(level: &dyn LevelHost, state: BlockState) -> Option<BlockState> {
    let age: i32 = prop(level, state, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
    let s = level.state_with_property(state, "age", &((age + 1) % (MAX_AGE + 1)).to_string())?;
    let s = level.state_with_property(s, "root", "false")?;
    level.state_with_property(s, "facing", "down")
}

/// wisternCanSurvive: a root needs a solid face behind it, a hanging piece a wistensu above.
/// shortcut: engine-blocked: isFaceSturdy is read as "a block that isn't air or replaceable" (LevelHost has no face support);
/// upgrade when it does.
fn can_survive(level: &dyn LevelHost, state: BlockState, pos: [i32; 3]) -> bool {
    if prop(level, state, "root").as_deref() == Some("true") {
        let f = dir(&prop(level, state, "facing").unwrap_or_default());
        let behind = [pos[0] - f[0], pos[1] - f[1], pos[2] - f[2]];
        let solid = id_at(level, behind).is_some_and(|id| !is_air(&id));
        let replaceable = level.block_state(behind).is_some_and(|s| level.block_in_tag(s.block(), "minecraft:replaceable") == Some(true));
        solid && !replaceable
    } else {
        wistensu_at(level, rel(pos, 1))
    }
}

/// The head of the vine `pos` belongs to (GrowingPlantBodyBlock.getHeadPos): down through vine pieces.
fn head_below(level: &dyn LevelHost, mut pos: [i32; 3]) -> Option<[i32; 3]> {
    for _ in 0..level.height().max(1) {
        match id_at(level, pos).as_deref() {
            Some(VINE) => pos = rel(pos, -1),
            Some(HEAD) => return Some(pos),
            _ => return None,
        }
    }
    None
}

struct Wistensu {
    head: bool,
}

struct WistensuItem;

#[mod_api::horizon_part]
impl mod_api::ItemPart for WistensuItem {
    /// GrowingPlantBlock.getStateForPlacement: on top of a wistensu head or vine piece the body block goes in
    /// instead, with the placed ROOT and FACING (adjustStateForPlacement).
    fn on_block_placed_by(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::OnBlockPlacedByEvent<'_>) {
        let Some(level) = ev.placer.and_then(|p| p.level(&*host)) else { return };
        let below = level.block_state(&*host, rel(ev.pos, -1)).and_then(|s| host.block_state_string(s)).unwrap_or_default();
        if !(below.starts_with(&format!("{HEAD}[")) || below.starts_with(&format!("{VINE}["))) {
            return;
        }
        let placed = host.block_state_string(ev.state).unwrap_or_default();
        let p = |k: &str| placed.split(|c| c == '[' || c == ',' || c == ']').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_owned();
        let Some(vine) = host.block_state_id(&format!("{VINE}[facing={},root={}]", p("facing"), p("root"))) else { return };
        let _ = level.set_block(host, ev.pos, vine, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

#[mod_api::horizon_part]
impl BlockPart for Wistensu {
    /// GrowingPlantBlock.getStateForPlacement + adjustStateForPlacement: under a wistensu it hangs (FACING down,
    /// not a root), else it roots on the clicked face (a floor click hangs too); a head takes a random age.
    /// Placed above a wistensu it becomes a vine piece in WistensuItem (a Part can only answer its own block's state).
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let pos = xyz(ev.context.pos);
        let (facing, root) = if wistensu_at(level, rel(pos, 1)) {
            ("down", "false")
        } else {
            (match ev.context.face { Direction::Up => "down", f => dir_name(f) }, "true")
        };
        let mut s = level.state_with_property(ev.state, "facing", facing)?;
        s = level.state_with_property(s, "root", root)?;
        if self.head {
            let age = (crate::molang::random() * MAX_AGE as f64) as i32;
            s = level.state_with_property(s, "age", &age.to_string())?;
        }
        Some(Some(s))
    }

    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        Some(can_survive(level, ev.state, xyz(ev.pos)))
    }

    /// wisternUpdateShape, then the head becomes a vine piece once something grows under it and a vine piece
    /// with nothing under it becomes a head again. A piece that can't survive breaks on its next tick (the
    /// template's GrowingPlantBlock.tick).
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let pos = xyz(ev.pos);
        if !can_survive(level, ev.state, pos) {
            level.schedule_block_tick(pos, ev.state.block(), 1);
        }
        let neighbour = is_wistensu(level.state_block(ev.neighbour));
        if matches!(ev.direction, Direction::Up) && neighbour {
            let s = level.state_with_property(ev.state, "root", "false")?;
            return level.state_with_property(s, "facing", "down");
        }
        if matches!(ev.direction, Direction::Down) {
            if self.head && neighbour {
                let vine = level.block_state_id(VINE)?;
                return copy_values(level, vine, ev.state);
            }
            if !self.head && !neighbour {
                let head = level.block_state_id(HEAD)?;
                let age = (crate::molang::random() * MAX_AGE as f64) as i32;
                let head = level.state_with_property(head, "age", &age.to_string())?;
                return copy_values(level, head, ev.state);
            }
        }
        Some(ev.state)
    }

    /// GrowingPlantHeadBlock.randomTick: below age 25, 10% to grow one piece down into air.
    fn random_tick(&self, level: &mut dyn LevelWriteHost, ev: &mut RandomTickEvent) -> Flow {
        if !self.head {
            return Flow::Cancel;
        }
        let pos = xyz(ev.pos);
        let age: i32 = prop(level, ev.state, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
        let roll = level.with_random(|r| r.next_double()).unwrap_or(1.0);
        let below = rel(pos, -1);
        if age < MAX_AGE && roll < GROW_CHANCE && id_at(level, below).is_some_and(|id| is_air(&id)) {
            if let Some(s) = grow_into(level, ev.state) {
                level.set_block(below, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            }
        }
        Flow::Cancel
    }

    /// The head takes bone meal with air under it; a vine piece passes it to its head.
    fn is_valid_bonemeal_target(&self, level: LevelSide<'_>, ev: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        let level = match level {
            LevelSide::Server(l) | LevelSide::Client(l) => l,
        };
        let head = head_below(level, xyz(ev.pos));
        Some(head.is_some_and(|h| id_at(level, rel(h, -1)).is_some_and(|id| is_air(&id))))
    }

    fn is_bonemeal_success(&self, _: &mut dyn LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    /// WistensuFlowerHeadBlock.performBonemeal: grows getBlocksToGrowWhenBonemealed pieces down while there's air.
    fn perform_bonemeal(&self, level: &mut dyn LevelWriteHost, ev: &mut PerformBonemealEvent) {
        let Some(head) = head_below(level, xyz(ev.pos)) else { return };
        let Some(mut state) = level.block_state(head) else { return };
        let n = level.with_random(blocks_to_grow).unwrap_or(0);
        let mut at = rel(head, -1);
        for _ in 0..n {
            if !id_at(level, at).is_some_and(|id| is_air(&id)) {
                break;
            }
            let Some(s) = grow_into(level, state) else { break };
            level.set_block(at, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
            let Some(now) = level.block_state(at) else { break };
            state = now;
            at = rel(at, -1);
        }
    }
}

/// getBlocksToGrowWhenBonemealed: keep rolling while nextDouble() < d, d shrinking by 0.826 each time.
fn blocks_to_grow(r: &mut impl RandomSource) -> i32 {
    let (mut d, mut i) = (1.0, 0);
    while r.next_double() < d {
        d *= 0.826;
        i += 1;
    }
    i
}

struct Pauvillea;

#[mod_api::horizon_part]
impl BlockPart for Pauvillea {
    /// isValidBonemealTarget / isBonemealSuccess: always; the copy it drops is popped by `bonemeal` (lib.rs's
    /// bone meal hook, which has the server host popResource needs).
    fn is_valid_bonemeal_target(&self, _: LevelSide<'_>, _: &mut IsValidBonemealTargetEvent) -> Option<bool> {
        Some(true)
    }

    fn is_bonemeal_success(&self, _: &mut dyn LevelRandomHost, ev: &mut IsBonemealSuccessEvent) {
        ev.success = true;
    }

    fn perform_bonemeal(&self, _: &mut dyn LevelWriteHost, _: &mut PerformBonemealEvent) {}
}

/// PauvilleaFlowerBlock.performBonemeal: popResource(level, pos, ItemStack(this)).
pub(crate) fn bonemeal(host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::BonemealEvent<'_>) {
    if host.block_state_string(ev.state).is_none_or(|s| s.split('[').next() != Some(PAUVILLEA)) {
        return;
    }
    let Some(level) = host.level(&ev.dimension.key().id().to_string()) else { return };
    let Some(key) = mod_api::Identifier::parse(PAUVILLEA).ok().and_then(|i| host.item_key(&i)) else { return };
    let _ = level.pop_resource(host, xyz(ev.pos), mod_api::ItemStack::of(key));
}

#[cfg(test)]
#[test]
fn bonemeal_growth_like_kotlin() {
    let mut r = mod_api::LegacyRandom::new(1);
    let n: Vec<i32> = (0..2000).map(|_| blocks_to_grow(&mut r)).collect();
    assert!(n.iter().all(|&i| i >= 1), "nextDouble() < 1 always grows one");
    let mean = n.iter().sum::<i32>() as f64 / n.len() as f64;
    assert!((2.0..4.5).contains(&mean), "mean {mean}");
}
