//! Gilded chests and what relic coins do with Gimmighoul.
//! - GildedChestBlock's FAKE type (`gimmighoul_chest`): opening or breaking it reveals a Gimmighoul (level 5-30,
//!   facing the chest's way) where the chest was, which battles the player 0.1 s later (a creative player hears
//!   its reveal sound instead).
//! - StashHandler: an owned Gimmighoul given relic coins (or netherite) by hand, or as its held item, adds their
//!   points to its gimmighoul_coins (gimmighoul_netherite) feature, up to the feature's max.
//! The seven real gilded chests (27-slot mod containers) and the shared placement are crate::blocks::decor's.
use std::sync::Mutex;

use mod_api::{
    HostBlockStates,
    BlockPart, EntityInteractEvent, HostSide, InteractionResult, LevelRef, OnDestroyedByPlayerEvent, Registrar,
    ServerHost, SoundSource, SpawnReason, UseWithoutItemEvent,
};

use crate::party::{self, rand, sendout, Pokemon};

const FAKE: &str = "cobblemon:gimmighoul_chest";
/// GildedChestBlock.LEVEL_RANGE (inclusive).
const LEVELS: (u32, u32) = (5, 30);
pub const GIVE_SOUND: &str = "cobblemon:pokemon.gimmighoul.give_item";
const REVEAL_SOUND: &str = "cobblemon:pokemon.gimmighoul.reveal";

/// The integer species features with itemPoints (species_features/gimmighoul_coins.json, gimmighoul_netherite.json)
/// and the species they're assigned to (species_feature_assignments): key, max, item points.
const STASH: &[(&str, i32, &[(&str, i32)])] = &[
    ("gimmighoul_coins", 999, &[("cobblemon:relic_coin", 1), ("cobblemon:relic_coin_pouch", 9), ("cobblemon:relic_coin_sack", 81)]),
    ("gimmighoul_netherite", 256, &[("minecraft:netherite_scrap", 1), ("minecraft:netherite_ingot", 4), ("minecraft:netherite_block", 36)]),
];
const STASH_SPECIES: &str = "gimmighoul";

/// IntSpeciesFeatureProvider.fromString: an integer feature `key`'s value within 0..=max, else None.
pub fn int_feature(key: &str, value: Option<&str>) -> Option<i32> {
    let max = STASH.iter().find(|(k, ..)| *k == key)?.1;
    value?.parse().ok().filter(|n| (0..=max).contains(n))
}

pub fn register(r: &mut dyn Registrar) {
    let key = r.block_key(FAKE);
    r.block_part(key, FakeChest);
}

// ---- StashHandler ---------------------------------------------------------------------------------------------

/// StashHandler.handleItem: true when one of the Pokémon's stash features takes the item.
pub fn stash(p: &mut Pokemon, item: &str) -> bool {
    if p.species != STASH_SPECIES {
        return false;
    }
    let mut took = false;
    for (key, max, points) in STASH {
        if let Some((_, n)) = points.iter().find(|(i, _)| *i == item) {
            let v = p.int_features.entry((*key).to_string()).or_insert(0);
            *v += n;
            if *v > *max {
                *v = *max;
            }
            took = true;
        }
    }
    took
}

/// StashHandler.interactMob (PokemonEntity.mobInteract, not sneaking): the owner hands over one item.
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    let HostSide::Server(host) = side else { return None };
    if !ev.kind.starts_with("cobblemon:") {
        return None;
    }
    let stack = ev.stack?.clone();
    let player = host.players().acting_player()?;
    if player.is_secondary_use_active(&*host) == Some(true) {
        return None;
    }
    let entity = u32::try_from(ev.entity).ok()?;
    let uuid = sendout::owner_of(player.uuid(), entity)?;
    let item = stack.item().id(&*host);
    let mut team = party::load(host, player.uuid());
    let p = team.iter_mut().find(|p| p.uuid == uuid)?;
    if !stash(p, &item) {
        return None;
    }
    party::save(host, player.uuid(), &team);
    // itemStack.shrink(1), creative included.
    if let Some(l) = host.living(player.entity()) {
        let _ = l.set_hand_item(host, ev.hand, stack.shrink(1));
    }
    if let Some(e) = host.entity(entity) {
        e.play_sound(host, GIVE_SOUND, 1.0, 1.0);
    }
    Some(InteractionResult::Success)
}

// ---- the fake gilded chest ------------------------------------------------------------------------------------

/// Revealed Gimmighoul waiting for afterOnServer(0.1 s): player, entity, dimension, chest position, ticks left.
static PENDING: Mutex<Vec<(u128, u32, String, [i32; 3], u32)>> = Mutex::new(Vec::new());

