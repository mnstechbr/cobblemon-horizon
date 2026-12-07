//! The Poké Snack (a lure: block/PokeSnackBlock with isLure, PokeSnackBlockEntity) and the Poké Cake (eaten like a
//! cake). The bait effects a lure puts on the Pokémon it brings are crate::spawn::bait's.
use mod_api::{
    BlockEntityPart, BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockPart, BlockUpdateFlags,
    CloneItemStackEvent, Compound, Host, Identifier, InteractionResult, ItemPart, ItemStack, LevelRef,
    OnBlockPlacedByEvent, Registrar, ServerHost, SoundSource, Tag, UseWithoutItemEvent,
};
use serde_json::Value;

use super::{bait_effects_of, BaitEffect, Cooked};
use crate::party::{rand, Pokemon};
use crate::spawn::bait;

const SNACK: &str = "cobblemon:poke_snack";
const CAKE: &str = "cobblemon:poke_cake";
const MAX_BITES: i32 = 8;
const SPAWNS_PER_BITE: i32 = 1;
const RANDOM_TICKS_BETWEEN_SPAWNS: f32 = 2.0;
const CRUMBED: &str = "poke_snack_crumbed";
/// maximumSpawningZoneDistanceFromPlayer.
const PLAYER_RANGE: f64 = 64.0;
/// pokeSnackPokemonPerChunk.
const PER_CHUNK: f64 = 2.0;
/// BestSpawnerConfig.pokeSnackBuckets.

pub(crate) fn register(r: &mut dyn Registrar) {
    let be = r.block_entity_type("cobblemon:poke_snack").blocks(&[SNACK, CAKE]).build();
    if let Err(e) = r.block_entity_part(&be, SnackEntity) {
        eprintln!("[cobblemon] poke snack block entity: {e}");
    }
    for id in [SNACK, CAKE] {
        let block = r.block_key(id);
        r.block_part(block, SnackBlock);
        let item = r.item_key(id);
        r.item_part(item, SnackItem);
    }
}

fn rand_f() -> f64 {
    rand(1 << 24) as f64 / (1u32 << 24) as f64
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

fn int_of(nbt: &Compound, key: &str) -> Option<i32> {
    match nbt.get(&key.into()) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    }
}

/// The lure's bait effects (PokeSnackBlockEntity.getBaitEffects: its BAIT_EFFECTS ids).
fn snack_effects(nbt: &Compound) -> Vec<BaitEffect> {
    let cooked = str_of(nbt, "cooking").and_then(|s| serde_json::from_str::<Value>(&s).ok()).map(|v| Cooked::from_json(&v));
    cooked.map(|c| c.bait.iter().flat_map(|id| bait_effects_of(id)).collect()).unwrap_or_default()
}

/// getRandomTicksBetweenSpawns: 2 random ticks, shortened by one bite_time effect when its chance rolls.
fn ticks_between(effects: &[BaitEffect]) -> f32 {
    (RANDOM_TICKS_BETWEEN_SPAWNS * bait::bite_time(effects) as f32).max(1.0)
}

struct SnackEntity;

#[mod_api::horizon_part]
impl BlockPart for SnackEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for SnackEntity {
    fn block_entity_submit(&self, host: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntitySubmitEvent<'_>) { crate::blocks::candle::submit(host, ev) }
    fn block_entity_client_ticks(&self, _: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) { if ev.block == CAKE { ev.ticks = true } }
    fn block_entity_client_tick(&self, host: &mut dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) { crate::blocks::candle::client_tick(host, ev) }
    /// isRandomlyTicking = isLure.
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == SNACK {
            ev.ticks = true;
        }
    }

    /// randomTick: every few random ticks a spawn near the snack, for a player within range.
    /// shortcut: engine-blocked: a random tick is a 3/4096 chance each tick (randomTickSpeed 3); upgrade to the block's own random
    /// tick once it can reach a server host.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        if rand(4096) >= 3 {
            *ev.reply = BlockEntityTickReply::Unchanged;
            return;
        }
        let pos = ev.pos;
        let nbt = &mut ev.entity.nbt;
        let Some(level) = str_of(nbt, "dim").and_then(|d| host.level(&d)) else { return };
        let effects = snack_effects(nbt);
        let left = int_of(nbt, "ticks_left").map_or_else(|| ticks_between(&effects), |v| v as f32 / 1000.0) - 1.0;
        if left > 0.0 {
            nbt.insert("ticks_left".into(), Tag::Int((left * 1000.0) as i32));
            return;
        }
        nbt.insert("ticks_left".into(), Tag::Int((ticks_between(&effects) * 1000.0) as i32));
        let at = [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5];
        let near = level.online_players(&*host).unwrap_or_default().into_iter().filter_map(|p| {
            let q = p.entity().position(&*host)?;
            let d = ((q[0] - at[0]).powi(2) + (q[1] - at[1]).powi(2) + (q[2] - at[2]).powi(2)).sqrt();
            (d <= PLAYER_RANGE).then_some((d, p))
        });
        let Some((_, player)) = near.min_by(|a, b| a.0.total_cmp(&b.0)) else { return };
        // PokeSnackSpawnerFactory: BucketNormalizingInfluence(tier, 0.2, 1.2) and SpawnBaitInfluence.
        let buckets = bait::normalize(&crate::spawn::best_config::get().snack, bait::tier(&effects), 1.2);
        let spawned = crate::spawn::spawn_in_area(host, level, pos, Some(player.uuid()), &buckets, PER_CHUNK, &|s: &str| bait::weight(&effects, s), &mut |mon: &mut Pokemon| {
            bait::apply(mon, &effects, &mut rand_f);
            mon.aspects.push(CRUMBED.into());
        });
        if spawned.is_some() {
            let amount = int_of(nbt, "spawned").unwrap_or(0) + 1;
            nbt.insert("spawned".into(), Tag::Int(amount));
            eat(host, level, pos, amount / SPAWNS_PER_BITE, None);
        }
    }
}

