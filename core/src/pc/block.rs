//! PCBlock and PastureBlock (the same two-block shape): part=bottom|top, facing the player who placed it; right-click
//! opens the PC (the pasture opens it in pasture mode), and it is drawn `on` while a linked player stands near.
use mod_api::{
    BlockPart, BlockPos, BlockState, BlockUpdateFlags, Direction, InteractionResult, ItemPart, LevelHost, LevelRef,
    LevelTicksHost, OnBlockPlacedByEvent, Registrar, ServerHost, SoundSource, StateForPlacementEvent, UpdateShapeEvent,
    UseWithoutItemEvent,
};

const ID: &str = "cobblemon:pc";
pub(crate) const PASTURE: &str = "cobblemon:pasture";

pub(crate) fn register(r: &mut dyn Registrar) {
    for id in [ID, PASTURE] {
        let (block, item) = (r.block_key(id), r.item_key(id));
        r.block_part(block, PcBlock(id));
        r.item_part(item, PcItem);
    }
}

fn prop(level: &dyn LevelHost, state: BlockState, name: &str) -> Option<String> {
    let text = level.state_string(state)?;
    let (_, props) = text.trim_end_matches(']').split_once('[')?;
    props.split(',').find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned))
}

struct PcBlock(&'static str);

#[mod_api::horizon_part]
impl BlockPart for PcBlock {
    /// getStateForPlacement: the bottom half, facing the placer; refused when the top half has no room.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let BlockPos { x, y, z } = ev.context.pos;
        if !crate::blocks::replaceable(level, [x, y + 1, z]) {
            return Some(None);
        }
        // horizontalDirection: the way the placer looks (the model's screen faces them).
        let facing = match ((crate::blocks::placement_yaw(ev.context.source) / 90.0 + 0.5).floor() as i32) & 3 {
            0 => "south",
            1 => "west",
            2 => "north",
            _ => "east",
        };
        Some(level.block_state_id(&format!("{}[facing={facing},part=bottom,on=false]", self.0)))
    }

    /// updateShape: each half goes when the other one does.
    fn update_shape(&self, level: &mut dyn LevelTicksHost, ev: &mut UpdateShapeEvent) -> Option<BlockState> {
        let part = prop(level, ev.state, "part")?;
        let other = match (part.as_str(), ev.direction) {
            ("top", Direction::Down) | ("bottom", Direction::Up) => ev.neighbour,
            _ => return None,
        };
        if level.state_block(other) == Some(self.0) {
            return None;
        }
        level.block_state_id("minecraft:air")
    }

    /// PastureBlock.onRemove: the pasture's base is checked for onBroken at the next server tick (no world
    /// writes here).
    fn affect_neighbors_after_removal(&self, level: &dyn LevelHost, ev: &mut mod_api::AffectNeighborsAfterRemovalEvent<'_>) {
        if self.0 == PASTURE {
            let BlockPos { x, y, z } = ev.pos;
            let top = prop(level, ev.state, "part").as_deref() == Some("top");
            crate::pasture::broken([x, if top { y - 1 } else { y }, z]);
        }
    }

    /// useWithoutItem: open the PC from its base, with the "on" sound.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let [x, y, z] = click.pos;
        let base = if level.block_property(&*host, click.pos, "part").as_deref() == Some("top") { [x, y - 1, z] } else { click.pos };
        let opened = if self.0 == PASTURE {
            crate::pasture::open(host, click.player, level, base)
        } else {
            super::open(host, click.player, Some((level, base)), None, false)
        };
        if opened {
            let at = [base[0] as f64 + 0.5, base[1] as f64 + 0.5, base[2] as f64 + 0.5];
            level.play_sound(host, "cobblemon:pc.on", at, SoundSource::Blocks, 0.5, 1.0);
        }
        Some(InteractionResult::Success)
    }
}

struct PcItem;

#[mod_api::horizon_part]
impl ItemPart for PcItem {
    /// setPlacedBy: the top half above the placed base.
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, ev: &mut OnBlockPlacedByEvent<'_>) {
        let Some(level) = ev.placer.and_then(|p| p.level(&*host)) else { return };
        let Some(top) = host.block_state_string(ev.state).map(|s| s.replace("part=bottom", "part=top")) else { return };
        let Some(top) = host.block_state_id(&top) else { return };
        let [x, y, z] = ev.pos;
        let _ = level.set_block(host, [x, y + 1, z], top, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

/// True when `pos` is still a PC's bottom half.
pub(super) fn is_base(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    level.block_property(host, pos, "part").as_deref() == Some("bottom")
}

/// PCBlock.ON / PastureBlock.ON on both halves.
pub(super) fn set_on(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], on: bool) {
    for p in [pos, [pos[0], pos[1] + 1, pos[2]]] {
        let Some(state) = level.block_state(&*host, p) else { continue };
        let Some(s) = host.block_state_string(state) else { continue };
        if !s.starts_with(&format!("{ID}[")) && !s.starts_with(&format!("{PASTURE}[")) {
            continue;
        }
        let new = s.replace(if on { "on=false" } else { "on=true" }, if on { "on=true" } else { "on=false" });
        if let Some(state) = host.block_state_id(&new) {
            let _ = level.set_block(host, p, state, BlockUpdateFlags::CLIENTS);
        }
    }
}