struct FakeChest;

#[mod_api::horizon_part]
impl BlockPart for FakeChest {
    /// useWithoutItem: the fake chest is always a Gimmighoul.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let dim = click.dimension.key().id().to_string();
        let level = host.level(&dim)?;
        reveal(host, level, &dim, click.pos, ev.state, click.player);
        Some(InteractionResult::Success)
    }

    /// playerWillDestroy: breaking it reveals the Gimmighoul too (the block goes with spawnPokemon's removeBlock).
    fn on_destroyed_by_player(&self, host: &mut dyn ServerHost, ev: &mut OnDestroyedByPlayerEvent<'_>) -> Option<bool> {
        let level = host.player(ev.player)?.level(&*host)?;
        let dim = level.dimension().id(&*host)?;
        reveal(host, level, &dim, ev.pos, ev.state, ev.player).then_some(true)
    }
}

/// facingToYaw.
fn yaw(facing: &str) -> f32 {
    match facing {
        "north" => -179.0,
        "west" => 90.0,
        "east" => -90.0,
        _ => 0.0,
    }
}

fn step(facing: &str) -> [f64; 2] {
    match facing {
        "north" => [0.0, -1.0],
        "south" => [0.0, 1.0],
        "west" => [-1.0, 0.0],
        "east" => [1.0, 0.0],
        _ => [0.0, 0.0],
    }
}

/// GildedChestBlock.spawnPokemon.
fn reveal(host: &mut dyn ServerHost, level: LevelRef, dim: &str, pos: [i32; 3], state: mod_api::BlockState, player: u128) -> bool {
    let level_n = LEVELS.0 + rand(LEVELS.1 - LEVELS.0 + 1);
    let Some(mon) = crate::properties::Properties::parse(&format!("gimmighoul lvl={level_n}")).create() else { return false };
    let facing = {
        let meta = host.block_states();
        state.property(&meta, "facing").ok().flatten().unwrap_or("south").to_owned()
    };
    let [sx, sz] = step(&facing);
    let at = [pos[0] as f64 + sx * 0.1 + 0.5, pos[1] as f64, pos[2] as f64 + sz * 0.1 + 0.5];
    let Some(e) = level.spawn_mob(host, &format!("cobblemon:{}", mon.species), at, SpawnReason::MobSummoned) else { return false };
    party::entity_save(host, e.id(), &mon);
    // PokemonEntity.SPAWN_DIRECTION and moveTo's yaw.
    let y = yaw(&facing);
    let _ = e.set_rotation(host, y, 0.0);
    let _ = e.set_head_yaw(host, y);
    let _ = level.remove_block(host, pos, false);
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((player, e.id(), dim.to_string(), pos, 2));
    true
}

/// The 0.1 s later step: a battle with the player still in that level, or the reveal sound for a creative one.
pub fn tick(host: &mut dyn ServerHost) {
    let due: Vec<_> = {
        let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if p.is_empty() {
            return;
        }
        p.iter_mut().for_each(|x| x.4 = x.4.saturating_sub(1));
        let (due, rest): (Vec<_>, Vec<_>) = p.drain(..).partition(|x| x.4 == 0);
        *p = rest;
        due
    };
    for (player, entity, dim, pos, _) in due {
        let Some(p) = host.player(player) else { continue };
        let Some(level) = p.level(&*host) else { continue };
        if level.dimension().id(&*host).as_deref() != Some(dim.as_str()) {
            continue;
        }
        if p.is_creative(&*host) != Some(true) {
            crate::battle::wild::force_battle(host, player, entity);
        } else {
            level.play_sound(host, REVEAL_SOUND, pos.map(|c| c as f64 + 0.5), SoundSource::Neutral, 1.0, 1.0);
        }
    }
}

#[cfg(test)]
#[test]
fn stash_points() {
    let mut p = Pokemon::new("gimmighoul", 10).unwrap();
    assert!(stash(&mut p, "cobblemon:relic_coin_pouch"));
    assert!(stash(&mut p, "minecraft:netherite_ingot"));
    assert_eq!((p.int_features["gimmighoul_coins"], p.int_features["gimmighoul_netherite"]), (9, 4));
    for _ in 0..20 {
        stash(&mut p, "cobblemon:relic_coin_sack");
    }
    assert_eq!(p.int_features["gimmighoul_coins"], 999);
    assert!(!stash(&mut p, "minecraft:stick"));
    let mut b = Pokemon::new("bulbasaur", 10).unwrap();
    assert!(!stash(&mut b, "cobblemon:relic_coin"));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("gilded::PENDING", PENDING.lock().map_or(0, |g| g.len())));
}
