//! The Pokémon brain's species-specific behaviours and sensors:
//! - AlphaLevelMatchingSensor (pokemon_non_party for a wild alpha): the alpha cries and matches its level to the
//!   nearest player's strongest party member.
//! - Item pickup (pokemon_non_party when `config.pickup_items` is not empty: the species' itemInteract.desiredItems,
//!   plus apply_fox_properties' foods): PokemonItemSensor, move_to_item, pickup_item, stop_moving_to_item,
//!   eat_held_item.
//! - pokemon_fox (Vulpix): SweetBerryBushSensor, move_to / harvest / stop_moving_to_sweet_berry_bush.
//! - pokemon_eats_grass (Mareep, Wooloo, Dubwool): eat_grass, which regrows a sheared coat.
//! - panics' flee_nearest_hostile over the VILLAGER_HOSTILES sensor.
//! - pokemon_bee (Combee): the pokemon_pollination activity (FlowerSensor, SacLeavesSensor, path_to_flower,
//!   pollinate_flower, path_to_sacc_leaves, place_honey_in_sacc_leaves) and the has_nectar memory aspect.
//! shortcut: engine-blocked: a bee never uses beehives (BeeHiveSensor, path_to_hive, place_honey_in_hive: addOccupant stores the
//! entity in the hive, which needs a beehive occupant API); wander_around_hive's wander centre is left out with it.
//! shortcut: engine-blocked: no targeted "take" pickup packet for the one item removed from a stack.
use mod_api::{BlockUpdateFlags, EntityRef, GameRuleValue, HostBlockStates, Identifier, ItemStack, LevelRef, RegistryEntry, ServerHost};
use serde_json::Value;

use super::{between, block, center, dist, flag, rand_f, set_walk, Activity, Brain, W};
use crate::party::{self, rand};

static FOOD_PARTICLE: std::sync::OnceLock<mod_api::ParticleKey> = std::sync::OnceLock::new();

pub(crate) fn register_food_particles(r: &mut dyn mod_api::Registrar) {
    let _ = FOOD_PARTICLE.set(r.particle_key("minecraft:item"));
}

impl Mem {
    pub(super) fn feeding(&self) -> bool {
        self.eating.is_some() || self.grass_timer.is_some()
    }
}

/// The extra memories these tasks keep in the brain.
#[derive(Default)]
pub(super) struct Mem {
    /// TargetEntityTaskConfig sets ATTACK_TARGET without setting ANGRY_AT.
    pub(super) prey: Option<u32>,
    /// AlphaLevelMatchingSensor.lastMatchingPlayerId.
    alpha_player: Option<u128>,
    /// NEAREST_VISIBLE_WANTED_ITEM.
    wanted: Option<u32>,
    /// TIME_TRYING_TO_REACH_WANTED_ITEM.
    item_time: Option<u32>,
    /// DISABLE_WALK_TO_WANTED_ITEM's expiry.
    item_disabled: u64,
    /// EatHeldItemTask: running since, and timelastEaten.
    eating: Option<u64>,
    last_eaten: u64,
    /// NEARBY_SWEET_BERRY_BUSH, TIME_TRYING_TO_REACH_BERRY_BUSH, DISABLE_WALK_TO_BERRY_BUSH's expiry.
    bush: Option<[i32; 3]>,
    bush_time: Option<u32>,
    bush_disabled: u64,
    /// HarvestSweetBerryBushTask.startTime while it runs.
    harvest: Option<u32>,
    /// RECENTLY_ATE_GRASS's expiry, and EatGrassTask's timer while it runs.
    ate_grass: u64,
    grass_timer: Option<i32>,
    /// NEAREST_HOSTILE.
    hostile: Option<u32>,
    /// NEARBY_FLOWER, NEARBY_SACC_LEAVES, HAS_NECTAR, PATH_TO_NEARBY_FLOWER_COOLDOWN's expiry.
    flower: Option<[i32; 3]>,
    sacc: Option<[i32; 3]>,
    nectar: bool,
    flower_cooldown: u64,
    /// pollinate_flower / place_honey_in_sacc_leaves while running: end tick, ticks done, hover position.
    pollinate: Option<(u64, u32, Option<[f64; 3]>)>,
    honey: Option<(u64, u32, Option<[f64; 3]>)>,
    /// The has_nectar aspect as last written.
    nectar_shown: Option<bool>,
}

fn applies(b: &Value, behaviour: &str) -> bool {
    b["ab"].as_array().is_some_and(|a| a.iter().any(|x| x == behaviour))
}

pub(super) fn is_fox(b: &Value) -> bool {
    applies(b, "cobblemon:pokemon_fox")
}

pub(super) fn is_bee(b: &Value) -> bool {
    applies(b, "cobblemon:pokemon_bee")
}

pub(super) fn eats_grass(b: &Value) -> bool {
    applies(b, "cobblemon:pokemon_eats_grass")
}

fn mob_griefing(host: &dyn ServerHost, level: LevelRef) -> bool {
    !matches!(level.game_rule(host, "minecraft:mob_griefing"), Ok(Some(GameRuleValue::Bool(false))))
}

/// Level.isNight (the sky darkened: the 13000..23000 stretch of the day).
fn night(host: &dyn ServerHost, level: LevelRef) -> bool {
    (13000..=23000).contains(&level.day_time(host).unwrap_or(0).rem_euclid(24000))
}

fn raining(host: &dyn ServerHost, level: LevelRef) -> bool {
    level.is_raining(host).unwrap_or(false)
}

fn prop(host: &dyn ServerHost, level: LevelRef, p: [i32; 3], key: &str) -> Option<String> {
    let state = level.block_state(host, p)?;
    let meta = host.block_states();
    state.property(&meta, key).ok().flatten().map(str::to_owned)
}

