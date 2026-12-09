//! EjectButtonBlock: a button of BlockSetType.IRON (no arrows, stone button clicks) that stays pressed 40 ticks.
//! The block file's template is the stone button, whose signal reads POWERED; the press and its 40 ticks are here,
//! since the template's own press lasts 20.
//! shortcut: engine-blocked: an explosion or wind charge press (ButtonBlock.onExplosionHit) goes through the template and lasts 20
//! ticks; upgrade with a press-duration content property.
use std::sync::Mutex;

use mod_api::{BlockPart, BlockUpdateFlags, InteractionResult, NeighbourUpdate, Registrar, ServerHost, SoundSource, UseWithoutItemEvent};

pub const BLOCK: &str = "cobblemon:eject_button";
const TICKS_TO_STAY_PRESSED: u32 = 40;

/// Pressed buttons: (dimension, position, ticks left).
static PRESSED: Mutex<Vec<(String, [i32; 3], u32)>> = Mutex::new(Vec::new());

pub(crate) fn register(r: &mut dyn Registrar) {
    let b = r.block_key(BLOCK);
    r.block_part(b, EjectButton);
}

/// ButtonBlock.updateNeighbours: the button's block and the one it is attached to.
fn update(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) {
    let Some(level) = host.level(dim) else { return };
    let Some(state) = level.block_state(&*host, pos) else { return };
    let face = level.block_property(&*host, pos, "face").unwrap_or_default();
    let facing = level.block_property(&*host, pos, "facing").unwrap_or_default();
    let [x, y, z] = pos;
    let attached = match (face.as_str(), facing.as_str()) {
        ("floor", _) => [x, y - 1, z],
        ("ceiling", _) => [x, y + 1, z],
        (_, "north") => [x, y, z + 1],
        (_, "south") => [x, y, z - 1],
        (_, "east") => [x - 1, y, z],
        _ => [x + 1, y, z],
    };
    let _ = level.update_neighbors(host, pos, state, NeighbourUpdate::Neighbours);
    let _ = level.update_neighbors(host, attached, state, NeighbourUpdate::Neighbours);
}

fn set_powered(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3], on: bool) -> bool {
    let Some(level) = host.level(dim) else { return false };
    let Some(text) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) else { return false };
    if !text.starts_with(BLOCK) {
        return false;
    }
    let (from, to) = if on { ("powered=false", "powered=true") } else { ("powered=true", "powered=false") };
    let Some(new) = host.block_state_id(&text.replace(from, to)) else { return false };
    let _ = level.set_block(host, pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    let sound = if on { "minecraft:block.stone_button.click_on" } else { "minecraft:block.stone_button.click_off" };
    level.play_sound(host, sound, [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5], SoundSource::Blocks, 1.0, 1.0);
    update(host, dim, pos);
    true
}

struct EjectButton;

#[mod_api::horizon_part]
impl BlockPart for EjectButton {
    /// ButtonBlock.useWithoutItem: a pressed button does nothing; else press, 40 ticks.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let dim = ev.click.dimension.key().id().to_string();
        let pos = ev.click.pos;
        let level = host.level(&dim)?;
        if level.block_property(&*host, pos, "powered").as_deref() == Some("true") {
            return Some(InteractionResult::Consume);
        }
        if set_powered(host, &dim, pos, true) {
            PRESSED.lock().unwrap().push((dim, pos, TICKS_TO_STAY_PRESSED));
        }
        Some(InteractionResult::Success)
    }
}

/// Server tick: buttons whose 40 ticks ran out pop back up.
pub fn tick(host: &mut dyn ServerHost) {
    let due: Vec<(String, [i32; 3])> = {
        let mut g = PRESSED.lock().unwrap();
        g.iter_mut().for_each(|p| p.2 = p.2.saturating_sub(1));
        let due = g.iter().filter(|p| p.2 == 0).map(|p| (p.0.clone(), p.1)).collect();
        g.retain(|p| p.2 > 0);
        due
    };
    for (dim, pos) in due {
        set_powered(host, &dim, pos, false);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::eject_button::PRESSED", PRESSED.lock().map_or(0, |g| g.len())));
}