/// PokeSnackBlock.eat: one more bite, the block gone past the last one, and the eating sound.
fn eat(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], bites: i32, player: Option<[f64; 3]>) {
    if bites > MAX_BITES {
        crate::blocks::candle::drop_candle(host, level, pos);
        let _ = level.remove_block(host, pos, false);
    } else if let Some(state) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) {
        let new: String = match state.split_once("bites=") {
            Some((a, b)) => format!("{a}bites={bites}{}", b.trim_start_matches(|c: char| c.is_ascii_digit())),
            None => state,
        };
        if let Some(s) = host.block_state_id(&new) {
            let _ = level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
    }
    let (at, source) = match player {
        Some(p) => (p, SoundSource::Players),
        None => ([pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5], SoundSource::Neutral),
    };
    level.play_sound(host, "minecraft:entity.generic.eat", at, source, 1.0, 1.0);
}

struct SnackBlock;

#[mod_api::horizon_part]
impl BlockPart for SnackBlock {
    /// useWithoutItem: a Poké Cake is eaten a slice at a time (playerEat: food 2, saturation modifier 0.1).
    /// A click on the cake's candle is crate::blocks::candle's.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        if let Some(r) = crate::blocks::candle::use_without_item(host, ev) { return Some(r); }
        let click = ev.click;
        let state = host.block_state_string(ev.state)?;
        if !state.starts_with(CAKE) {
            return None;
        }
        let level = host.level(click.dimension.key().id())?;
        let player = host.player(click.player)?;
        if player.can_eat(&*host, false) != Some(true) {
            return Some(InteractionResult::Pass);
        }
        player.feed(host, 2, 0.1);
        let bites = level.block_property(&*host, click.pos, "bites").and_then(|b| b.parse::<i32>().ok()).unwrap_or(0);
        let at = player.entity().position(&*host);
        eat(host, level, click.pos, bites + 1, at);
        Some(InteractionResult::Success)
    }

    /// getCloneItemStack: the block's item with its cooking data (toItemStack).
    fn clone_item_stack(&self, host: &dyn Host, ev: &mut CloneItemStackEvent<'_>) -> Option<ItemStack> {
        let level = host.level(ev.dimension.key().id())?;
        let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
        let nbt = host.block_entity(level, pos)?.data(host)?;
        let mut stack = ItemStack::of(host.item_key(&Identifier::parse(ev.block).ok()?)?);
        if let Some(c) = str_of(&nbt, "cooking").and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            Cooked::from_json(&c).put(&mut stack, ev.block);
        }
        Some(stack)
    }
}

struct SnackItem;

#[mod_api::horizon_part]
impl ItemPart for SnackItem {
    /// setPlacedBy → initializeFromItemStack: the stack's colours and ingredients, and for a lure its bait effects;
    /// the placer and the level are kept too.
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, ev: &mut OnBlockPlacedByEvent<'_>) {
        let Some(level) = ev.placer.and_then(|p| p.level(&*host)) else { return };
        let Some(entity) = host.block_entity(level, ev.pos) else { return };
        let lure = ev.stack.item().id(&*host) == SNACK;
        let mut data = Compound::new();
        if let Some(mut c) = Cooked::of(ev.stack) {
            if !lure {
                c.bait.clear();
            }
            data.insert("cooking".into(), Tag::String(c.to_json().to_string().as_str().into()));
        }
        if let Some(dim) = level.dimension().id(&*host) {
            data.insert("dim".into(), Tag::String(dim.as_str().into()));
        }
        if let Some(p) = ev.placer {
            data.insert("placed_by".into(), Tag::String(format!("{:032x}", p.uuid()).as_str().into()));
        }
        let _ = entity.merge_data(host, data);
    }
}

