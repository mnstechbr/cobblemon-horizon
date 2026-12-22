//! StackableItemBlock and WallAttachedStackableItemBlock: the placeable medicine and held-item blocks pile up to
//! getMaxAmount of the same item in one block (canBeReplaced + getStateForPlacement's AMOUNT + 1), facing away from
//! the placer (a wall tag faces the clicked side). Shapes per facing and amount are in the block files
//! (tools/gen_stackables.py).
use mod_api::{BlockPart, BlockUpdateFlags, CanSurviveEvent, HostSide, ItemPart, LevelHost, LevelTicksHost, Registrar, StateForPlacementEvent, UseOnEvent};
use mod_api::{BlockPos, BlockState, Direction, HostBlockStates, InteractionResult, SoundSource, UpdateShapeEvent};

use crate::blocks::decor::{air, wall_survives};

use super::stackable_data::STACKABLES;

pub(crate) fn register(r: &mut dyn Registrar) {
    for &(id, _, _) in STACKABLES {
        let block = r.block_key(id);
        r.block_part(block, StackBlock);
        let item = r.item_key(id);
        r.item_part(item, StackItem);
    }
}

fn entry(block: &str) -> Option<(u32, bool)> {
    STACKABLES.iter().find(|(id, _, _)| *id == block).map(|&(_, n, w)| (n, w))
}

/// Direction.fromYRot(yaw).opposite: the side facing the placer.
fn facing_placer(yaw: f32) -> &'static str {
    match ((yaw / 90.0 + 0.5).floor() as i32) & 3 {
        0 => "north",
        1 => "east",
        2 => "south",
        _ => "west",
    }
}

struct StackBlock;

#[mod_api::horizon_part]
impl BlockPart for StackBlock {
    /// getStateForPlacement for a new block (stacking is StackItem's): facing the placer; a wall tag faces the
    /// clicked side, or the placer when clicked on a floor or ceiling, and is only placed where it survives.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let block = level.state_block(ev.state)?.to_owned();
        let (_, wall) = entry(&block)?;
        let facing = match (wall, ev.context.face) {
            (true, Direction::North) => "north",
            (true, Direction::South) => "south",
            (true, Direction::East) => "east",
            (true, Direction::West) => "west",
            _ => facing_placer(crate::blocks::placement_yaw(ev.context.source)),
        };
        let s = level.state_with_property(ev.state, "facing", facing).and_then(|s| level.state_with_property(s, "amount", "1"));
        let s = s.filter(|&s| !wall || wall_survives(level, xyz(ev.context.pos), s));
        Some(s.map(|s| crate::blocks::waterlogged(level, s, &ev.fluid)))
    }

    /// WallAttachedDirectionalBlock.canSurvive: a wall tag needs the wall behind it.
    fn can_survive(&self, level: &dyn LevelHost, ev: &mut CanSurviveEvent) -> Option<bool> {
        let (_, wall) = entry(level.state_block(ev.state)?)?;
        wall.then(|| wall_survives(level, xyz(ev.pos), ev.state))
    }

    /// WallAttachedDirectionalBlock.updateShape: air when the wall behind it changes and it can't survive.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let (_, wall) = entry(level.state_block(ev.state)?)?;
        let facing = level.state_string(ev.state).and_then(|s| s.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix("facing=").map(String::from)))?;
        let behind = match facing.as_str() { "north" => Direction::South, "south" => Direction::North, "east" => Direction::West, _ => Direction::East };
        (wall && ev.direction == behind && !wall_survives(level, xyz(ev.pos), ev.state)).then(|| air(level)).flatten()
    }
}

fn xyz(BlockPos { x, y, z }: BlockPos) -> [i32; 3] {
    [x, y, z]
}

struct StackItem;

#[mod_api::horizon_part]
impl ItemPart for StackItem {
    /// canBeReplaced + getStateForPlacement: the item used on its own block (not crouching) adds one to AMOUNT, with
    /// BlockItem.place's sound. Both sides answer, so the client doesn't predict a new block beside it.
    fn use_on(&self, mut side: HostSide<'_>, ev: &mut UseOnEvent<'_>) -> Option<InteractionResult> {
        let host: &dyn mod_api::Host = match &side {
            HostSide::Server(h) => &**h,
            HostSide::Client(h) => &**h,
        };
        let player = match &side {
            HostSide::Server(h) => h.player(ev.player),
            HostSide::Client(h) => h.local_player(),
        }?;
        if player.is_secondary_use_active(host) == Some(true) {
            return None;
        }
        let id = ev.stack.item().id(host);
        let (max, _) = entry(&id)?;
        let level = player.level(host)?;
        let state = level.block_state(host, ev.pos)?;
        if host.block_state_string(state).is_none_or(|s| !s.starts_with(&format!("{id}["))) {
            return None;
        }
        let amount: u32 = level.block_property(host, ev.pos, "amount")?.parse().ok()?;
        if amount >= max {
            return None;
        }
        let text = host.block_state_string(state)?.replace(&format!("amount={amount}"), &format!("amount={}", amount + 1));
        let HostSide::Server(host) = &mut side else { return Some(InteractionResult::Success) };
        let host = &mut **host;
        let new = host.block_state_id(&text)?;
        let _ = level.set_block(host, ev.pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        if let Some(st) = host.block_states().sound(new) {
            let at = ev.pos.map(|c| c as f64 + 0.5);
            level.play_sound(host, &st.place, at, SoundSource::Blocks, (st.volume + 1.0) / 2.0, st.pitch * 0.8);
        }
        if player.has_infinite_materials(&*host) != Some(true) {
            if let Some(l) = host.living(player.entity()) {
                let _ = l.set_hand_item(host, ev.hand, ev.stack.clone().shrink(1));
            }
        }
        Some(InteractionResult::Success)
    }
}

/// OrbBlock and MagnetBlock (SixFaceRotationalBlock).
pub const SIX_FACE: &[&str] = &["cobblemon:flame_orb", "cobblemon:toxic_orb", "cobblemon:life_orb", "cobblemon:light_ball", "cobblemon:smoke_ball", "cobblemon:magnet"];

pub(crate) fn register_six_face(r: &mut dyn Registrar) {
    for &id in SIX_FACE {
        let block = r.block_key(id);
        r.block_part(block, SixFace);
    }
}

struct SixFace;

#[mod_api::horizon_part]
impl BlockPart for SixFace {
    /// SixFaceRotationalBlock.getStateForPlacement: by the nearest looking direction, up or down puts it on the
    /// ceiling or floor facing the placer, a side on the wall facing back (orbs and magnets survive anywhere).
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let (yaw, pitch) = (crate::blocks::placement_yaw(ev.context.source).to_radians(), crate::blocks::placement_pitch(ev.context.source).to_radians());
        let look = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
        let (face, facing) = if look[1].abs() >= look[0].abs() && look[1].abs() >= look[2].abs() {
            (if look[1] > 0.0 { "ceiling" } else { "floor" }, facing_placer(crate::blocks::placement_yaw(ev.context.source)))
        } else if look[0].abs() >= look[2].abs() {
            ("wall", if look[0] > 0.0 { "west" } else { "east" })
        } else {
            ("wall", if look[2] > 0.0 { "north" } else { "south" })
        };
        let s = level.state_with_property(ev.state, "face", face).and_then(|s| level.state_with_property(s, "facing", facing));
        Some(s.map(|s| crate::blocks::waterlogged(level, s, &ev.fluid)))
    }
}