fn stack_of(host: &dyn ServerHost, id: &str, n: u32) -> Option<ItemStack> {
    let key = host.item_key(&Identifier::parse(id).ok()?)?;
    ItemStack::new(key, n.max(1))
}

// ---- alpha ----

/// AlphaLevelMatchingSensor.getTargetLevel's floor: the highest level requirement of the evolution into this species
/// (the lowest over its pre-evolutions' evolutions), 1 for a species nothing evolves into.
fn minimum_evolution_level(species: &str) -> u32 {
    crate::evolution::level_requirement_into(species).unwrap_or(1)
}

fn target_level(strongest: u32, species: &str) -> u32 {
    let raised = match strongest {
        0..=20 => strongest + 4,
        21..=30 => strongest + 8,
        31..=45 => strongest + 12,
        46..=65 => strongest + 16,
        _ => strongest + 20,
    };
    raised.min(100).max(minimum_evolution_level(species))
}

/// AlphaLevelMatchingSensor (every 20 ticks): the nearest of NEAREST_PLAYERS (PlayerSensor: no spectators, within
/// FOLLOW_RANGE, 32 for a Pokémon).
fn alpha_sensor(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain, pos: [f64; 3]) {
    let Some(level) = e.level(&*host) else { return };
    let dim = level.dimension().id(&*host);
    let nearest = host.players().server_players().into_iter().filter_map(|p| {
        let pe = p.entity();
        let same = pe.level(&*host).is_some_and(|l| l.dimension().id(&*host) == dim);
        let d = dist(pe.position(&*host)?, pos);
        (same && d < 32.0 && p.is_spectator(&*host) != Some(true)).then_some((p.uuid(), d))
    }).min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((player, _)) = nearest else {
        brain.x.alpha_player = None;
        return;
    };
    if brain.x.alpha_player != Some(player) {
        brain.x.alpha_player = Some(player);
        crate::render::play_animation(host, e.id(), &["cry"]);
        e.play_sound(host, &format!("cobblemon:pokemon.{}.cry", brain.species), 1.0, 1.0);
        crate::particles::play(host, e.id(), "cobblemon:statup_actor", "middle", 0);
        crate::particles::play(host, e.id(), "cobblemon:statup_actor", "root", 0);
    }
    // applyLevelMatching
    let Some(strongest) = party::load(host, player).iter().map(|m| m.level).max() else { return };
    let Some(mut mon) = party::entity_load(host, e.id()) else { return };
    let target = target_level(strongest, &mon.species);
    if mon.level != target {
        crate::properties::set_level(&mut mon, target);
        party::entity_save(host, e.id(), &mon);
    }
}

// ---- items ----

/// One ObtainableItem: `cond` is an item id, a `#tag`, `@food` (q.item.is_food()) or `*` (true).
struct Pickup {
    cond: String,
    priority: i64,
    fullness: i64,
    ret: Option<String>,
    effect: Option<String>,
}

/// `config.pickup_items`: apply_species_properties' desiredItems, then apply_fox_properties' three.
fn pickup_items(b: &Value) -> Vec<Pickup> {
    let mut out: Vec<Pickup> = b["ii"].as_array().into_iter().flatten().map(|d| Pickup {
        cond: d[0].as_str().unwrap_or("").to_string(),
        priority: d[1].as_i64().unwrap_or(0),
        fullness: d[2].as_i64().unwrap_or(0),
        ret: d[3].as_str().map(String::from),
        effect: d[4].as_str().map(String::from),
    }).collect();
    if is_fox(b) {
        let heal = |n: i32| Some(format!("q.entity.heal({n})"));
        out.push(Pickup { cond: "#minecraft:fox_food".into(), priority: 5, fullness: 2, ret: None, effect: heal(2) });
        out.push(Pickup { cond: "@food".into(), priority: 4, fullness: 1, ret: None, effect: heal(1) });
        out.push(Pickup { cond: "*".into(), priority: 1, fullness: 0, ret: None, effect: None });
    }
    out
}

pub(super) fn picks_up(b: &Value) -> bool {
    !b["ii"].as_array().is_none_or(|a| a.is_empty()) || is_fox(b)
}

fn is_food(host: &dyn ServerHost, id: &str) -> bool {
    Identifier::parse(id).ok().and_then(|i| host.item_key(&i)).and_then(|k| host.item_default_component(k, "minecraft:food")).is_some()
}

/// findMatchingEntry: the first entry the item fits (none for no item).
fn entry<'a>(host: &dyn ServerHost, list: &'a [Pickup], id: &str) -> Option<&'a Pickup> {
    if id.is_empty() || id == "minecraft:air" {
        return None;
    }
    list.iter().find(|p| match p.cond.as_str() {
        "*" => true,
        "@food" => is_food(host, id),
        c => crate::cooking::host_fits(host)(id, c),
    })
}

/// Pokemon.canDropHeldItem (HeldItemDroppableByAI): set by swapHeldItem's aiCanDrop.
fn can_drop(p: &party::Pokemon) -> bool {
    p.can_drop_held_item()
}

/// swapHeldItem(ItemStack(id)) with aiCanDrop.
fn swap_held(p: &mut party::Pokemon, id: &str) {
    p.set_held_item(id, true);
}

/// PickUpItemTask.dropItem: in front of the Pokémon, a block up, 40 ticks' pickup delay, the fox's spit sound.
fn drop_item(host: &mut dyn ServerHost, e: EntityRef, stack: Option<ItemStack>) {
    let Some(stack) = stack else { return };
    let (Some(level), Some(pos)) = (e.level(&*host), e.position(&*host)) else { return };
    let look = e.view_vector(&*host).unwrap_or([0.0; 3]);
    let _ = level.spawn_item(host, pos[0] + look[0], pos[1] + 1.0, pos[2] + look[2], stack, 40);
    e.play_sound(host, "minecraft:entity.fox.spit", 1.0, 1.0);
}

