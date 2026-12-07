//! PokeSnackBlock's candles on the Poké Cake (CANDLE: a MapColor id, 0 none; LIT) and PokeSnackBlockEntityRenderer's
//! renderCandle. crate::cooking::snack calls in for the eating click, the drop when eaten through and the block
//! entity's draw and client tick; the candle item clicks and the break drop are this module's block part.
use std::sync::OnceLock;

use mod_api::{
    BlockEntityClientTickEvent, BlockEntitySubmitEvent, BlockPart, BlockUpdateFlags, ClientHost, EquipmentSlot, Hand,
    Identifier, InteractionResult, ItemStack, LevelRef, OnDestroyedByPlayerEvent, ParticleKey, ParticleOptions, Registrar,
    ServerHost, SoundSource, UseItemOnEvent, UseWithoutItemEvent,
};

use super::prop_of;
use crate::party::rand;

const CAKE: &str = "cobblemon:poke_cake";
/// PokeSnackBlock.CAKE_HEIGHT.
const CAKE_HEIGHT: f64 = 0.4375;
/// idToCandleBlock: MapColor id → candle colour (MapColor.WOOL is white, COLOR_LIGHT_GREEN lime).
const CANDLES: [(i32, &str); 16] = [
    (3, "white"), (15, "orange"), (16, "magenta"), (17, "light_blue"), (18, "yellow"), (19, "lime"), (20, "pink"),
    (21, "gray"), (22, "light_gray"), (23, "cyan"), (24, "purple"), (25, "blue"), (26, "brown"), (27, "green"),
    (28, "red"), (29, "black"),
];
/// getIdByCandle's fallback for the plain candle: MapColor.SAND.
const PLAIN: i32 = 2;
/// ClientLevel.animateTick's chance that a given block within 16 blocks is picked in a tick (667 picks in a 32³
/// cube, plus 667 in a 64³ one), which is how often vanilla runs a candle's addParticlesAndSound.
const ANIMATE_CHANCE: f32 = 667.0 / 32768.0 + 667.0 / 262144.0;

static PARTICLES: OnceLock<(ParticleKey, ParticleKey)> = OnceLock::new();

pub(crate) fn register(r: &mut dyn Registrar) {
    let _ = PARTICLES.set((r.particle_key("minecraft:small_flame"), r.particle_key("minecraft:smoke")));
    let k = r.block_key(CAKE);
    r.block_part(k, Candles);
}

/// getCandleById: the candle block for a CANDLE value.
fn candle_block(id: i32) -> String {
    match CANDLES.iter().find(|(i, _)| *i == id) {
        Some((_, c)) => format!("minecraft:{c}_candle"),
        None => "minecraft:candle".to_owned(),
    }
}

/// getIdByCandle: the CANDLE value of a candle item, None for anything else.
fn candle_id(item: &str) -> Option<i32> {
    if item == "minecraft:candle" {
        return Some(PLAIN);
    }
    let colour = item.strip_prefix("minecraft:")?.strip_suffix("_candle")?;
    CANDLES.iter().find(|(_, c)| *c == colour).map(|(i, _)| *i)
}

fn candle_of(text: &str) -> i32 {
    prop_of(text, "candle").and_then(|c| c.parse().ok()).unwrap_or(0)
}

fn lit_of(text: &str) -> bool {
    prop_of(text, "lit").as_deref() == Some("true")
}

fn with_props(text: &str, candle: i32, lit: bool) -> String {
    let c = candle_of(text);
    let l = lit_of(text);
    text.replace(&format!("candle={c}"), &format!("candle={candle}")).replace(&format!("lit={l}"), &format!("lit={lit}"))
}

