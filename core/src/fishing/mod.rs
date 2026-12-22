//! Poké Rods (PokerodItem) and their bobber (PokeRodFishingBobberEntity). The rods are vanilla fishing rods
//! (template minecraft:fishing_rod), so the vanilla hook flies, floats and reels; this module runs the Cobblemon
//! bobber's fishing logic on it (tickFishingLogic: wait with lure and bait bite_time, fish trail, bite with the 85%
//! Pokémon roll and the spawn planned by crate::spawn::fishing, hook window from the bucket's weight), its particles
//! and sounds, the catch on reel-in (Pokémon popping out toward the player or the Cobblemon loot table), bait on the
//! rod, the cast_poke_rod/reel_in_pokemon criteria and the tooltip. render.rs draws the bobber (PokeBobberEntityRenderer).
//! shortcut: engine-blocked: the vanilla hook's own countdown still runs beside this one (its bites are cancelled, so it never
//! hooks, but its wait splashes and trail particles still show): FishingHook.catchingFish sends them with
//! ServerLevel.sendParticles and the API has no tick cancel for fishing hooks
//! (entity_tick_pre covers mobs, items, minecarts and boats) and no particle-send hook; upgrade when one exists.
mod data;
pub mod render;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{
    ClientHost, Compound, EquipmentSlot, Flow, Hand, Identifier, ItemKey, ItemStack, LoopContext, LoopSide, ParticleKey,
    ParticleOptions, Registrar, RegistryEntry, ServerHost, SoundSource, SpawnReason, StatType, Tag, Text,
};
use serde_json::Value;

use crate::party::{self, rand};
use crate::cooking::BaitEffect;
use crate::spawn::bait;
use crate::spawn::fishing::{bucket_weight, plan, Plan, Rod};

/// PokeRodFishingBobberEntity.pokemonSpawnChance (% of bites that are a Pokémon).
const POKEMON_CHANCE: u32 = 85;
/// The bait id criteria get for a rod without bait.
const EMPTY_BAIT: &str = "cobblemon:empty_bait";
const TEMPLATE: &str = "cobblemon:pokerod_smithing_template";

struct Keys {
    /// Every rod, bait and bobber ball item and the smithing template with its id (the inventory hook has no host to name an item).
    items: Vec<(ItemKey, String)>,
    splash: ParticleKey,
    bubble: ParticleKey,
    fishing: ParticleKey,
}
static KEYS: OnceLock<Keys> = OnceLock::new();

/// minecraft:splash, for the slathered log's wash (plants/crops.rs).
pub fn splash_key() -> Option<mod_api::ParticleKey> {
    KEYS.get().map(|k| k.splash)
}

/// rod item id -> [bobber ball item id, line colour "#rrggbb"] (PokeRod).
fn rods() -> &'static HashMap<String, [String; 2]> {
    static T: OnceLock<HashMap<String, [String; 2]>> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(data::RODS).unwrap_or_default())
}

/// Every item a spawn_bait_effects file names (what a rod takes as bait); the effects are spawn::bait's.
fn baits() -> &'static HashMap<String, Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(data::BAITS).unwrap_or_default())
}

/// species -> [weight (hectograms), [EV yield hp..spe], [egg groups], [hidden abilities]].
pub(crate) fn species_data(species: &str) -> Option<&'static Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(data::SPECIES).unwrap_or_default()).get(species)
}

pub fn register(r: &mut dyn Registrar) {
    let template = TEMPLATE.to_string();
    let mut ids: Vec<&String> = rods().keys().chain(baits().keys()).chain(rods().values().map(|v| &v[0])).collect();
    ids.push(&template);
    ids.sort();
    ids.dedup();
    let items = ids.into_iter().map(|id| (r.item_key(id), id.clone())).collect();
    let (splash, bubble, fishing) = (r.particle_key("minecraft:splash"), r.particle_key("minecraft:bubble"), r.particle_key("minecraft:fishing"));
    let _ = KEYS.set(Keys { items, splash, bubble, fishing });
    // CobblemonStats.ROD_CASTS and REEL_INS.
    for stat in [ROD_CASTS, REEL_INS] {
        let _ = r.register_custom_stat(stat);
    }
}

const ROD_CASTS: &str = "cobblemon:rod_casts";
const REEL_INS: &str = "cobblemon:reel_ins";

fn award(host: &mut dyn ServerHost, player: u128, stat: &str) {
    if let Some(p) = host.player(player) {
        p.award_stat(host, StatType::Custom, stat, 1);
    }
}

/// Each bait's maxStackSize, read from a host (the stacking hook has none).
static LIMITS: Mutex<Vec<(ItemKey, u32)>> = Mutex::new(Vec::new());

/// Fills LIMITS once, from the server tick or the client tick.
pub fn note_limits(host: &dyn mod_api::Host) {
    let mut l = LIMITS.lock().unwrap_or_else(|e| e.into_inner());
    if l.is_empty() {
        *l = baits().keys().filter_map(|id| key_of(id)).filter_map(|k| Some((k, host.max_stack_size(k)?))).collect();
    }
}

fn max_stack(key: ItemKey) -> u32 {
    LIMITS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|l| l.0 == key).map_or(64, |l| l.1)
}

fn id_of(key: ItemKey) -> Option<&'static str> {
    KEYS.get()?.items.iter().find(|i| i.0 == key).map(|i| i.1.as_str())
}

fn key_of(id: &str) -> Option<ItemKey> {
    KEYS.get()?.items.iter().find(|i| i.1 == id).map(|i| i.0)
}

fn is_rod(s: &ItemStack) -> bool {
    id_of(s.item()).is_some_and(|id| rods().contains_key(id))
}

fn is_bait(s: &ItemStack) -> bool {
    id_of(s.item()).is_some_and(|id| baits().contains_key(id))
}