/// PokemonItemSensor (every 30 ticks).
fn item_sensor(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(level) = e.level(&*host) else { return };
    let Some(mon) = party::entity_load(host, e.id()) else { return };
    if !mob_griefing(&*host, level) || !can_drop(&mon) || brain.x.item_disabled > now {
        return;
    }
    let list = pickup_items(b);
    let held = entry(&*host, &list, &mon.held_item).map_or(0, |p| p.priority);
    if held >= list.iter().map(|p| p.priority).max().unwrap_or(0) {
        return;
    }
    let (w, h) = e.dimensions(&*host).map_or((0.6, 1.0), |d| (d[0], d[1]));
    let lo = [pos[0] - w / 2.0 - 16.0, pos[1] - 8.0, pos[2] - w / 2.0 - 16.0];
    let hi = [pos[0] + w / 2.0 + 16.0, pos[1] + h + 8.0, pos[2] + w / 2.0 + 16.0];
    let living = host.living(e);
    let mut best: Option<(u32, f64)> = None;
    for it in level.entities_in(&*host, lo, hi).unwrap_or_default() {
        let Some(item) = host.item_entity(it) else { continue };
        let Some(stack) = item.stack(&*host) else { continue };
        let id = stack.item().id(&*host);
        let Some(ip) = it.position(&*host) else { continue };
        let d = dist(ip, pos);
        let wanted = entry(&*host, &list, &id).map_or(0, |p| p.priority) > held;
        if wanted && d < 16.0 && living.and_then(|l| l.has_line_of_sight(&*host, it)) == Some(true) && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((it.id(), d));
        }
    }
    brain.x.wanted = best.map(|b| b.0);
}

fn item_alive(host: &dyn ServerHost, id: u32) -> Option<[f64; 3]> {
    host.entity(id).and_then(|e| host.item_entity(e)).and_then(|i| i.stack(host)).and_then(|_| host.entity(id)?.position(host))
}

/// The idle activity's priority 1 item tasks: eat_held_item, pickup_item, stop_moving_to_item, move_to_item.
fn item_tasks(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let list = pickup_items(b);
    let Some(mut mon) = party::entity_load(host, e.id()) else { return };
    // eat_held_item (EatHeldItemTask: 60 ticks a run, 120 between meals)
    let can_eat = |host: &dyn ServerHost, id: &str| !id.is_empty() && (is_food(host, id) || entry(host, &list, id).is_some_and(|p| p.effect.is_some()));
    if let Some(start) = brain.x.eating {
        if mon.held_item.is_empty() || mon.is_full() || now > start + 60 {
            brain.x.eating = None;
        } else if can_eat(&*host, &mon.held_item) {
            let config = entry(&*host, &list, &mon.held_item).map(|p| (p.ret.clone(), p.effect.clone(), p.fullness));
            if brain.x.last_eaten + 60 <= now {
                // finishUsingItem; the configured return item or nothing (the Kotlin compares the id to EMPTY,
                // so a missing returnItem gives air).
                let (ret, effect, full_value) = config.unwrap_or((None, None, 0));
                swap_held(&mut mon, ret.as_deref().unwrap_or(""));
                if let Some(n) = effect.as_deref().and_then(|s| s.trim().strip_prefix("q.entity.heal(")).and_then(|s| s.trim_end_matches([')', ';']).trim().parse::<f32>().ok()) {
                    if let Some(l) = host.living(e) {
                        let _ = l.heal(host, n);
                    }
                }
                brain.x.last_eaten = now;
                if full_value > 0 {
                    mon.feed(full_value as i64); // feedPokemon(fullnessValue, playSound = false)
                }
                let result = mon.held_item.clone();
                if entry(&*host, &list, &result).map_or(0, |p| p.priority) < 0 {
                    let dropped = mon.held_stack(&*host);
                    swap_held(&mut mon, "");
                    drop_item(host, e, dropped);
                }
                party::entity_save(host, e.id(), &mon);
            } else if config.is_some_and(|c| c.2 > 0) && brain.x.last_eaten > 0 && rand_f() < 0.4 {
                e.play_sound(host, "minecraft:entity.generic.eat", 1.0, 1.0);
                e.broadcast_event(host, 45);
                // EatHeldItemTask.spawnFoodParticles uses the held stack's actual model.
                if let (Some(key), Some(level), Some(stack)) = (FOOD_PARTICLE.get(), e.level(&*host), mon.held_stack(&*host)) {
                    let opts = mod_api::ParticleOptions::item_stack(*key, stack);
                    let _ = level.send_particles(host, &opts, None, [pos[0], pos[1] + 0.5, pos[2]], [0.1; 3], 0.05, 5);
                }
            }
        }
    } else if brain.walk.is_none() && brain.x.last_eaten + 120 <= now && !mon.is_full() && can_eat(&*host, &mon.held_item) {
        brain.x.last_eaten = now;
        brain.x.eating = Some(now);
    }
    // pickup_item
    let wanted = brain.x.wanted.and_then(|w| item_alive(&*host, w).map(|p| (w, p)));
    if brain.x.wanted.is_some() && wanted.is_none() {
        brain.x.wanted = None;
    }
    if let (Some((w, ip)), None, None) = (wanted, brain.walk, brain.x.eating) {
        if can_drop(&mon) && dist(ip, pos) <= 1.0 {
            let item = host.entity(w).and_then(|ie| host.item_entity(ie));
            if let Some(stack) = item.and_then(|i| i.stack(&*host)) {
                // entity.take(itemEntity, 1): one of the stack goes into the Pokémon
                match stack.clone().shrink(1) {
                    Some(rest) if rest.count() > 0 => {
                        if let Some(i) = item {
                            let _ = i.set_stack(host, rest);
                        }
                    }
                    _ => {
                        if let Some(ie) = host.entity(w) {
                            let _ = ie.discard(host);
                        }
                    }
                }
                e.play_sound(host, "minecraft:entity.item.pickup", 0.2, 1.0);
                let old = mon.held_stack(&*host);
                mon.hold_stack(&*host, Some(&stack), true);
                party::entity_save(host, e.id(), &mon);
                drop_item(host, e, old);
                brain.x.item_time = None;
                brain.x.wanted = None;
            }
        }
    }
    // stop_moving_to_item (120 ticks, then 15 s without looking)
    if let (Some(_), Some(t)) = (brain.x.wanted, brain.x.item_time) {
        if t > 120 {
            brain.x.wanted = None;
            brain.x.item_time = None;
            brain.x.item_disabled = now + 20 * 15;
        } else {
            brain.x.item_time = Some(t + 1);
        }
    }
    // move_to_item (condition: math.random(0, 1) < 1/10)
    if let (Some((_, ip)), None) = (brain.x.wanted.and_then(|w| item_alive(&*host, w).map(|p| (w, p))), brain.walk) {
        if brain.x.item_disabled <= now && dist(ip, pos) <= 7.0 && rand_f() < 0.1 && can_drop(&mon) {
            brain.x.item_time.get_or_insert(0);
            set_walk(host, e, b, brain, ip, 0.6, 0.0, now);
        }
    }
}