fn set(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], text: &str, candle: i32, lit: bool) {
    if let Some(s) = host.block_state_id(&with_props(text, candle, lit)) {
        let _ = level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

fn stack_of(host: &dyn ServerHost, id: &str) -> Option<ItemStack> {
    Some(ItemStack::of(host.item_key(&Identifier::parse(id).ok()?)?))
}

/// candleHit: the click is above the cake's top.
fn candle_hit(point: [f64; 3], pos: [i32; 3]) -> bool {
    point[1] - pos[1] as f64 > CAKE_HEIGHT
}

fn centre(pos: [i32; 3]) -> [f64; 3] {
    [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5]
}

/// useWithoutItem's candle branch, ahead of eating: a click on the candle takes an unlit one back to a crouching
/// player's empty main hand (and never eats). None: not a candle click, the cake is eaten.
pub(crate) fn use_without_item(host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
    let click = ev.click;
    let text = host.block_state_string(ev.state)?;
    if !text.starts_with(CAKE) || !candle_hit(click.hit.point, click.pos) {
        return None;
    }
    let candle = candle_of(&text);
    let player = host.player(click.player)?;
    let living = host.living(player.entity())?;
    let empty = living.hand_item(&*host, Hand::Main).is_none();
    let crouching = player.entity().is_crouching(&*host) == Some(true);
    if candle > 0 && !lit_of(&text) && empty && crouching {
        let level = host.level(click.dimension.key().id())?;
        if let Some(s) = stack_of(&*host, &candle_block(candle)) {
            let _ = living.set_hand_item(host, Hand::Main, Some(s));
        }
        let pitch = rand(1000) as f32 / 1000.0 * 0.4 + 0.8;
        level.play_sound(host, "minecraft:entity.item.pickup", centre(click.pos), SoundSource::Players, 0.5, pitch);
        set(host, level, click.pos, &text, 0, lit_of(&text));
    }
    Some(InteractionResult::Pass)
}

/// dropCandle: the candle pops out at the cake's top.
pub(crate) fn drop_candle(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) {
    let Some(text) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) else { return };
    let candle = candle_of(&text);
    if !text.starts_with(CAKE) || candle == 0 {
        return;
    }
    if let Some(s) = stack_of(&*host, &candle_block(candle)) {
        let _ = level.spawn_item(host, pos[0] as f64 + 0.5, pos[1] as f64 + CAKE_HEIGHT, pos[2] as f64 + 0.5, s, 10);
    }
}

/// renderCandle: the candle block (LIT as the cake's) standing on the cake.
pub(crate) fn submit(host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
    let Some(text) = host.block_state_string(ev.state) else { return };
    let candle = candle_of(&text);
    if !text.starts_with(CAKE) || candle == 0 {
        return;
    }
    let Some(key) = host.block_key(&candle_block(candle)) else { return };
    let lit = if lit_of(&text) { "true" } else { "false" };
    let d = &mut *ev.draw;
    d.push();
    d.translate([0.0, CAKE_HEIGHT as f32, 0.0]);
    d.block(key, &[("lit", lit)]);
    d.pop();
}

/// animateTick: a lit candle's AbstractCandleBlock.addParticlesAndSound at CANDLE_PARTICLE_POSITION.
pub(crate) fn client_tick(host: &mut dyn ClientHost, ev: &mut BlockEntityClientTickEvent<'_>) {
    let Some(text) = host.block_state_string(ev.state) else { return };
    if !text.starts_with(CAKE) || candle_of(&text) == 0 || !lit_of(&text) {
        return;
    }
    let r = || rand(1 << 16) as f32 / 65536.0;
    if r() >= ANIMATE_CHANCE {
        return;
    }
    let Some(&(flame, smoke)) = PARTICLES.get() else { return };
    let [x, y, z] = ev.pos;
    let at = [x as f64 + 0.5, y as f64 + CAKE_HEIGHT + 0.5, z as f64 + 0.5];
    let f = r();
    if f < 0.3 {
        host.add_particle(&ParticleOptions::simple(smoke), at, [0.0; 3]);
        if f < 0.17 {
            let (volume, pitch) = (1.0 + r(), r() * 0.7 + 0.3);
            let s = mod_api::SoundPlay::at("minecraft:block.candle.ambient", mod_api::SoundSource::Blocks, at).with_volume(volume).with_pitch(pitch);
            host.play_local_sound(&s, 0);
        }
    }
    host.add_particle(&ParticleOptions::simple(flame), at, [0.0; 3]);
}

struct Candles;

#[mod_api::horizon_part]
impl BlockPart for Candles {
    /// useItemOn: a candle item adds a candle; on a candle, flint and steel or a fire charge lights it, an empty hand
    /// puts a lit one out.
    fn use_item_on(&self, host: &mut dyn ServerHost, ev: &mut UseItemOnEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let text = host.block_state_string(ev.state)?;
        if !text.starts_with(CAKE) {
            return None;
        }
        let level = host.level(click.dimension.key().id())?;
        let player = host.player(click.player)?;
        let item = click.stack.map(|s| s.item().id(&*host)).unwrap_or_default();
        let candle = candle_of(&text);
        let lit = lit_of(&text);
        let infinite = player.has_infinite_materials(&*host) == Some(true);
        if let (Some(id), 0) = (candle_id(&item), candle) {
            if !infinite {
                if let (Some(l), Some(s)) = (host.living(player.entity()), click.stack) {
                    let _ = l.set_hand_item(host, click.hand, s.clone().shrink(1));
                }
            }
            level.play_sound(host, "minecraft:block.cake.add_candle", centre(click.pos), SoundSource::Blocks, 1.0, 1.0);
            set(host, level, click.pos, &text, id, lit);
            return Some(InteractionResult::Success);
        }
        if !candle_hit(click.hit.point, click.pos) || candle == 0 {
            return None;
        }
        let flint = item == "minecraft:flint_and_steel";
        if !lit && (flint || item == "minecraft:fire_charge") {
            set(host, level, click.pos, &text, candle, true);
            let pitch = rand(1000) as f32 / 1000.0 * 0.4 + 0.8;
            let sound = if flint { "minecraft:item.flintandsteel.use" } else { "minecraft:item.firecharge.use" };
            level.play_sound(host, sound, centre(click.pos), SoundSource::Blocks, 1.0, pitch);
            if let Some(l) = host.living(player.entity()) {
                if flint {
                    let slot = if click.hand == Hand::Main { EquipmentSlot::MainHand } else { EquipmentSlot::OffHand };
                    let _ = l.hurt_and_break(host, slot, 1);
                } else if !infinite {
                    if let Some(s) = click.stack {
                        let _ = l.set_hand_item(host, click.hand, s.clone().shrink(1));
                    }
                }
            }
            return Some(InteractionResult::Success);
        }
        if click.stack.is_none() && lit {
            // extinguishCandle.
            set(host, level, click.pos, &text, candle, false);
            if let Some(&(_, smoke)) = PARTICLES.get() {
                let at = [click.pos[0] as f64 + 0.5, click.pos[1] as f64 + CAKE_HEIGHT + 0.5, click.pos[2] as f64 + 0.5];
                let _ = level.send_particles(host, &ParticleOptions::simple(smoke), None, at, [0.0; 3], 0.1, 1);
            }
            level.play_sound(host, "minecraft:block.candle.extinguish", centre(click.pos), SoundSource::Blocks, 1.0, 1.0);
            return Some(InteractionResult::Success);
        }
        None
    }

    /// playerWillDestroy → dropCandle, unless creative.
    fn on_destroyed_by_player(&self, host: &mut dyn ServerHost, ev: &mut OnDestroyedByPlayerEvent<'_>) -> Option<bool> {
        let player = host.player(ev.player)?;
        if player.is_creative(&*host) == Some(true) {
            return None;
        }
        let level = player.level(&*host)?;
        drop_candle(host, level, ev.pos);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candle_ids() {
        assert_eq!(candle_id("minecraft:lime_candle"), Some(19));
        assert_eq!(candle_id("minecraft:candle"), Some(PLAIN));
        assert_eq!(candle_block(PLAIN), "minecraft:candle");
        assert_eq!(candle_block(3), "minecraft:white_candle");
        assert_eq!(candle_id("minecraft:candle_cake"), None);
        let t = "cobblemon:poke_cake[bites=0,candle=0,facing=north,lit=false]";
        assert_eq!(with_props(t, 19, true), "cobblemon:poke_cake[bites=0,candle=19,facing=north,lit=true]");
        assert!(candle_hit([0.5, 64.5, 0.5], [0, 64, 0]));
        assert!(!candle_hit([0.5, 64.4375, 0.5], [0, 64, 0]));
    }
}