/// A whole component as raw NBT.
pub(crate) struct Nbt(pub &'static str);
impl mod_api::Component for Nbt {
    type Value = Tag;
    fn id(&self) -> &str {
        self.0
    }
    fn decode(&self, t: &Tag) -> Option<Tag> {
        Some(t.clone())
    }
    fn encode(&self, v: Tag) -> Tag {
        v
    }
}
const CUSTOM_DATA: Nbt = Nbt("minecraft:custom_data");
const ENCHANTMENTS: Nbt = Nbt("minecraft:enchantments");

/// The bait on a rod (CobblemonItemComponents.BAIT): item id and count.
const BAIT: Nbt = Nbt("cobblemon:bait");

fn bait(rod: &ItemStack) -> Option<(String, u32)> {
    decode_bait(rod.components()?.as_nbt())
}

fn native_bait(patch: &Compound) -> Option<&Compound> {
    let Tag::Compound(component) = patch.get(&BAIT.0.into())? else { return None };
    let Tag::Compound(stack) = component.get(&"stack".into())? else { return None };
    Some(stack)
}

fn decode_bait(patch: &Compound) -> Option<(String, u32)> {
    let (id, n) = if patch.contains_key(&BAIT.0.into()) {
        let stack = native_bait(patch)?;
        let count = match stack.get(&"count".into()) {
            Some(Tag::Int(n)) => *n,
            None => 1,
            _ => return None,
        };
        (stack.get(&"id".into())?, count)
    } else {
        let Tag::Compound(c) = patch.get(&"minecraft:custom_data".into())? else { return None };
        let Tag::Int(n) = c.get(&"cobblemon_bait_count".into())? else { return None };
        (c.get(&"cobblemon_bait".into())?, *n)
    };
    let Tag::String(id) = id else { return None };
    (n > 0).then(|| (id.to_string_lossy().to_string(), n as u32))
}

/// The bait's cooking data on the rod (the JSON cooking::Cooked writes), if it had any.
fn bait_cooking(rod: &ItemStack) -> Option<String> {
    let Some(Tag::Compound(c)) = rod.get(&CUSTOM_DATA) else { return None };
    match c.get(&"cobblemon_bait_cooking".into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

const BAIT_PATCH: &str = "cobblemon_bait_components";

fn bait_patch(stack: &ItemStack) -> Compound {
    let mut patch = stack.components().map(|v| v.as_nbt().clone()).unwrap_or_default();
    if let Some(damage) = stack.damage_component() {
        patch.insert("minecraft:damage".into(), Tag::Int(damage as i32));
    }
    patch
}

fn bait_stack(rod: &ItemStack, id: &str, n: u32) -> Option<ItemStack> {
    let mut stack = ItemStack::new(key_of(id)?, n)?;
    if let Some(saved) = native_bait(rod.components()?.as_nbt()) {
        if let Some(tag) = saved.get(&"components".into()) {
            let Tag::Compound(patch) = tag else { return None };
            stack.set_components(patch.clone()).ok()?;
        }
        return Some(stack);
    }
    let Some(Tag::Compound(data)) = rod.get(&CUSTOM_DATA) else { return None };
    if let Some(tag) = data.get(&BAIT_PATCH.into()) {
        let Tag::Compound(patch) = tag else { return None };
        stack.set_components(patch.clone()).ok()?;
    } else if let Some(v) = bait_cooking(rod).and_then(|c| serde_json::from_str::<Value>(&c).ok()) {
        // Rods saved before the component patch was added.
        crate::cooking::Cooked::from_json(&v).put(&mut stack, id);
    }
    Some(stack)
}

// RodBaitComponent.CODEC wraps ItemStack.CODEC in an optional "stack" field.
fn encode_bait(id: &str, n: u32, patch: Compound) -> Tag {
    let mut stack = Compound::new();
    stack.insert("id".into(), Tag::String(id.into()));
    stack.insert("count".into(), Tag::Int(n as i32));
    if !patch.is_empty() {
        stack.insert("components".into(), Tag::Compound(patch));
    }
    let mut value = Compound::new();
    value.insert("stack".into(), Tag::Compound(stack));
    Tag::Compound(value)
}

fn set_bait(rod: &mut ItemStack, bait: Option<(&str, u32, &ItemStack)>) {
    if let Some((id, n, source)) = bait.filter(|(_, n, _)| *n > 0) {
        let _ = rod.set(&BAIT, encode_bait(id, n, bait_patch(source)));
    } else {
        rod.remove(&BAIT);
    }
    if let Some(Tag::Compound(mut c)) = rod.get(&CUSTOM_DATA) {
        for key in ["cobblemon_bait", "cobblemon_bait_count", "cobblemon_bait_cooking", BAIT_PATCH] {
            c.remove(&key.into());
        }
        if c.is_empty() {
            rod.remove(&CUSTOM_DATA);
        } else {
            let _ = rod.set(&CUSTOM_DATA, Tag::Compound(c));
        }
    }
}

#[test]
fn bait_codec_reads_legacy_and_keeps_stack_components() {
    let mut old = Compound::new();
    old.insert("cobblemon_bait".into(), Tag::String("a".into()));
    old.insert("cobblemon_bait_count".into(), Tag::Int(2));
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_data".into(), Tag::Compound(old));
    assert_eq!(decode_bait(&patch), Some(("a".to_owned(), 2)));
    let mut data = Compound::new();
    data.insert("minecraft:custom_name".into(), Tag::String("named".into()));
    patch.insert(BAIT.0.into(), encode_bait("b", 1, data.clone()));
    assert_eq!(decode_bait(&patch), Some(("b".to_owned(), 1)));
    assert_eq!(native_bait(&patch).unwrap().get(&"components".into()), Some(&Tag::Compound(data)));
    patch.insert(BAIT.0.into(), encode_bait("b", 0, Compound::new()));
    assert!(decode_bait(&patch).is_none());
}

/// The rod's level of one enchantment (the component, either flat or under "levels").
pub(crate) fn enchantment(rod: &ItemStack, id: &str) -> i32 {
    let Some(Tag::Compound(c)) = rod.get(&ENCHANTMENTS) else { return 0 };
    let c = match c.get(&"levels".into()) { Some(Tag::Compound(l)) => l.clone(), _ => c };
    match c.get(&id.into()) {
        Some(Tag::Int(v)) => *v,
        Some(Tag::Short(v)) => *v as i32,
        Some(Tag::Byte(v)) => *v as i32,
        _ => 0,
    }
}

/// SpawnBaitEffects.getEffectsFromRodItemStack: the bait stack's effects (its cooked bait_effects, then its item's).
fn effects_of(host: &dyn mod_api::Host, rod: &ItemStack) -> Vec<BaitEffect> {
    let Some((id, n)) = bait(rod) else { return vec![] };
    let cooked = bait_stack(rod, &id, n).as_ref().and_then(crate::cooking::Cooked::of);
    let fits = crate::cooking::host_fits(host);
    bait::of_stack(&fits, &id, cooked.as_ref())
}

/// The player's held rod: the main hand, else the off hand (FishingHook.shouldStopFishing's order).
fn held_rod(host: &dyn ServerHost, player: u128) -> Option<(Hand, ItemStack)> {
    let l = host.player(player).and_then(|p| host.living(p.entity()))?;
    [Hand::Main, Hand::Off].into_iter().find_map(|h| l.hand_item(&*host, h).filter(is_rod).map(|s| (h, s)))
}

/// A read-only forecast for the Pokédex. Never consumes bait or rolls a catch.
pub(crate) fn survey(host: &dyn ServerHost, player: u128, level: mod_api::LevelRef, pos: [f64; 3])
    -> (bool, crate::spawn::fishing::Forecast) {
    let stack = held_rod(host, player).map(|(_, s)| s);
    let effects = stack.as_ref().map(|s| effects_of(host, s)).unwrap_or_default();
    let bait_id = stack.as_ref().and_then(bait).filter(|(_, n)| *n > 0).map(|(id, _)| id);
    let ench = |name| stack.as_ref().map_or(0, |s| enchantment(s, name));
    let rod = Rod {
        id: stack.as_ref().and_then(|s| id_of(s.item())).unwrap_or("cobblemon:poke_rod"),
        bait: bait_id.as_deref(),
        lure: ench("minecraft:lure"),
        tier: bait::tier(&effects) + ench("minecraft:luck_of_the_sea"),
    };
    (stack.is_some(), crate::spawn::fishing::forecast(host, level, pos, &rod, |sp| bait::weight(&effects, sp)))
}

fn set_held(host: &mut dyn ServerHost, player: u128, hand: Hand, stack: Option<ItemStack>) {
    if let Some(l) = host.player(player).and_then(|p| host.living(p.entity())) {
        let _ = l.set_hand_item(host, hand, stack);
    }
}

fn player_sound(host: &mut dyn ServerHost, player: u128, id: &str) {
    if let Some(p) = host.player(player) {
        let _ = p.play_sound(host, id, SoundSource::Players, 1.0, 1.0);
    }
}

/// What the bobber hooked at its bite (PokeRodFishingBobberEntity.typeCaught and plannedSpawnAction).
enum Caught {
    Item,
    /// A Pokémon bite; None where nothing could spawn (no bite on reel-in).
    Pokemon(Option<Plan>),
}

/// One live fishing hook: a vanilla rod's only for drawing, a Poké Rod's with its PokeRodFishingBobberEntity state.
struct Bobber {
    id: u32,
    /// Looked up on the first server tick after it joined.
    seen: bool,
    owner: u128,
    owner_entity: u32,
    /// The Poké Rod's item id (pokeRodId); None for a vanilla fishing rod.
    rod: Option<String>,
    /// The bait on the rod at the cast (bobberBait).
    bait: Option<String>,
    /// state == BOBBING: it has reached water.
    bobbing: bool,
    /// isCast: the landing splash has played.
    cast: bool,
    wait: i32,
    travel: i32,
    hook: i32,
    angle: f32,
    last_ripple: u64,
    caught: Option<Caught>,
}

impl Bobber {
    fn new(id: u32) -> Self {
        Bobber {
            id, seen: false, owner: 0, owner_entity: 0, rod: None, bait: None, bobbing: false, cast: false,
            wait: 0, travel: 0, hook: 0, angle: 0.0, last_ripple: 0, caught: None,
        }
    }
}

#[derive(Default)]
struct State {
    bobbers: Vec<Bobber>,
    /// Server ticks, for the ripple cooldown (the level's game time).
    ticks: u64,
    /// Players whose rod loses one bait next tick (after the reel-in has worn the rod).
    consume: Vec<u128>,
    /// Players whose rod takes this much wear next tick (the catch's `retrieve` result vanilla's reel-in lacks).
    wear: Vec<(u128, i32)>,
    /// Bait attach/detach sounds from the inventory, played on the next server tick.
    sounds: Vec<(u128, &'static str)>,
    /// Players who just cast, with the ticks left to find their hook.
    casting: Vec<(u128, u8)>,
    /// Fished Pokémon that battle their player when the ticks run out: (player, entity, ticks).
    battles: Vec<(u128, u32, u32)>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

/// A float in [0, 1) (RandomSource.nextFloat).
fn rf() -> f32 {
    rand(1 << 24) as f32 / (1u32 << 24) as f32
}

/// Mth.nextInt: a to b, both included.
fn between(a: i32, b: i32) -> i32 {
    if a >= b { a } else { a + rand((b - a + 1) as u32) as i32 }
}

/// Mth.nextFloat: a to b.
fn between_f(a: f32, b: f32) -> f32 {
    a + rf() * (b - a)
}

/// The hook a player's cast threw: entity_join_level never tells fishing hooks, so the cast (player_fish 0, just
/// before FishingRodItem.use adds the hook) marks the player and the next ticks look for their hook around them.
fn find_hook(host: &dyn ServerHost, player: u128, known: &[Bobber]) -> Option<u32> {
    let e = host.player(player)?.entity();
    let (p, level) = (e.position(host)?, e.level(host)?);
    level.entities_in(host, [p[0] - 8.0, p[1] - 8.0, p[2] - 8.0], [p[0] + 8.0, p[1] + 8.0, p[2] + 8.0])?.into_iter()
        .filter(|h| !known.iter().any(|b| b.id == h.id()))
        .find(|h| host.fishing_hook(*h).and_then(|f| f.player_owner(host)).map(|o| o.id()) == Some(e.id()))
        .map(|h| h.id())
}

/// The bobber going away is the reel-in (or the line breaking).
pub fn left(entity: u32) {
    state(|s| {
        if let Some(i) = s.bobbers.iter().position(|b| b.id == entity) {
            let b = s.bobbers.remove(i);
            if b.rod.is_some() {
                s.sounds.push((b.owner, "cobblemon:fishing.rod_reel_in"));
            }
        }
    });
}

/// PokerodItem.use: who cast a new bobber; a Poké Rod's takes the off-hand bait and fires
/// cast_poke_rod with the bait it carries (the cast sound is the client's, fishing/render.rs).
fn cast(host: &mut dyn ServerHost, b: &mut Bobber) {
    let Some(owner) = host.entity(b.id).and_then(|e| host.fishing_hook(e)).and_then(|h| h.player_owner(&*host)) else { return };
    let Some(player) = owner.uuid(host) else { return };
    b.owner = player;
    b.owner_entity = owner.id();
    let Some((hand, mut rod)) = held_rod(host, player) else { return };
    offhand_bait(host, player, hand, &mut rod);
    b.rod = id_of(rod.item()).map(str::to_string);
    b.bait = bait(&rod).map(|x| x.0);
    award(host, player, ROD_CASTS);
    let bait_id = b.bait.clone().unwrap_or_else(|| EMPTY_BAIT.into());
    crate::advancements::fire(host, player, "cobblemon:cast_poke_rod", move |c| cast_matches(c, &bait_id));
}

/// CastPokeRodCriterionCondition.matches: the cast's bait, or any cast for "empty_bait" (the default).
fn cast_matches(c: &Value, bait: &str) -> bool {
    let want = c["baitId"].as_str().filter(|s| !s.is_empty()).unwrap_or("empty_bait");
    want == "empty_bait" || full_id(want) == bait
}

/// ReelInPokemonCriterionCondition.matches: species and bait, "any" (and "empty_bait" for the bait) matching all.
fn reel_matches(c: &Value, species: &str, bait: &str) -> bool {
    let sp = c["species"].as_str().unwrap_or("any");
    let b = c["baitId"].as_str().unwrap_or("any");
    (sp == "any" || full_id(sp) == species) && (b == "any" || b == "empty_bait" || full_id(b) == bait)
}

/// asIdentifierDefaultingNamespace.
fn full_id(id: &str) -> String {
    if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") }
}

/// PokerodItem.use with bait in the off hand: a different bait replaces the rod's (dropped), one at a time.
fn offhand_bait(host: &mut dyn ServerHost, player: u128, hand: Hand, rod: &mut ItemStack) {
    let Some(l) = host.player(player).and_then(|p| host.living(p.entity())) else { return };
    let Some(off) = l.hand_item(&*host, Hand::Off).filter(is_bait) else { return };
    player_sound(host, player, "cobblemon:fishing.bait_attach");
    let (Some((old, n)), Some(off_id)) = (bait(rod), id_of(off.item())) else { return };
    if old == off_id {
        return;
    }
    let (Some(stack), Some(p)) = (bait_stack(rod, &old, n), host.player(player)) else { return };
    let (Some(level), Some(at)) = (p.entity().level(&*host), p.entity().position(&*host)) else { return };
    if level.spawn_item(host, at[0], at[1] + 1.3, at[2], stack, 40).is_err() { return; }
    set_bait(rod, Some((off_id, 1, &off)));
    set_held(host, player, hand, Some(rod.clone()));
    set_held(host, player, Hand::Off, off.shrink(1));
}

/// calculateMinMaxCountdown: the hook window's bounds from the chosen bucket's weight (rarer, shorter).
fn min_max_countdown(weight: f32) -> (i32, i32) {
    let min = ((20.0 - 15.0) / 100.0 * weight + 15.0) as i32;
    let max = ((40.0 - 20.0) / 100.0 * weight + 20.0) as i32;
    (min.clamp(15, 20), max.clamp(20, 40))
}

/// alterBiteTimeAttempt: the bait's bite_time shortens a fresh wait (at least 1).
fn bite_wait(wait: i32, factor: f64) -> i32 {
    ((wait as f64 * factor) as i32).max(1)
}

/// Whether the block at `p` is water (Blocks.WATER).
fn water(host: &dyn mod_api::Host, level: mod_api::LevelRef, p: [f64; 3]) -> bool {
    let at = p.map(|v| v.floor() as i32);
    level.block_state(host, at).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("minecraft:water"))
}

/// The bobber's `bl`: water (any fluid but lava) stands in its block.
fn in_water(host: &dyn mod_api::Host, level: mod_api::LevelRef, p: [f64; 3]) -> bool {
    let at = p.map(|v| v.floor() as i32);
    level.fluid_height(host, at).is_some_and(|h| h > 0.0)
        && !level.block_state(host, at).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("minecraft:lava"))
}

/// PokeRodFishingBobberEntity.tickFishingLogic, each tick the bobber floats in water.
fn fishing_logic(host: &mut dyn ServerHost, b: &mut Bobber, now: u64) {
    let Some(e) = host.entity(b.id) else { return };
    let (Some(level), Some(pos)) = (e.level(&*host), e.position(&*host)) else { return };
    let Some(keys) = KEYS.get() else { return };
    let block = pos.map(|v| v.floor() as i32);
    let above = [block[0], block[1] + 1, block[2]];
    let block_center = [block[0] as f64 + 0.5, block[1] as f64 + 0.5, block[2] as f64 + 0.5];
    let mut i = 1;
    if rf() < 0.25 && level.is_raining_at(&*host, above) == Some(true) {
        i += 1;
    }
    if rf() < 0.5 && level.can_see_sky(&*host, above) == Some(false) {
        i -= 1;
    }
    if b.hook > 0 {
        b.hook -= 1;
        if b.hook <= 0 {
            b.wait = 0;
            b.travel = 0;
            b.caught = None;
        }
    } else if b.travel > 0 {
        b.travel -= i;
        if b.travel > 0 {
            // the fish trail leading to the bobber
            // random.triangle(0.0, 9.188)
            b.angle += 9.188 * (rf() - rf());
            let f = b.angle.to_radians();
            let (g, h) = (f.sin() as f64, f.cos() as f64);
            let (x, y, z) = (pos[0] + g * b.travel as f64 * 0.1, pos[1].floor() + 1.0, pos[2] + h * b.travel as f64 * 0.1);
            if water(&*host, level, [x, y - 1.0, z]) {
                if rf() < 0.15 {
                    let _ = level.send_particles(host, &ParticleOptions::simple(keys.bubble), None, [x, y - 0.1, z], [g, 0.1, h], 0.0, 1);
                }
                crate::particles::play_at(host, &level, [x, y, z], "cobblemon:fishing_wake", &crate::particles::around(pos, 64.0));
            }
        } else {
            let _ = level.play_sound(host, "cobblemon:fishing.notification", block_center, SoundSource::Blocks, 1.0, 1.0);
            crate::particles::play_at(host, &level, pos, "cobblemon:bob_splash", &crate::particles::around(pos, 64.0));
            crate::particles::play_at(host, &level, pos, "cobblemon:fishing_bobber_big_ripple", &crate::particles::around(pos, 64.0));
            // 1 + bbWidth * 20 of each, spread bbWidth (0.25), speed 0.2.
            let at = [pos[0], pos[1] + 0.5, pos[2]];
            for k in [keys.bubble, keys.fishing] {
                let _ = level.send_particles(host, &ParticleOptions::simple(k), None, at, [0.25, 0.0, 0.25], 0.2, 6);
            }
            let Some((_, rod)) = held_rod(host, b.owner) else { return };
            let effects = effects_of(&*host, &rod);
            if (between(0, 100) as u32) < bait::pokemon_chance(&effects, POKEMON_CHANCE) {
                let planned = plan_spawn(host, b, pos, &rod, &effects);
                // the hook reaction time follows the rarity of the chosen bucket
                let weight = planned.as_ref().map_or(50.0, |p| bucket_weight(p.bucket));
                let (min, max) = min_max_countdown(weight);
                b.hook = between(min, max);
                b.caught = Some(Caught::Pokemon(planned));
            } else {
                b.hook = between(20, 40);
                b.caught = Some(Caught::Item);
            }
            // CAUGHT_FISH: the bobber dips.
            if let Some(v) = e.velocity(&*host) {
                let _ = e.set_velocity(host, [v[0], (-0.4 * between_f(0.3, 0.5)) as f64, v[2]]);
            }
        }
    } else if b.wait > 0 {
        b.wait -= i + lure_of(host, b);
        let mut f = 0.15;
        if b.wait < 20 {
            f += (20 - b.wait) as f32 * 0.05;
        } else if b.wait < 40 {
            f += (40 - b.wait) as f32 * 0.02;
        } else if b.wait < 60 {
            f += (60 - b.wait) as f32 * 0.01;
        }
        if rf() < f {
            let g = between_f(0.0, 360.0).to_radians();
            let h = between_f(25.0, 60.0);
            // the block under (x, floor(y) + 1, z)
            let p = [pos[0] + (g.sin() * h) as f64 * 0.1, pos[1].floor(), pos[2] + (g.cos() * h) as f64 * 0.1];
            if water(&*host, level, p) {
                if now - b.last_ripple >= 20 {
                    crate::particles::play_at(host, &level, pos, "cobblemon:fishing_bobber_ripple", &crate::particles::around(pos, 64.0));
                    b.last_ripple = now;
                }
                crate::particles::play_at(host, &level, pos, "cobblemon:fishing_surface_ripple", &crate::particles::around(pos, 64.0));
            }
        }
        if b.wait <= 0 {
            b.angle = between_f(0.0, 360.0);
            b.travel = between(20, 80);
        }
    } else {
        if !b.cast {
            let _ = level.play_sound(host, "cobblemon:fishing.bobber_land", block_center, SoundSource::Neutral, 1.0, 1.0);
            crate::particles::play_at(host, &level, pos, "cobblemon:bob_splash", &crate::particles::around(pos, 64.0));
            b.cast = true;
        }
        b.wait = between(100, 600);
        if let Some((_, rod)) = held_rod(host, b.owner) {
            let effects = effects_of(&*host, &rod);
            if effects.iter().any(|e| e.kind == bait::BITE_TIME) {
                b.wait = bite_wait(b.wait, bait::bite_time(&effects));
            }
        }
    }
}

/// lureLevel: the casting rod's Lure.
fn lure_of(host: &mut dyn ServerHost, b: &Bobber) -> i32 {
    held_rod(host, b.owner).map_or(0, |(_, rod)| enchantment(&rod, "minecraft:lure"))
}

/// planSpawn at the bite: the fishing spawner at the bobber with the bait's rarity_bucket tier.
fn plan_spawn(host: &mut dyn ServerHost, b: &Bobber, pos: [f64; 3], rod: &ItemStack, effects: &[BaitEffect]) -> Option<Plan> {
    let level = host.player(b.owner).and_then(|p| p.entity().level(&*host))?;
    let lure = enchantment(rod, "minecraft:lure");
    // shortcut: BucketNormalizingInfluence's tier is the bait's stackedLureTier + Luck of the Sea, as
    // FishingSpawnerFactory builds it.
    let tier = bait::tier(effects) + enchantment(rod, "minecraft:luck_of_the_sea");
    let id = b.rod.as_deref().unwrap_or("cobblemon:poke_rod");
    let r = Rod { id, bait: b.bait.as_deref(), lure, tier };
    let party_max = party::load(host, b.owner).iter().map(|p| p.level).max();
    plan(&*host, level, pos, party_max, &r, |sp| bait::weight(effects, sp))
}

/// The bites and reel-ins of a player's rod. A Poké Rod's hook never bites by vanilla's countdown (the bite is
/// cancelled: the Cobblemon logic times its own); its reel-in during the hook window is the catch (retrieve).
pub fn player_fish(host: &mut dyn ServerHost, ev: &mut mod_api::PlayerFishEvent<'_>) -> Flow {
    let player = ev.player;
    if ev.state == 0 {
        state(|s| s.casting.push((player, 5)));
    }
    let poke = state(|s| s.bobbers.iter().position(|b| b.owner == player && b.rod.is_some()).is_some());
    if !poke {
        return Flow::Continue;
    }
    match ev.state {
        1 => Flow::Cancel,
        2..=4 => {
            // POKEROD_REEL: StatHandler.onReelIn counts every reel-in.
            award(host, player, REEL_INS);
            if ev.state != 4 {
                retrieve(host, player);
            }
            Flow::Continue
        }
        _ => Flow::Continue,
    }
}

/// PokeRodFishingBobberEntity.retrieve with the hook window open: the loot or the planned Pokémon.
fn retrieve(host: &mut dyn ServerHost, player: u128) {
    let taken = state(|s| {
        let b = s.bobbers.iter_mut().find(|b| b.owner == player && b.rod.is_some())?;
        if b.hook <= 0 {
            return None;
        }
        b.hook = 0;
        Some((b.id, b.bait.clone(), b.caught.take()?))
    });
    let Some((hook, bait_id, caught)) = taken else { return };
    let Some(e) = host.entity(hook) else { return };
    let (Some(pos), on_ground) = (e.position(&*host), e.on_ground(&*host).unwrap_or(false)) else { return };
    let Some((_, rod)) = held_rod(host, player) else { return };
    let mut wear = 0;
    match caught {
        Caught::Item => {
            if loot(host, player, hook, pos, &rod) {
                wear = 1;
            }
        }
        Caught::Pokemon(None) => no_bite(host, player),
        Caught::Pokemon(Some(plan)) => {
            if pop(host, player, hook, pos, &plan, bait_id.as_deref()) {
                state(|s| s.consume.push(player));
            }
            let level = host.player(player).and_then(|p| p.entity().level(&*host));
            let g = between_f(0.0, 360.0).to_radians();
            let h = between_f(25.0, 60.0);
            if let (Some(level), Some(k)) = (level, KEYS.get()) {
                let _ = level.send_particles(host, &ParticleOptions::simple(k.splash), None, [pos[0] + (g.sin() * h) as f64 * 0.1, pos[1], pos[2]], [0.0, 0.2, 0.0], 0.0, 6 + rand(4) as i32);
                if let Some(to) = host.player(player).and_then(|p| p.entity().position(&*host)) {
                    let _ = level.award_experience(host, to[0], to[1] + 0.5, to[2] + 0.5, rand(6) + 1);
                }
            }
            wear = 1;
        }
    }
    // retrieve returns 2 on the ground, which vanilla's own reel-in already wears.
    if wear > 0 && !on_ground {
        state(|s| s.wear.push((player, wear)));
    }
}

/// The item catch: Cobblemon's fishing loot table (LOOT_TABLE_ID), each stack flung toward the player with an
/// experience orb and the fish_caught stat for fishes, after CriteriaTriggers.FISHING_ROD_HOOKED.
fn loot(host: &mut dyn ServerHost, player: u128, hook: u32, pos: [f64; 3], rod: &ItemStack) -> bool {
    let Some(pe) = host.player(player).map(|p| p.entity()) else { return false };
    let (Some(level), Some(to)) = (pe.level(&*host), pe.position(&*host)) else { return false };
    let hook = host.entity(hook);
    let Ok(Some(drops)) = level.roll_loot(host, "cobblemon:fishing/pokerod", pos, Some(rod), hook) else { return false };
    let ids: Vec<String> = drops.iter().filter_map(|s| id_of_any(&*host, s)).collect();
    fishing_rod_hooked(host, player, &ids);
    for stack in drops {
        let fish = id_of_any(&*host, &stack).is_some_and(|id| is_fish(&*host, &id));
        let (d, e, f) = (to[0] - pos[0], to[1] - pos[1], to[2] - pos[2]);
        let motion = [d * 0.1, e * 0.1 + (d * d + e * e + f * f).sqrt().sqrt() * 0.08, f * 0.1];
        let _ = level.spawn_item_with_motion(host, pos[0], pos[1], pos[2], stack, motion, 0);
        let _ = level.award_experience(host, to[0], to[1] + 0.5, to[2] + 0.5, rand(6) + 1);
        if fish {
            if let Some(p) = host.player(player) {
                p.award_stat(host, StatType::Custom, "minecraft:fish_caught", 1);
            }
        }
    }
    true
}

/// CriteriaTriggers.FISHING_ROD_HOOKED with the catch.
// shortcut: engine-blocked: trigger_criterion refuses minecraft: triggers, so vanilla's only fishing_rod_hooked user,
// husbandry/fishy_business, gets the caught fish's criterion granted (silently, as the console); other data packs'
// fishing_rod_hooked criteria don't hear Poké Rod catches. Upgrade when trigger_criterion takes minecraft: triggers.
fn fishing_rod_hooked(host: &mut dyn ServerHost, player: u128, drops: &[String]) {
    const ADV: &str = "minecraft:husbandry/fishy_business";
    let Some(name) = host.player(player).and_then(|p| p.name(&*host)) else { return };
    let Some(criteria) = Identifier::parse(ADV).ok().and_then(|id| host.advancement(&id)).map(|a| a.criteria) else { return };
    for id in drops {
        // its criteria are named after the fish they match (item: minecraft:<name>)
        if let Some(fish) = id.strip_prefix("minecraft:").filter(|f| criteria.iter().any(|c| c == f)) {
            host.commands().run_command(&format!("advancement grant {name} only {ADV} {fish}"));
        }
    }
}

fn id_of_any(host: &dyn mod_api::Host, stack: &ItemStack) -> Option<String> {
    Some(stack.item().id(host))
}

/// ItemTags.FISHES.
fn is_fish(host: &dyn mod_api::Host, id: &str) -> bool {
    let (Ok(reg), Ok(id)) = (Identifier::parse("minecraft:item"), Identifier::parse(id)) else { return false };
    host.registry_entry_in_tag(&RegistryEntry::new(reg, id), "minecraft:fishes").unwrap_or(false)
}

/// A vanilla bite of a Poké Rod's hook can't happen (player_fish cancels it); should one get through, it still
/// gives Cobblemon's loot table instead of vanilla's.
pub fn item_fished(host: &mut dyn ServerHost, ev: &mut mod_api::ItemFishedEvent<'_>) -> Flow {
    let player = ev.player;
    let Some((_, rod)) = held_rod(host, player) else { return Flow::Continue };
    let Some(level) = host.player(player).and_then(|p| p.entity().level(&*host)) else { return Flow::Continue };
    let hook = host.entity(ev.fished.hook);
    if let Ok(Some(drops)) = level.roll_loot(host, "cobblemon:fishing/pokerod", ev.fished.position, Some(&rod), hook) {
        *ev.drops = drops;
    }
    Flow::Continue
}

fn no_bite(host: &mut dyn ServerHost, player: u128) {
    if let Some(p) = host.player(player) {
        let t = Text::translate("cobblemon.fishing.no_bite", vec![]).with_style(crate::battle::ui::style(false, false, Some("red")));
        let _ = p.tell(host, t);
    }
}

/// spawnPokemonFromFishing: the planned Pokémon (with the bait's effects and the "fished" aspect) at the bobber,
/// lobbed toward the player when under 90 kg, the splash effects, reel_in_pokemon and a battle a second later.
fn pop(host: &mut dyn ServerHost, player: u128, hook: u32, pos: [f64; 3], plan: &Plan, bait_id: Option<&str>) -> bool {
    let Some(mut mon) = party::parse_properties(&plan.props) else {
        no_bite(host, player);
        return false;
    };
    let mut roll = || rand(1_000_000) as f64 / 1_000_000.0;
    let effects = held_rod(host, player).map(|(_, rod)| effects_of(&*host, &rod)).unwrap_or_default();
    bait::apply(&mut mon, &effects, &mut roll);
    mon.aspects.push("fished".into());
    party::marks::on_fished(&mut mon);
    let Some(pe) = host.player(player).map(|p| p.entity()) else { return false };
    let Some(level) = pe.level(&*host) else { return false };
    let Some(e) = level.spawn_mob(host, &format!("cobblemon:{}", mon.species), pos, SpawnReason::Natural) else {
        no_bite(host, player);
        return false;
    };
    party::entity_save(host, e.id(), &mon);
    let at = host.entity(hook).and_then(|h| h.position(&*host)).unwrap_or(pos);
    let block = at.map(|v| v.floor() + 0.5);
    // particleEntityHandler(bobber): at the bobber, to the players within 64 of it
    let splash = |host: &mut dyn ServerHost, fx: &str| crate::particles::play_at(host, &level, at, fx, &crate::particles::around(at, 64.0));
    splash(host, "cobblemon:accessory_fish_splash");
    let species = format!("cobblemon:{}", mon.species);
    let bait = bait_id.unwrap_or(EMPTY_BAIT).to_string();
    crate::advancements::fire(host, player, "cobblemon:reel_in_pokemon", move |c| reel_matches(c, &species, &bait));
    let heavy = species_data(&mon.species).and_then(|d| d[0].as_f64()).unwrap_or(0.0) >= 900.0;
    if heavy {
        splash(host, "cobblemon:big_fish_splash");
        let _ = level.play_sound(host, "cobblemon:fishing.splash_big", block, SoundSource::Blocks, 1.0, 1.0);
    } else {
        let _ = level.play_sound(host, "cobblemon:fishing.splash_small", block, SoundSource::Blocks, 1.0, 1.0);
        splash(host, "cobblemon:small_fish_splash");
        if let (Some(from), Some(to), Some([yaw, _])) = (e.position(&*host), pe.position(&*host), pe.rotation(&*host)) {
            let _ = e.set_velocity(host, lob(from, to, yaw));
        }
    }
    // afterOnServer(seconds = 1): forceBattle from the server tick, outside this hook.
    state(|s| s.battles.push((player, e.id(), 20)));
    true
}

/// lobPokemonTowardsTarget: toward 5 blocks in front of the player, damped with distance.
fn lob(from: [f64; 3], player: [f64; 3], yaw: f32) -> [f64; 3] {
    let rad = (yaw as f64).to_radians();
    let target = [player[0] - rad.sin() * 5.0, player[1], player[2] + rad.cos() * 5.0];
    let (dx, dz) = (target[0] - from[0], target[2] - from[2]);
    let h = dx.hypot(dz);
    if h < 1e-6 {
        return [0.0, 0.3, 0.0];
    }
    let damp = 1.0 - (h / 80.0).clamp(0.0, 0.8);
    let (hv, vv) = (h * 0.13 * damp, (0.30 + h * 0.05) * damp);
    [dx / h * hv, vv, dz / h * hv]
}

pub fn tick(host: &mut dyn ServerHost) {
    note_limits(&*host);
    let now = state(|s| {
        s.ticks += 1;
        s.ticks
    });
    // The bobbers are taken out while they tick (the hooks below reach the state).
    let (mut bobbers, casting) = state(|s| (std::mem::take(&mut s.bobbers), std::mem::take(&mut s.casting)));
    for (player, left) in casting {
        match find_hook(&*host, player, &bobbers) {
            Some(id) => bobbers.push(Bobber::new(id)),
            None if left > 1 => state(|s| s.casting.push((player, left - 1))),
            None => {}
        }
    }
    for b in bobbers.iter_mut() {
        if !b.seen {
            b.seen = true;
            cast(host, b);
        }
        if b.rod.is_none() {
            continue;
        }
        let Some(e) = host.entity(b.id) else { continue };
        // removeIfInvalid: the rod's bait changed since the cast.
        let held = held_rod(host, b.owner).map(|(_, rod)| bait(&rod).map(|x| x.0));
        if held.is_some_and(|on_rod| on_rod != b.bait) {
            let _ = e.discard(host);
            continue;
        }
        let wet = e.position(&*host).zip(e.level(&*host)).is_some_and(|(p, l)| in_water(&*host, l, p));
        b.bobbing |= wet;
        if b.bobbing && wet {
            fishing_logic(host, b, now);
        }
        // caughtFish: the bobber keeps being pulled under.
        if b.hook > 0 && wet {
            if let Some(v) = e.velocity(&*host) {
                let _ = e.set_velocity(host, [v[0], v[1] - 0.1 * (rf() * rf()) as f64, v[2]]);
            }
        }
    }
    // One discarded above left while the list was out.
    bobbers.retain(|b| host.entity(b.id).is_some());
    let lines: Vec<render::Line> = bobbers.iter().map(|b| sync_line(&*host, b)).collect();
    state(|s| {
        let joined = std::mem::take(&mut s.bobbers);
        s.bobbers = bobbers;
        s.bobbers.extend(joined);
    });
    render::sync(host, &lines);
    let (consume, wear, sounds) = state(|s| (std::mem::take(&mut s.consume), std::mem::take(&mut s.wear), std::mem::take(&mut s.sounds)));
    for player in consume {
        // PokerodItem.consumeBait.
        if let Some((hand, mut rod)) = held_rod(host, player) {
            if let Some((id, n)) = bait(&rod) {
                let Some(source) = bait_stack(&rod, &id, n) else { continue };
                set_bait(&mut rod, Some((&id, n - 1, &source)));
                set_held(host, player, hand, Some(rod));
            }
        }
    }
    for (player, n) in wear {
        // itemStack.hurtAndBreak(retrieve's result).
        // shortcut: Unbreaking is rolled by the engine's hurt_and_break if it rolls it; vanilla rolls it there too.
        if let (Some((hand, _)), Some(l)) = (held_rod(host, player), host.player(player).and_then(|p| host.living(p.entity()))) {
            let slot = if matches!(hand, Hand::Main) { EquipmentSlot::MainHand } else { EquipmentSlot::OffHand };
            let _ = l.hurt_and_break(host, slot, n);
        }
    }
    for (player, id) in sounds {
        player_sound(host, player, id);
    }
    let due: Vec<(u128, u32)> = state(|s| {
        s.battles.iter_mut().for_each(|b| b.2 -= 1);
        let due = s.battles.iter().filter(|b| b.2 == 0).map(|b| (b.0, b.1)).collect();
        s.battles.retain(|b| b.2 > 0);
        due
    });
    for (player, entity) in due {
        // PokemonEntity.forceBattle, if the player is still on.
        if host.player(player).is_some() {
            crate::battle::wild::force_battle(host, player, entity);
        }
    }
}

/// What render.rs draws a bobber with: its owner, the rod's ball and line colour, the bait, and whether the owner
/// crouches. A vanilla rod's has no ball.
fn sync_line(host: &dyn ServerHost, b: &Bobber) -> render::Line {
    let hook = host.entity(b.id);
    let on_ground = hook.and_then(|e| e.on_ground(host));
    let open_water = hook.and_then(|e| host.fishing_hook(e)).and_then(|h| h.open_water(host)).unwrap_or(true);
    let rod = b.rod.as_ref().and_then(|r| rods().get(r));
    let owner = host.player(b.owner).map(|p| p.entity());
    let crouching = owner.and_then(|e| e.is_crouching(host)).unwrap_or(false);
    render::Line {
        bobber: b.id,
        owner: b.owner_entity,
        rod: b.rod.clone(),
        ball: rod.map(|r| r[0].clone()),
        color: rod.map_or(0, |r| render::parse_color(&r[1])),
        bait: b.bait.clone(),
        crouching,
        body_yaw: owner.and_then(|e| e.body_yaw(host)),
        on_ground,
        open_water,
    }
}

/// PokerodItem.overrideOtherStackedOnMe: right-click bait onto a rod in a slot, or an empty cursor to take it off.
pub fn item_stacked_on_other(ctx: &dyn LoopContext, ev: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>) -> Flow {
    let e = &mut *ev.event;
    if e.primary || !e.clicked.allow_modification() {
        return Flow::Continue;
    }
    let Some(mut rod) = e.clicked.item().filter(is_rod) else { return Flow::Continue };
    let carried = e.carried.get().cloned();
    let on_rod = bait(&rod);

    let sound = match (carried, on_rod) {
        (None, Some((id, n))) => {
            let Some(stack) = bait_stack(&rod, &id, n) else { return Flow::Continue };
            e.carried.set(Some(stack));
            set_bait(&mut rod, None);
            "cobblemon:fishing.bait_detach"
        }
        (Some(c), on_rod) if is_bait(&c) => {
            let Some(cid) = id_of(c.item()) else { return Flow::Continue };
            let previous = if let Some((id, n)) = on_rod {
                let Some(stack) = bait_stack(&rod, &id, n) else { return Flow::Continue };
                Some(stack)
            } else { None };
            if let Some(old) = previous.as_ref().filter(|s| s.item() == c.item() && s.same_components(&c)) {
                let add = max_stack(c.item()).saturating_sub(old.count()).min(c.count());
                set_bait(&mut rod, Some((cid, old.count() + add, &c)));
                e.carried.set(c.shrink(add));
            } else {
                set_bait(&mut rod, Some((cid, c.count(), &c)));
                e.carried.set(previous);
            }
            "cobblemon:fishing.bait_attach"
        }
        _ => return Flow::Continue,
    };
    let _ = e.clicked.safe_take(1, 1);
    let _ = e.clicked.safe_insert(Some(rod), 1);
    e.cancellation_result = true;
    if matches!(ctx.side(), LoopSide::Server) {
        if let Some(p) = e.player {
            state(|s| s.sounds.push((p, sound)));
        }
    }
    Flow::Cancel
}

/// The pokerod_smithing_template's and automaton trim template's SmithingTemplateItem.appendHoverText lines, after
/// the name. The rods' own lines are FishingRodTooltipGenerator's (`rod_lines`, run by items::tooltips).
pub fn item_tooltip(_: &dyn ClientHost, ev: &mut mod_api::ItemTooltipEvent<'_>) {
    let Some(id) = id_of(ev.stack.item()) else { return };
    let lines = if id == TEMPLATE {
        template_lines("upgrade.cobblemon.pokerod", "item.minecraft.fishing_rod", "item.cobblemon.smithing_template.pokerod.ingredients")
    } else if id == "cobblemon:automaton_armor_trim_smithing_template" {
        // SmithingTemplateItem.createArmorTrimTemplate(CobblemonArmorTrims.AUTOMATON).
        let t = "item.minecraft.smithing_template.armor_trim";
        template_lines("trim_pattern.cobblemon.automaton", &format!("{t}.applies_to"), &format!("{t}.ingredients"))
    } else {
        return;
    };
    let at = 1.min(ev.lines.len());
    ev.lines.splice(at..at, lines.into_iter().map(|t| (t, u32::MAX)));
}

/// FishingRodTooltipGenerator.generateTooltip: the bobber's ball, the bait and how to apply or remove it.
pub(crate) fn rod_lines(stack: &ItemStack) -> Vec<Text> {
    let Some(rod) = id_of(stack.item()).and_then(|id| rods().get(id)) else { return vec![] };
    let gray = || crate::battle::ui::style(false, false, Some("gray"));
    let name = |id: &str| Text::translate(format!("item.{}", id.replacen(':', ".", 1)), vec![]).with_style(gray());
    let mut lines = vec![Text::translate("cobblemon.pokerod.bobber", vec![name(&rod[0])])];
    let b = bait(stack);
    if let Some((id, n)) = &b {
        lines.push(Text::translate("cobblemon.pokerod.bait", vec![name(id), Text::literal(n.to_string())]));
    }
    lines.push(Text::translate(if b.is_some() { "cobblemon.pokerod.remove" } else { "cobblemon.pokerod.apply" }, vec![]).with_style(gray()));
    lines
}

/// A rod's bait stack as the tooltips read it: item id and cooking data.
pub(crate) fn rod_bait(stack: &ItemStack) -> Option<(String, Option<crate::cooking::Cooked>)> {
    if !is_rod(stack) {
        return None;
    }
    let (id, n) = bait(stack)?;
    let cooked = bait_stack(stack, &id, n).as_ref().and_then(crate::cooking::Cooked::of);
    Some((id, cooked))
}

// Draw the supplied empty-slot sprites behind items and tooltips, using the live menu layout.
// shortcut: engine-blocked: stations/draw.rs hardcodes the armor trim hover text for non-netherite
// templates. The item's own tooltip supplies the correct instructions without covering other tooltips.
pub fn draw_template_slots(host: &dyn ClientHost, draw: &mut dyn mod_api::DrawContext) {
    let Some(menu) = host.local_player().and_then(|player| player.container_menu(host)) else { return };
    let Some(Some(template)) = menu.slot(host, 0) else { return };
    if template.item().id(host) != TEMPLATE { return; }
    let Some(boxes) = menu.slot_boxes(host) else { return };
    for slot in [1, 2] {
        let Some(Some(rect)) = boxes.get(slot) else { continue };
        if let Some(sprite) = template_sprite(slot, matches!(menu.slot(host, slot), Some(None))) {
            draw.sprite(sprite, [0.0, 0.0, 16.0, 16.0], *rect, None);
        }
    }
}

fn template_sprite(slot: usize, empty: bool) -> Option<&'static str> {
    match (slot, empty) {
        (1, true) => Some("cobblemon:item/empty_slot_fishing_rod"),
        (2, true) => Some("cobblemon:item/empty_slot_pokeball"),
        _ => None,
    }
}

#[test]
fn template_icons_only_for_empty_inputs() {
    assert!(template_sprite(1, true).unwrap().ends_with("fishing_rod"));
    assert!(template_sprite(2, true).unwrap().ends_with("pokeball"));
    for slot in 0..4 { assert_eq!(template_sprite(slot, false), None); }
    assert!(template_sprite(0, true).is_none() && template_sprite(3, true).is_none());
}

/// SmithingTemplateItem.appendHoverText: the upgrade, then "Applies to:" and "Ingredients:" with their items.
fn template_lines(upgrade: &str, applies: &str, ingredients: &str) -> Vec<Text> {
    let style = |c: &str| crate::battle::ui::style(false, false, Some(c));
    let tr = |k: &str, c: &str| Text::translate(k, vec![]).with_style(style(c));
    vec![
        tr(upgrade, "gray"),
        Text::literal(""),
        tr("item.minecraft.smithing_template.applies_to", "gray"),
        Text::literal(" ").append(tr(applies, "blue")),
        tr("item.minecraft.smithing_template.ingredients", "gray"),
        Text::literal(" ").append(tr(ingredients, "blue")),
    ]
}

#[cfg(test)]
#[test]
fn fishing_baits() {
    // Lob: straight ahead of a player facing +z (yaw 0), 10 blocks out: flies toward them and up.
    let v = lob([0.0, 60.0, 15.0], [0.0, 61.0, 0.0], 0.0);
    assert!(v[2] < 0.0 && v[1] > 0.0 && v[0].abs() < 1e-9);
    assert!(baits().contains_key("cobblemon:oran_berry") && rods().get("cobblemon:poke_rod").is_some());
    assert_eq!(rods()["cobblemon:poke_rod"][0], "cobblemon:poke_ball");
    // calculateMinMaxCountdown: common 19..36, ultra-rare 15..20, no plan (50) 17..30.
    assert_eq!(min_max_countdown(83.25), (19, 36));
    assert_eq!(min_max_countdown(1.375), (15, 20));
    assert_eq!(min_max_countdown(50.0), (17, 30));
    // alterBiteTimeAttempt: 0.25 off a 400 wait, never below 1.
    assert_eq!(bite_wait(400, 0.75), 300);
    assert_eq!(bite_wait(100, 0.0), 1);
    // The fishing criteria.
    let j = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    assert!(cast_matches(&j("{}"), "cobblemon:oran_berry"));
    assert!(cast_matches(&j(r#"{"baitId":"oran_berry"}"#), "cobblemon:oran_berry"));
    assert!(!cast_matches(&j(r#"{"baitId":"cobblemon:poke_bait"}"#), EMPTY_BAIT));
    assert!(reel_matches(&j(r#"{"baitId":"cobblemon:poke_bait"}"#), "cobblemon:magikarp", "cobblemon:poke_bait"));
    assert!(!reel_matches(&j(r#"{"baitId":"cobblemon:poke_bait"}"#), "cobblemon:magikarp", EMPTY_BAIT));
    assert!(!reel_matches(&j(r#"{"species":"gyarados"}"#), "cobblemon:magikarp", EMPTY_BAIT));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("fishing::LIMITS", LIMITS.lock().map_or(0, |g| g.len())));
}