// ---- fox ----

fn ripe_bush(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> bool {
    let id = W { host, level }.id(p);
    match id.as_str() {
        "minecraft:sweet_berry_bush" => prop(host, level, p, "age").and_then(|a| a.parse::<i32>().ok()).unwrap_or(0) >= 2,
        // CaveVines.hasGlowBerries
        "minecraft:cave_vines" | "minecraft:cave_vines_plant" => prop(host, level, p, "berries").as_deref() == Some("true"),
        _ => false,
    }
}

/// SweetBerryBushSensor (every 40 ticks): the nearest ripe bush or glow berries, 10 across and 0 up or down.
fn bush_sensor(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain, pos: [f64; 3], now: u64) {
    if brain.x.bush_disabled > now {
        return;
    }
    let Some(level) = e.level(&*host) else { return };
    let o = block(pos);
    let mut best: Option<([i32; 3], i64)> = None;
    for x in -10..=10 {
        for z in -10..=10 {
            let p = [o[0] + x, o[1], o[2] + z];
            let d = (x * x + z * z) as i64;
            if best.is_none_or(|(_, bd)| d < bd) && ripe_bush(&*host, level, p) {
                best = Some((p, d));
            }
        }
    }
    brain.x.bush = best.map(|b| b.0);
}

/// The idle activity's priority 1 fox tasks: harvest, move_to and stop_moving_to_sweet_berry_bush.
fn fox_tasks(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(level) = e.level(&*host) else { return };
    // harvest_sweet_berry_bush (40 ticks standing in the bush)
    if let Some(t) = brain.x.harvest {
        let bush = brain.x.bush;
        if t > 40 || bush.is_none_or(|p| !ripe_bush(&*host, level, p)) {
            brain.x.harvest = None;
        } else {
            let t = t + 1;
            brain.x.harvest = Some(t);
            if t == 40 && mob_griefing(&*host, level) {
                let p = bush.unwrap();
                harvest(host, e, level, p);
                brain.x.bush_time = None;
                brain.x.bush = None;
            }
        }
    } else if let (None, Some(p)) = (brain.walk, brain.x.bush) {
        if block(pos) == p && ripe_bush(&*host, level, p) {
            brain.x.harvest = Some(0);
        }
    }
    // move_to_sweet_berry_bush (UniformInt 0..10, speed 0.6)
    if let (None, Some(p)) = (brain.walk, brain.x.bush) {
        let d = dist([p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5], pos);
        if d < 11.0 && d >= 0.0 && brain.x.harvest.is_none() && block(pos) != p {
            set_walk(host, e, b, brain, center(p), 0.6, 0.0, now);
            brain.x.bush_time.get_or_insert(0);
        }
    }
    // stop_moving_to_sweet_berry_bush (100 ticks, then 15 s off)
    if let (Some(_), Some(t)) = (brain.x.bush, brain.x.bush_time) {
        if t > 100 {
            brain.x.bush = None;
            brain.x.bush_time = None;
            brain.x.bush_disabled = now + 20 * 15;
        } else {
            brain.x.bush_time = Some(t + 1);
        }
    }
}

/// HarvestSweetBerryBushTask.tick at 40: glow berries picked (CaveVines.use), or the bush back to age 1 with 1-2
/// berries (+1 at age 3), one going into an empty hand.
fn harvest(host: &mut dyn ServerHost, e: EntityRef, level: LevelRef, p: [i32; 3]) {
    let Some(state) = level.block_state(&*host, p) else { return };
    let id = W { host: &*host, level }.id(p);
    let with = |host: &dyn ServerHost, k: &str, v: &str| {
        let meta = host.block_states();
        state.with(&meta, k, v).ok()
    };
    if id.starts_with("minecraft:cave_vines") {
        let Some(new) = with(&*host, "berries", "false") else { return };
        if let Some(s) = stack_of(&*host, "minecraft:glow_berries", 1) {
            let _ = level.pop_resource(host, p, s);
        }
        let _ = level.set_block(host, p, new, BlockUpdateFlags::CLIENTS);
        level.play_sound(host, "minecraft:block.cave_vines.pick_berries", [p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5], mod_api::SoundSource::Blocks, 1.0, 1.0);
        return;
    }
    let age: i32 = prop(&*host, level, p, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
    let Some(new) = with(&*host, "age", "1") else { return };
    let mut j = 1 + rand(2) as i32 + if age == 3 { 1 } else { 0 };
    if let Some(mut mon) = party::entity_load(host, e.id()) {
        if mon.held_item.is_empty() {
            swap_held(&mut mon, "minecraft:sweet_berries");
            party::entity_save(host, e.id(), &mon);
            j -= 1;
        }
    }
    if j > 0 {
        if let Some(s) = stack_of(&*host, "minecraft:sweet_berries", j as u32) {
            let _ = level.pop_resource(host, p, s);
        }
    }
    e.play_sound(host, "minecraft:block.sweet_berry_bush.pick_berries", 1.0, 1.0);
    let _ = level.set_block(host, p, new, BlockUpdateFlags::CLIENTS);
}

// ---- eat grass ----

/// eat_grass (EatGrassTask, eat_grass_chance 1/400, a 400-tick cooldown): only a sheared coat makes it hungry; after
/// 40 ticks the grass under it goes (or the grass block becomes dirt) and the coat grows back (PokemonEntity.ate).
pub(super) fn eat_grass(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(level) = e.level(&*host) else { return };
    let bp = block(pos);
    let below = [bp[0], bp[1] - 1, bp[2]];
    let is_grass = |host: &dyn ServerHost, p: [i32; 3]| W { host, level }.id(p) == "minecraft:grass_block";
    if let Some(t) = brain.x.grass_timer {
        let t = t - 1;
        if t >= 0 {
            brain.x.grass_timer = Some(t);
            return;
        }
        brain.x.grass_timer = None;
        let griefing = mob_griefing(&*host, level);
        let ate = if is_grass(&*host, bp) {
            if griefing {
                let _ = level.destroy_block(host, bp, false, None, false);
            }
            true
        } else if is_grass(&*host, below) {
            if griefing {
                if let Some(state) = host.block_state_id("minecraft:grass_block") {
                    let _ = level.block_break_effect(host, below, state);
                }
                if let Some(dirt) = host.block_state_id("minecraft:dirt") {
                    let _ = level.set_block(host, below, dirt, BlockUpdateFlags::CLIENTS);
                }
            }
            true
        } else {
            false
        };
        if ate {
            brain.x.ate_grass = now + 400;
            // PokemonEntity.ate: the sheared flag off
            if let Some(mut mon) = party::entity_load(host, e.id()) {
                if mon.aspects.iter().any(|a| a == "sheared") {
                    mon.aspects.retain(|a| a != "sheared");
                    party::entity_save(host, e.id(), &mon);
                }
            }
        }
        return;
    }
    if brain.walk.is_some() || brain.x.ate_grass > now || rand_f() > 1.0 / 400.0 {
        return;
    }
    let sheared = party::entity_load(host, e.id()).is_some_and(|m| m.aspects.iter().any(|a| a == "sheared"));
    if sheared && (is_grass(&*host, bp) || is_grass(&*host, below)) {
        e.broadcast_event(host, 10);
        brain.x.grass_timer = Some(40);
        crate::render::play_animation(host, e.id(), &["eat"]);
        brain.cooldown = brain.cooldown.max(now + 40);
        if let Some(m) = host.mob(e) {
            m.stop(host);
        }
    }
}

// ---- flee_nearest_hostile ----

/// VillagerHostilesSensor's hostiles and how close each one has to be.
fn hostile_range(kind: &str) -> Option<f64> {
    Some(match kind {
        "minecraft:drowned" | "minecraft:husk" | "minecraft:vex" | "minecraft:zombie" | "minecraft:zombie_villager" => 8.0,
        "minecraft:evoker" | "minecraft:illusioner" | "minecraft:ravager" => 12.0,
        "minecraft:vindicator" | "minecraft:zoglin" => 10.0,
        "minecraft:pillager" => 15.0,
        _ => return None,
    })
}

/// VillagerHostilesSensor (every 20 ticks): the nearest visible hostile within its range (16 at most).
fn hostile_sensor(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain, pos: [f64; 3]) {
    let Some(level) = e.level(&*host) else { return };
    let living = host.living(e);
    let mut best: Option<(u32, f64)> = None;
    for o in level.entities_in(&*host, [pos[0] - 16.0, pos[1] - 16.0, pos[2] - 16.0], [pos[0] + 16.0, pos[1] + 16.0, pos[2] + 16.0]).unwrap_or_default() {
        let Some(kind) = o.kind(&*host).map(|k| k.id(&*host)) else { continue };
        let (Some(range), Some(op)) = (hostile_range(&kind), o.position(&*host)) else { continue };
        let d = dist(op, pos);
        if d <= range && best.is_none_or(|(_, bd)| d < bd) && living.and_then(|l| l.has_line_of_sight(&*host, o)) == Some(true) {
            best = Some((o.id(), d));
        }
    }
    brain.x.hostile = best.map(|b| b.0);
}

/// flee_nearest_hostile: SetWalkTargetAwayFrom(NEAREST_HOSTILE, 0.5, 9).
pub(super) fn flee_hostile(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], height: i32, now: u64) {
    let Some(from) = brain.x.hostile.and_then(|h| super::alive(&*host, h)).and_then(|h| h.position(&*host)) else { return };
    if brain.walk.is_none() && dist(from, pos) < 9.0 {
        super::walk_away(host, e, b, brain, pos, from, 0.5, height, now);
    }
}

// ---- bee ----

fn is_flower(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> bool {
    if prop(host, level, p, "waterlogged").as_deref() == Some("true") {
        return false;
    }
    let id = W { host, level }.id(p);
    let (Ok(reg), Ok(bid)) = (Identifier::parse("minecraft:block"), Identifier::parse(&id)) else { return false };
    if !host.registry_entry_in_tag(&RegistryEntry::new(reg, bid), "minecraft:flowers").unwrap_or(false) {
        return false;
    }
    id != "minecraft:sunflower" || prop(host, level, p, "half").as_deref() == Some("upper")
}

fn is_sacc_leaves(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> bool {
    W { host, level }.id(p) == "cobblemon:saccharine_leaves"
        && prop(host, level, p, "waterlogged").as_deref() != Some("true")
        && prop(host, level, p, "age").and_then(|a| a.parse::<i32>().ok()).unwrap_or(0) != 2
}

/// The nearest block in the box `ok` accepts (BlockPos.betweenClosedStream, by distSqr to the centre).
fn nearest_block(o: [i32; 3], lo: [i32; 3], hi: [i32; 3], ok: impl Fn([i32; 3]) -> bool) -> Option<[i32; 3]> {
    let mut best: Option<([i32; 3], i64)> = None;
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let p = [o[0] + x, o[1] + y, o[2] + z];
                let d = (x * x + y * y + z * z) as i64;
                if best.is_none_or(|(_, bd)| d < bd) && ok(p) {
                    best = Some((p, d));
                }
            }
        }
    }
    best.map(|b| b.0)
}

/// FlowerSensor and SacLeavesSensor (every 120 ticks).
fn bee_sensors(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain, pos: [f64; 3]) {
    let Some(level) = e.level(&*host) else { return };
    let o = block(pos);
    let c = |p: [i32; 3]| [p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5];
    let keep = brain.x.flower.is_some_and(|f| is_flower(&*host, level, f) && dist(c(f), pos) <= 32.0);
    if !keep {
        brain.x.flower = nearest_block(o, [-5, -2, -5], [5, 2, 5], |p| is_flower(&*host, level, p));
    }
    if let Some(s) = brain.x.sacc {
        if is_sacc_leaves(&*host, level, s) {
            let d = dist(c(s), pos);
            if d <= 30.0 {
                return;
            } else if d > 64.0 {
                brain.x.sacc = None;
            }
        }
    }
    brain.x.sacc = nearest_block(o, [-7, -2, -7], [7, 7, 7], |p| is_sacc_leaves(&*host, level, p));
}

/// The idle activity's priority 0 switch to pollination (pokemon_bee): sacc leaves known (a hive would count too).
pub(super) fn wants_pollination(brain: &Brain) -> bool {
    brain.x.sacc.is_some()
}

/// The hover wiggle over a flower or leaves (`setWantedPosition` of a point a little over the block, 0.35).
fn hover(host: &mut dyn ServerHost, e: EntityRef, target: [i32; 3], pos: [f64; 3], hover: &mut Option<[f64; 3]>) {
    let bottom = [target[0] as f64 + 0.5, target[1] as f64, target[2] as f64 + 0.5];
    let close = hover.is_none_or(|h| dist(h, pos) <= 0.1);
    if close && rand(40) == 0 {
        let r = |s: f64| (rand_f() * 2.0 - 1.0) * s;
        *hover = Some([bottom[0] + r(0.2), bottom[1] + 0.3 + r(1.0 / 7.0), bottom[2] + r(0.2)]);
    }
    if let Some(h) = *hover {
        let v = [h[0] - pos[0], h[1] - pos[1], h[2] - pos[2]];
        let d = dist(h, pos).max(1e-6);
        let step = (0.35f64 * 0.7 * 0.3).min(d);
        e.set_velocity(host, [v[0] / d * step, v[1] / d * step, v[2] / d * step]);
    }
    if let Some(m) = host.mob(e) {
        m.look_at(host, [bottom[0], bottom[1] + 0.5, bottom[2]]);
    }
}

/// The pokemon_pollination activity.
pub(super) fn pollination(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(level) = e.level(&*host) else { return };
    let overworld = level.dimension().id(&*host).as_deref() == Some("minecraft:overworld");
    let dark = night(&*host, level) || raining(&*host, level);
    // 0: back to idle, or to fight
    let x = &brain.x;
    if (!x.nectar && x.flower.is_none()) || (x.nectar && x.sacc.is_none()) || (overworld && dark) {
        brain.x.pollinate = None;
        brain.x.honey = None;
        brain.activity = Activity::Idle;
        return;
    }
    if brain.angry.is_some() {
        brain.activity = Activity::Fight;
        return;
    }
    // 2: pollinate_flower (600-625 ticks; nectar after 400)
    let near = |p: Option<[i32; 3]>, r: f64| p.is_some_and(|p| dist([p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5], pos) <= r);
    if let Some((end, ticks, mut hv)) = brain.x.pollinate {
        if now <= end && !dark && !brain.x.nectar && near(brain.x.flower, 1.0) {
            let ticks = ticks + 1;
            if rand_f() < 0.05 && ticks % 60 == 0 {
                e.play_sound(host, "minecraft:entity.bee.pollinate", 1.0, 1.0);
            }
            hover(host, e, brain.x.flower.unwrap(), pos, &mut hv);
            brain.x.pollinate = Some((end, ticks, hv));
        } else {
            if ticks > 400 {
                brain.x.nectar = true;
            }
            brain.x.pollinate = None;
            brain.x.flower_cooldown = now + 200;
        }
    } else if brain.walk.is_none() && brain.x.flower.is_some() && !dark && !brain.x.nectar && near(brain.x.flower, 1.0) {
        brain.x.pollinate = Some((now + between(600, 625) as u64, 0, None));
    }
    // 2: place_honey_in_sacc_leaves (300-400 ticks; the leaves age after 250)
    if let Some((end, ticks, mut hv)) = brain.x.honey {
        let ok = brain.x.sacc.is_some_and(|s| W { host: &*host, level }.id(s) == "cobblemon:saccharine_leaves");
        if now <= end && !dark && brain.x.nectar && ok && near(brain.x.sacc, 0.6) {
            let ticks = ticks + 1;
            if rand_f() < 0.05 && ticks % 60 == 0 {
                e.play_sound(host, "minecraft:block.beehive.drip", 1.0, 1.0);
            }
            hover(host, e, brain.x.sacc.unwrap(), pos, &mut hv);
            brain.x.honey = Some((end, ticks, hv));
        } else {
            brain.x.honey = None;
            if ticks > 250 {
                if let Some(s) = brain.x.sacc {
                    let age = prop(&*host, level, s, "age").and_then(|a| a.parse::<i32>().ok());
                    if let (Some(age), Some(state)) = (age.filter(|a| *a < 2), level.block_state(&*host, s)) {
                        brain.x.nectar = false;
                        let new = {
                            let meta = host.block_states();
                            state.with(&meta, "age", &(age + 1).to_string()).ok()
                        };
                        if let Some(new) = new {
                            let _ = level.set_block(host, s, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
                        }
                    }
                }
            }
            brain.walk = None;
        }
    } else if brain.walk.is_none() && brain.x.nectar && !dark && near(brain.x.sacc, 0.6) {
        brain.x.honey = Some((now + between(300, 400) as u64, 0, None));
    }
    if brain.x.pollinate.is_some() || brain.x.honey.is_some() {
        return;
    }
    // 3: path_to_flower (0.3), path_to_sacc_leaves (0.35)
    if brain.walk.is_none() && !dark {
        if let (false, Some(f), true) = (brain.x.nectar, brain.x.flower, brain.x.flower_cooldown <= now) {
            let c = [f[0] as f64 + 0.5, f[1] as f64 + 0.5, f[2] as f64 + 0.5];
            if dist(c, pos) > 1.0 {
                set_walk(host, e, b, brain, c, 0.3, 0.0, now);
            }
        } else if let (true, Some(s)) = (brain.x.nectar, brain.x.sacc) {
            set_walk(host, e, b, brain, center(s), 0.35, 0.0, now);
        }
    }
}

// ---- the sensors, from the core activity ----

/// Runs the sensors these behaviours add, each at its own rate.
pub(super) fn sense(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let wild = brain.owner.is_none();
    if wild && brain.alpha && now % 20 == 0 {
        alpha_sensor(host, e, brain, pos);
    }
    if wild && picks_up(b) && now % 30 == 0 {
        item_sensor(host, e, b, brain, pos, now);
    }
    if wild && is_fox(b) && now % 40 == 0 {
        bush_sensor(host, e, brain, pos, now);
    }
    if wild && super::on(b, "cobblemon:panics", flag(b, "fl") && !flag(b, "ds")) && now % 20 == 0 {
        hostile_sensor(host, e, brain, pos);
    }
    if wild && is_bee(b) {
        if now % 120 == 0 {
            bee_sensors(host, e, brain, pos);
        }
        // core 9: memory_aspect has_nectar
        if brain.x.nectar_shown != Some(brain.x.nectar) {
            brain.x.nectar_shown = Some(brain.x.nectar);
            if let Some(mut mon) = party::entity_load(host, e.id()) {
                let has = mon.aspects.iter().any(|a| a == "has_nectar");
                if has != brain.x.nectar {
                    if brain.x.nectar {
                        mon.aspects.push("has_nectar".into());
                    } else {
                        mon.aspects.retain(|a| a != "has_nectar");
                    }
                    party::entity_save(host, e.id(), &mon);
                }
            }
        }
    }
}

/// The idle activity's priority 1-2 tasks of these behaviours (wild Pokémon only). True when the activity changed.
pub(super) fn idle(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) -> bool {
    if brain.owner.is_some() {
        return false;
    }
    if is_bee(b) && wants_pollination(brain) {
        brain.activity = Activity::Pollination;
        return true;
    }
    if picks_up(b) {
        item_tasks(host, e, b, brain, pos, now);
    }
    if is_fox(b) {
        fox_tasks(host, e, b, brain, pos, now);
    }
    if eats_grass(b) {
        eat_grass(host, e, brain, pos, now);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_kotlin_animations_survive_conversion() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/cobblemon/bedrock/pokemon/bundle/posers_0.json");
        let posers: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        for name in ["wooloo", "dubwool"] {
            assert_eq!(posers[format!("posers/kotlin/{name}")]["animations"]["eat"],
                format!("q.bedrock_primary('{name}', 'eat', q.curve('symmetrical_wide'))"));
        }
        for name in ["squirtle", "wartortle", "cufant", "copperajah"] {
            for action in ["physical", "special", "status", "recoil", "cry"] {
                assert!(posers[format!("posers/kotlin/{name}")]["animations"][action].is_string(), "{name}/{action}");
            }
        }
        for name in ["surskit", "masquerain", "combee", "vespiquen", "duskull", "dusclops"] {
            assert!(posers[format!("posers/kotlin/{name}")]["animations"]["cry"].is_string(), "{name}/cry");
        }
    }

    #[test]
    fn alpha_levels() {
        assert_eq!(target_level(10, "notaspecies"), 14);
        assert_eq!(target_level(25, "notaspecies"), 33);
        assert_eq!(target_level(40, "notaspecies"), 52);
        assert_eq!(target_level(50, "notaspecies"), 66);
        assert_eq!(target_level(90, "notaspecies"), 100);
        assert_eq!(hostile_range("minecraft:pillager"), Some(15.0));
        assert_eq!(hostile_range("minecraft:creeper"), None);
        let fox = serde_json::json!({"ii": [["minecraft:glass_bottle", -1, 0, null, null]], "ab": ["cobblemon:pokemon_fox"]});
        let list = pickup_items(&fox);
        assert_eq!(list.iter().map(|p| p.priority).collect::<Vec<_>>(), [-1, 5, 4, 1]);
        assert!(picks_up(&fox) && is_fox(&fox) && !is_bee(&fox));
        assert!(!picks_up(&serde_json::json!({"ii": [], "ab": []})));
    }
}

// ---- hate_entity (zangoose / seviper idle priority 7) ----

fn spawn_look(spawn: [i32; 3], eye_y: f64) -> [f64; 3] {
    [f64::from(spawn[0]) + 0.5, eye_y, f64::from(spawn[2]) + 0.5]
}

pub(super) fn point_to_spawn(host: &mut dyn ServerHost, e: EntityRef, level: LevelRef, y: f64) {
    let (Some(m), Some(eye), Some(spawn)) = (host.mob(e), e.eye_height(&*host), level.respawn_data(&*host)) else { return };
    if m.target(&*host).is_none() {
        m.look_at(host, spawn_look(spawn.pos, y + eye));
    }
}

fn nearest_prey(candidates: impl Iterator<Item = (u32, f64)>, range: f64) -> Option<u32> {
    candidates.filter(|&(_, d)| d <= range).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(id, _)| id)
}

/// Pidgeotto's target_entity. Sample the nearest visible living entities every
/// 20 ticks, but check the current target's condition every tick, even in fight.
pub(super) fn target_magikarp(host: &dyn ServerHost, e: EntityRef, brain: &Brain, pos: [f64; 3], now: u64, range: f64) -> Option<u32> {
    if brain.custom.is_some() || brain.angry.is_some() || !matches!(brain.activity, Activity::Idle | Activity::Fight) {
        return None;
    }
    let level = e.level(host)?;
    let living = host.living(e)?;
    let world = W { host, level };
    let radius = range.min(16.0);
    let candidate = |o: EntityRef| {
        if o.kind(host)?.id(host) != "cobblemon:magikarp" || o.level(host)? != level || o.is_invisible(host) == Some(true) {
            return None;
        }
        let op = o.position(host)?;
        let d = dist(pos, op);
        if d > radius || !world.air(block([op[0], op[1] + 1.0, op[2]])) || !living.has_line_of_sight(host, o)? {
            return None;
        }
        // Keep party, battle and capture entities out of ambient predation.
        let id = o.id();
        super::alive(host, id)?;
        if super::owned(id) || crate::battle::entity_battling(id) || crate::capture::busy(id) {
            return None;
        }
        Some((id, d))
    };
    if brain.activity == Activity::Idle && now % 20 == u64::from(e.id()) % 20 {
        let nearby = level.entities_in(host, pos.map(|x| x - radius), pos.map(|x| x + radius))?;
        nearest_prey(nearby.into_iter().filter_map(candidate), radius)
    } else {
        candidate(host.entity(brain.x.prey?)?).map(|(id, _)| id)
    }
}

#[test]
fn species_idle_targets() {
    assert_eq!(spawn_look([-12, 120, 9], 65.25), [-11.5, 65.25, 9.5]);
    assert_eq!(nearest_prey([(3, 8.0), (8, 2.0), (1, 9.0)].into_iter(), 8.0), Some(8));
    assert_eq!(nearest_prey([(3, 8.0)].into_iter(), 8.0), Some(3));
    assert_eq!(nearest_prey([(3, 8.1)].into_iter(), 8.0), None);
}

/// HateEntityTaskConfig: with doPokemonPredation on, the closest visible living entity (NEAREST_VISIBLE_LIVING_ENTITIES,
/// 16 blocks) whose entityCondition holds for `q.entity`, within its range, angers the Pokémon at the task's chance
/// (config predationChance when the data gives none; 1.0 always fires).
pub(super) fn hate_entity(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(hates) = b.get("he").and_then(Value::as_array) else { return };
    let Some(level) = e.level(&*host) else { return };
    if !crate::gamerules::get(&*host, level, crate::gamerules::DO_POKEMON_PREDATION, true) {
        return;
    }
    let living = host.living(e);
    let mut seen: Vec<(u32, f64)> = vec![];
    for o in level.entities_in(&*host, [pos[0] - 16.0, pos[1] - 16.0, pos[2] - 16.0], [pos[0] + 16.0, pos[1] + 16.0, pos[2] + 16.0]).unwrap_or_default() {
        let (Some(_), Some(op)) = (host.living(o), o.position(&*host)) else { continue };
        let d = dist(op, pos);
        if o.id() != e.id() && d <= 16.0 && living.and_then(|l| l.has_line_of_sight(&*host, o)) == Some(true) {
            seen.push((o.id(), d));
        }
    }
    seen.sort_by(|a, b| a.1.total_cmp(&b.1));
    for h in hates {
        let cond = h[0].as_str().unwrap_or("true");
        let chance = h[1].as_f64().unwrap_or(crate::config::get().predationChance).clamp(0.0, 1.0);
        let range = h[2].as_f64().unwrap_or(24.0);
        let target = seen.iter().find(|(id, _)| {
            let mut env = crate::npc::molang::Env::new();
            let q = if party::entity_pokemon(host, *id).is_some() { crate::npc::molang::Val::Obj(crate::npc::molang::Obj::Pokemon(*id)) } else { crate::npc::molang::Val::Struct(crate::npc::molang::new_struct()) };
            env.queries.insert("entity".into(), q);
            crate::npc::run(host, cond, &mut env).truthy()
        });
        if let Some(&(id, d)) = target {
            if d <= range && (chance == 1.0 || (rand_f() as f32) < chance as f32) {
                brain.angry = Some((id, now + 600));
                return;
            }
        }
    }
}
