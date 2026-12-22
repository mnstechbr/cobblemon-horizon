//! Right-clicking a Pokémon with an item, outside battle:
//! - PokemonEntity.mobInteract's own cases, for one's own or a wild Pokémon: shearing (the `sheared` flag, wool in
//!   the `color` feature's colour; Slowpoke tails via SlowpokeTailRegrowthSpeciesFeature), dyeing the `color` feature
//!   and washing it off with a water bucket, and milking a Mooshtank with a bowl (flowers fed to a brown one make
//!   suspicious stew).
//! - PokemonInteractions (data/cobblemon/pokemon_interactions, tables from tools/gen_interactions.py): one's own
//!   sent-out Pokémon, the owner's main-hand item matching, gives drops/items/sounds and starts a per-grouping cooldown
//!   (Pokemon.interactionCooldowns, saved with the Pokémon and counted down by party::heal every second, 20 ticks at
//!   a time, as PlayerPartyStore does). Furfrou's shears script runs the `cobblemon:furfrou_trim` action effect.
//!
//! 1.8.4 has no other out-of-battle form-change items: Rotom appliances, Gracidea, plates and the like only matter in
//! Showdown (FormData.requiredItem is passed through for battles), so the form changes here are the feature ones above.

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    Compound, EntityInteractEvent, EquipmentSlot, Hand, HostSide, Identifier, InteractionResult, ItemResource, ItemStack,
    PlayerRef, ServerHost, SoundSource, Tag,
};

use crate::party::{self, rand, sendout, Pokemon};

mod data;

pub const SOUND: &str = "cobblemon:interaction_sound";
type Cue = (String, usize, [f64; 3], f32, f32);
static CUES: Mutex<Vec<Cue>> = Mutex::new(Vec::new());

pub struct SoundHandler;

impl mod_api::IPayloadHandler for SoundHandler {
    fn handle(&self, payload: mod_api::PayloadBytes, _: &mut dyn mod_api::IPayloadContext) -> Result<(), mod_api::PayloadHandleError> {
        if let Ok(cue) = serde_json::from_slice::<Cue>(&payload.0) {
            let mut cues = CUES.lock().unwrap_or_else(|e| e.into_inner());
            if cues.len() < 128 {
                cues.push(cue);
            }
        }
        Ok(())
    }
}

pub fn sound_tick(host: &mut dyn mod_api::ClientHost) {
    let cues = std::mem::take(&mut *CUES.lock().unwrap_or_else(|e| e.into_inner()));
    for (id, idx, pos, volume, pitch) in cues {
        if let Some(&source) = SoundSource::ALL.get(idx) {
            let sound = mod_api::SoundPlay::at(&id, source, pos).with_volume(volume).with_pitch(pitch);
            host.play_local_sound(&sound, 0);
        }
    }
}

pub enum Effect {
    /// DropItemEffect: item, amount range (inclusive).
    Drop(&'static str, u32, u32),
    /// GiveItemEffect.
    Give(&'static str, u32, u32),
    /// ShrinkItemEffect: durability for damageable items, else count.
    Shrink(u32),
    /// PlaySoundEffect.
    Sound { id: &'static str, source: SoundSource, around: bool, distance: f64, volume: f32, pitch: f32 },
    /// ScriptEffect (MoLang).
    Script(&'static str),
}

pub struct Interaction {
    pub grouping: &'static str,
    /// Ticks.
    pub cooldown: u32,
    /// owner_held_item itemCondition: an item id or `#tag`.
    pub item: &'static str,
    /// properties requirement: gender (M/F/N, empty for any) and aspects (a `form=`).
    pub gender: &'static str,
    pub aspects: &'static [&'static str],
    pub effects: &'static [Effect],
}

pub struct InteractionSet {
    pub species: &'static str,
    pub gender: &'static str,
    pub interactions: &'static [Interaction],
}

const SLOWPOKE_TAIL: &str = "slowpoke_tail_regrowth";
/// data/cobblemon/mechanics/slowpoke_tails.json.
const TAIL_REGROWTH_SECONDS: u32 = 1200;
const TAIL_THRESHOLDS: [(u32, &str); 3] = [(1, "regrown-tail-3"), (200, "regrown-tail-2"), (700, "regrown-tail-1")];
const FLOWERS: [&str; 15] = [
    "minecraft:allium", "minecraft:azure_bluet", "minecraft:blue_orchid", "minecraft:dandelion", "minecraft:cornflower",
    "minecraft:lily_of_the_valley", "minecraft:oxeye_daisy", "minecraft:poppy", "minecraft:torchflower",
    "minecraft:pink_tulip", "minecraft:red_tulip", "minecraft:white_tulip", "minecraft:orange_tulip",
    "minecraft:wither_rose", "cobblemon:pep_up_flower",
];
const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue",
    "brown", "green", "red", "black",
];

/// Slowpoke tails regrowing: pokemon uuid -> seconds left.
static TAILS: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
/// Pokemon.lastFlowerFed: pokemon uuid -> flower id (not saved, as in Cobblemon).
static FLOWER_FED: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
static TICKS: Mutex<u32> = Mutex::new(0);

fn species_has_feature(species: &str, feature: &str) -> bool {
    crate::aspects::has_feature(species, feature)
}

/// The aspects SlowpokeTailRegrowthSpeciesFeatureProvider gives for `seconds` of regrowth left.
fn tail_aspects(seconds: u32) -> impl Iterator<Item = &'static str> {
    TAIL_THRESHOLDS.into_iter().filter(move |(k, _)| seconds < *k).map(|(_, a)| a)
}

/// Seconds left, read back from the aspects when this session didn't see the shear (after a restart).
fn tail_seconds(p: &Pokemon) -> u32 {
    if let Some(s) = TAILS.lock().unwrap().as_ref().and_then(|t| t.get(&p.uuid)) {
        return *s;
    }
    let has = |a: &str| p.aspects.iter().any(|x| x == a);
    match (has("regrown-tail-1"), has("regrown-tail-2"), has("regrown-tail-3")) {
        (_, _, true) => 0,
        (_, true, _) => 199,
        (true, _, _) => 699,
        _ => TAIL_REGROWTH_SECONDS - 1,
    }
}

fn set_tail(p: &mut Pokemon, seconds: u32) {
    p.aspects.retain(|a| !a.starts_with("regrown-tail-"));
    p.aspects.extend(tail_aspects(seconds).map(String::from));
    let mut t = TAILS.lock().unwrap();
    let t = t.get_or_insert_default();
    if seconds == 0 { t.remove(&p.uuid); } else { t.insert(p.uuid.clone(), seconds); }
}

/// Aspects a new Pokémon starts with from the code-defined providers (a never-sheared Slowpoke has its whole tail).
pub fn default_aspects(species: &str) -> Vec<String> {
    if species_has_feature(species, SLOWPOKE_TAIL) { tail_aspects(0).map(String::from).collect() } else { vec![] }
}


fn item_matches(host: &dyn mod_api::Host, stack: Option<&ItemStack>, condition: &str) -> bool {
    let Some(stack) = stack else { return false };
    match condition.strip_prefix('#') {
        Some(tag) => {
            let tags = host.tags();
            let hit = Identifier::parse(tag).ok().and_then(|t| tags.key(&t)).and_then(|k| tags.is_in_tag(stack.item(), k)) == Some(true);
            // shortcut: if the platform's c:tools/* tags are missing, the vanilla tool still counts; drop once
            // Horizon always ships them.
            hit || match tag {
                "c:tools/brush" => stack.item().id(host) == "minecraft:brush",
                "c:tools/shear" => stack.item().id(host) == "minecraft:shears",
                _ => false,
            }
        }
        None => stack.item().id(host) == condition,
    }
}

/// PokemonInteractions.findInteraction (owner_held_item checks the owner's main hand: here, the clicking owner).
fn find(host: &dyn mod_api::Host, p: &Pokemon, stack: Option<&ItemStack>) -> Option<&'static Interaction> {
    let aspects = p.all_aspects();
    data::SETS
        .iter()
        .filter(|s| s.species == p.species && (s.gender.is_empty() || s.gender == p.gender))
        .flat_map(|s| s.interactions)
        .find(|i| {
            (i.gender.is_empty() || i.gender == p.gender)
                && i.aspects.iter().all(|a| aspects.iter().any(|x| x == a))
                && item_matches(host, stack, i.item)
                && !p.on_interaction_cooldown(i.grouping)
        })
}

/// Client side: would a click with this item do something on this species (so the client claims it and doesn't
/// also use the item on the world, as a bucket would)?
fn plausible(host: &dyn mod_api::Host, species: &str, stack: Option<&ItemStack>) -> bool {
    let Some(s) = stack else { return false };
    let id = s.item().id(host);
    let shears = id == "minecraft:shears" && (species_has_feature(species, "sheared") || species_has_feature(species, SLOWPOKE_TAIL));
    let moosh = species_has_feature(species, "mooshtank") && (id == "minecraft:bowl" || FLOWERS.contains(&id.as_str()));
    let color = species_has_feature(species, "color") && (id == "minecraft:water_bucket" || dye_color(&id).is_some());
    shears || moosh || color
        || data::SETS.iter().filter(|x| x.species == species).flat_map(|x| x.interactions).any(|i| item_matches(host, stack, i.item))
}

fn dye_color(id: &str) -> Option<&'static str> {
    let c = id.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
    DYES.iter().copied().find(|d| *d == c)
}

/// Hooks::entity_interact, ahead of the interact wheel (mobInteract's shear/bowl/dye cases come before the sneak
/// check; the data interactions come after it, so they only run without sneaking).
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    let species = ev.kind.strip_prefix("cobblemon:")?;
    if ev.hand != Hand::Main || !crate::species::SPECIES.iter().any(|(s, _)| *s == species) {
        return None;
    }
    match side {
        HostSide::Client(host) => {
            let player = host.local_player()?;
            if player.is_secondary_use_active(&*host) == Some(true) && !ev.stack.is_some_and(|s| {
                let id = s.item().id(&*host);
                id == "minecraft:shears" || id == "minecraft:bowl" || id == "minecraft:water_bucket" || dye_color(&id).is_some() || FLOWERS.contains(&id.as_str())
            }) {
                return None;
            }
            plausible(&*host, species, ev.stack).then_some(InteractionResult::Success)
        }
        HostSide::Server(host) => server(host, ev).then_some(InteractionResult::Success),
    }
}

/// Where the Pokémon behind `entity` lives: one's own party (slot) or the wild entity itself.
enum Owner {
    Party(u128, usize),
    /// A pastured Pokémon: its owner and PC uuid.
    Pc(u128, String),
    Wild,
}

fn load(host: &mut dyn ServerHost, player: PlayerRef, entity: u32) -> Option<(Owner, Pokemon)> {
    let owner = sendout::owner_by_entity(entity).or_else(|| crate::pasture::by_entity(entity));
    if owner.is_some_and(|(o, _)| o != player.uuid()) {
        return None;
    }
    load_any(host, entity)
}

fn load_any(host: &mut dyn ServerHost, entity: u32) -> Option<(Owner, Pokemon)> {
    if let Some((owner, uuid)) = sendout::owner_by_entity(entity) {
        let team = party::load(host, owner);
        let slot = team.iter().position(|p| p.uuid == uuid)?;
        return Some((Owner::Party(owner, slot), team[slot].clone()));
    }
    if let Some((owner, uuid)) = crate::pasture::by_entity(entity) {
        let p = crate::pasture::find(host, owner, &uuid)?;
        return Some((Owner::Pc(owner, uuid), p));
    }
    party::entity_load(host, entity).map(|p| (Owner::Wild, p))
}

fn store(host: &mut dyn ServerHost, owner: &Owner, entity: u32, p: &Pokemon) {
    match *owner {
        Owner::Party(player, slot) => {
            let mut team = party::load(host, player);
            if let Some(s) = team.get_mut(slot) {
                *s = p.clone();
                party::save(host, player, &team);
            }
            crate::render::publish(host, entity, p, true);
        }
        Owner::Pc(player, _) => {
            crate::pasture::save_pc(&*host, player, p);
            crate::render::publish(host, entity, p, true);
        }
        Owner::Wild => party::entity_save(host, entity, p),
    }
}

fn server(host: &mut dyn ServerHost, ev: &EntityInteractEvent<'_>) -> bool {
    let Some(player) = host.players().acting_player() else { return false };
    let Ok(entity) = u32::try_from(ev.entity) else { return false };
    // isBusy / battling: battle items are the battle code's.
    if crate::battle::wild::in_battle(player.uuid()) {
        return false;
    }
    let Some((owner, mut p)) = load(host, player, entity) else { return false };
    let Some(living) = host.living(player.entity()) else { return false };
    let stack = living.hand_item(&*host, Hand::Main);
    let id = stack.as_ref().map(|s| s.item().id(&*host)).unwrap_or_default();
    let infinite = player.has_infinite_materials(&*host) == Some(true);

    // ---- mobInteract's own cases (owner or wild).
    if id == "minecraft:shears" && p.hp > 0 {
        if species_has_feature(&p.species, SLOWPOKE_TAIL) {
            if tail_seconds(&p) == 0 {
                sound_at(host, entity, "minecraft:entity.sheep.shear", SoundSource::Players);
                set_tail(&mut p, TAIL_REGROWTH_SECONDS);
                store(host, &owner, entity, &p);
                drop_at(host, entity, "cobblemon:tasty_tail", 1);
                hurt_tool(host, player, infinite, 1);
                return true;
            }
        } else if species_has_feature(&p.species, "sheared") && !p.aspects.iter().any(|a| a == "sheared") {
            sound_at(host, entity, "minecraft:entity.sheep.shear", SoundSource::Players);
            p.aspects.push("sheared".into());
            let color = p.aspects.iter().find_map(|a| a.strip_prefix("color-")).filter(|c| DYES.contains(c)).unwrap_or("white").to_string();
            store(host, &owner, entity, &p);
            // `for (j in 0..i)` with i in 1..=3: two to four wool.
            for _ in 0..=(rand(3) + 1) {
                drop_at(host, entity, &format!("minecraft:{color}_wool"), 1);
            }
            hurt_tool(host, player, infinite, 1);
            return true;
        }
    } else if id == "minecraft:bowl" {
        let moosh = p.aspects.iter().find_map(|a| a.strip_prefix("mooshtank-")).map(String::from);
        if moosh.as_deref().is_some_and(|m| m != "false") {
            player.entity().play_sound(host, "minecraft:entity.mooshroom.milk", 1.0, 1.0);
            let fed = FLOWER_FED.lock().unwrap().get_or_insert_default().get(&p.uuid).cloned();
            if let (Some(flower), Some("brown")) = (fed, moosh.as_deref()) {
                if let Some(stew) = suspicious_stew(host, &flower) {
                    fill(host, player, stack, infinite, stew);
                    FLOWER_FED.lock().unwrap().get_or_insert_default().remove(&p.uuid);
                }
                return true;
            }
            if let Some(stew) = item_stack(host, "minecraft:mushroom_stew", 1) {
                fill(host, player, stack, infinite, stew);
            }
            return true;
        }
    } else if FLOWERS.contains(&id.as_str()) {
        if p.aspects.iter().any(|a| a == "mooshtank-brown") {
            player.entity().play_sound(host, "minecraft:entity.mooshroom.eat", 1.0, 1.0);
            FLOWER_FED.lock().unwrap().get_or_insert_default().insert(p.uuid.clone(), id.clone());
            if !infinite {
                consume(host, player, 1);
            }
            return true;
        }
    } else if let (Some(color), true) = (dye_color(&id), species_has_feature(&p.species, "color")) {
        let current = p.aspects.iter().find_map(|a| a.strip_prefix("color-")).unwrap_or("").to_string();
        if current != color {
            crate::aspects::apply(&p.species.clone(), &mut p.aspects, "color", Some(color));
            store(host, &owner, entity, &p);
            if !infinite {
                consume(host, player, 1);
            }
            return true;
        }
    } else if id == "minecraft:water_bucket" && species_has_feature(&p.species, "color") {
        if p.aspects.iter().any(|a| a.starts_with("color-")) {
            if !infinite {
                consume(host, player, 1);
                give(host, player, "minecraft:bucket", 1);
            }
            // shortcut: Cobblemon empties the feature's value (aspect `color-`); `none` draws the same (no
            // resolver names either).
            crate::aspects::apply(&p.species.clone(), &mut p.aspects, "color", Some("none"));
            store(host, &owner, entity, &p);
        }
        return true;
    }

    // ---- PokemonInteractions: own Pokémon, not sneaking (sneaking opens the wheel).
    if let Owner::Wild = owner { return false }
    if player.is_secondary_use_active(&*host) == Some(true) {
        return false;
    }
    let Some(i) = find(&*host, &p, stack.as_ref()) else { return false };
    for e in i.effects {
        apply_effect(host, player, entity, &mut p, e, infinite);
    }
    if i.cooldown > 0 {
        p.interaction_cooldowns.insert(i.grouping.to_string(), i.cooldown as i32);
    }
    store(host, &owner, entity, &p);
    true
}

/// The action effect `cobblemon:furfrou_trim` (data/cobblemon/action_effects/misc/furfrou_trim.json): the worn dye
/// picks the hair particles (twice, 0.2 s apart), then after 0.5 s more the particles, the trim and the dye's removal
/// (remove_cosmetic_item) run in finish_trim. Without a dye only the cosmetic removal runs, which does nothing.
fn furfrou_trim(host: &mut dyn ServerHost, entity: u32, p: &Pokemon) {
    if let Some((_, _, hair)) = trim_of(p) {
        for delay in [0, 4] {
            crate::particles::play(host, entity, &format!("cobblemon:poodle_hair_{hair}"), "middle", delay);
        }
    }
    TRIMMING.lock().unwrap().push((entity, 14));
}

/// Furfrou trim timelines waiting for their 0.7 s step: (entity, ticks left).
static TRIMMING: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);

fn trim_of(p: &Pokemon) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let dye = p.cosmetic_item.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
    TRIMS.iter().find(|(d, ..)| *d == dye)
}

/// furfrou_trim.json at 0.7 s, on the Pokémon as it is then.
fn finish_trim(host: &mut dyn ServerHost, entity: u32) {
    let Some((owner, mut p)) = load_any(host, entity) else { return };
    let Some(&(_, trim, hair)) = trim_of(&p) else { return };
    crate::particles::play(host, entity, &format!("cobblemon:poodle_hair_{hair}"), "middle", 0);
    crate::aspects::apply(&p.species.clone(), &mut p.aspects, "poodle_trim", Some(trim));
    crate::cosmetics::wear(&crate::cooking::host_fits(&*host), &mut p, String::new());
    store(host, &owner, entity, &p);
}

/// furfrou_trim.json's dye -> (poodle_trim choice, poodle_hair particle colour).
const TRIMS: [(&str, &str, &str); 16] = [
    ("magenta", "matron", "magenta"),
    ("pink", "heart", "pink"),
    ("lime", "dandy", "green"),
    ("blue", "pharaoh", "blue"),
    ("cyan", "la_reine", "cyan"),
    ("light_blue", "star", "light_blue"),
    ("red", "kabuki", "red"),
    ("orange", "diamond", "orange"),
    ("yellow", "debutante", "yellow"),
    ("brown", "cinnamon", "brown"),
    ("light_gray", "crusader", "light_gray"),
    ("purple", "lavender", "purple"),
    ("green", "matcha", "green"),
    ("black", "mourner", "black"),
    ("gray", "rocker", "gray"),
    ("white", "natural", "white"),
];

fn apply_effect(host: &mut dyn ServerHost, player: PlayerRef, entity: u32, p: &mut Pokemon, e: &Effect, infinite: bool) {
    match *e {
        Effect::Drop(item, lo, hi) => drop_at(host, entity, item, lo + rand(hi - lo + 1)),
        Effect::Give(item, lo, hi) => give(host, player, item, lo + rand(hi - lo + 1)),
        Effect::Shrink(n) => {
            let damageable = host.living(player.entity()).and_then(|l| l.hand_item(&*host, Hand::Main)).is_some_and(|s| ItemResource::of(&s).damageable(&*host));
            if damageable { hurt_tool(host, player, infinite, n) } else if !infinite { consume(host, player, n) }
        }
        Effect::Sound { id, source, around, distance, volume, pitch } => {
            // PlaySoundEffect always plays at the Pokémon, including owner-only sounds.
            let Some(e) = host.entity(entity) else { return };
            let (Some(level), Some(at)) = (e.level(&*host), e.position(&*host)) else { return };
            let Ok(bytes) = serde_json::to_vec(&(id, source.index(), at, volume, pitch)) else { return };
            let channel = mod_api::PayloadId(SOUND.into());
            if around {
                let near = crate::particles::around(at, distance);
                for recipient in host.players().server_players() {
                    let target = recipient.entity();
                    if target.level(&*host).is_some_and(|l| l.dimension() == level.dimension())
                        && target.position(&*host).is_some_and(&near) {
                        let _ = recipient.send_payload(host, &channel, mod_api::PayloadBytes(bytes.clone()));
                    }
                }
            } else {
                let _ = player.send_payload(host, &channel, mod_api::PayloadBytes(bytes));
            }
        }
        // The only 1.8.4 interaction script is Furfrou's `q.pokemon.run_action_effect('cobblemon:furfrou_trim')`.
        Effect::Script(script) => {
            if script.contains("cobblemon:furfrou_trim") {
                furfrou_trim(host, entity, p);
            } else {
                eprintln!("[cobblemon] interaction script not run: {script}");
            }
        }
    }
}

fn item_stack(host: &dyn ServerHost, id: &str, n: u32) -> Option<ItemStack> {
    let key = host.item_key(&Identifier::parse(id).ok()?)?;
    ItemStack::new(key, n.max(1))
}

fn give(host: &mut dyn ServerHost, player: PlayerRef, id: &str, n: u32) {
    if let Some(s) = item_stack(host, id, n) {
        let _ = player.give_stack(host, s);
    }
}

/// ItemEntity at the Pokémon's eyes - 0.3, 40 ticks' pickup delay (DropItemEffect; spawnAtLocation is close enough
/// for wool and tails).
fn drop_at(host: &mut dyn ServerHost, entity: u32, id: &str, n: u32) {
    let Some(stack) = item_stack(host, id, n) else { return };
    let Some(e) = host.entity(entity) else { return };
    let (Some(level), Some(at)) = (e.level(&*host), e.eye_position(&*host)) else { return };
    let _ = level.spawn_item(host, at[0], at[1] - 0.3, at[2], stack, 40);
}

fn sound_at(host: &mut dyn ServerHost, entity: u32, id: &str, source: SoundSource) {
    let Some(e) = host.entity(entity) else { return };
    let (Some(level), Some(at)) = (e.level(&*host), e.position(&*host)) else { return };
    level.play_sound(host, id, at, source, 1.0, 1.0);
}

/// stack.consume(n, player) on the main hand (callers skip it for infinite materials).
fn consume(host: &mut dyn ServerHost, player: PlayerRef, n: u32) {
    let Some(l) = host.living(player.entity()) else { return };
    if let Some(s) = l.hand_item(&*host, Hand::Main) {
        let _ = l.set_hand_item(host, Hand::Main, s.shrink(n));
    }
}

/// hurtAndBreak(n, player, MAINHAND): no wear in creative.
fn hurt_tool(host: &mut dyn ServerHost, player: PlayerRef, infinite: bool, n: u32) {
    if infinite {
        return;
    }
    if let Some(l) = host.living(player.entity()) {
        let _ = l.hurt_and_break(host, EquipmentSlot::MainHand, n as i32);
    }
}

/// ItemUtils.createFilledResult on the main hand: creative keeps the bowl and gets the result; a single bowl becomes
/// it; otherwise one bowl goes and the result is given.
fn fill(host: &mut dyn ServerHost, player: PlayerRef, stack: Option<ItemStack>, infinite: bool, result: ItemStack) {
    let Some(stack) = stack else { return };
    if infinite {
        let _ = player.give_stack(host, result);
        return;
    }
    let Some(l) = host.living(player.entity()) else { return };
    if stack.count() <= 1 {
        let _ = l.set_hand_item(host, Hand::Main, Some(result));
    } else {
        let _ = l.set_hand_item(host, Hand::Main, stack.shrink(1));
        let _ = player.give_stack(host, result);
    }
}

/// SuspiciousEffectHolder.tryGet(flower): FlowerBlock's effect and its duration in ticks (instant effects keep the
/// seconds, truncated). shortcut: the 1.21 flower table; re-read FlowerBlock if 26.3 changed a flower.
fn suspicious_stew(host: &dyn ServerHost, flower: &str) -> Option<ItemStack> {
    let (effect, ticks) = match flower.strip_prefix("minecraft:").unwrap_or(flower) {
        "dandelion" | "blue_orchid" => ("saturation", 0),
        "poppy" | "torchflower" => ("night_vision", 100),
        "allium" => ("fire_resistance", 80),
        "azure_bluet" => ("blindness", 160),
        "red_tulip" | "orange_tulip" | "white_tulip" | "pink_tulip" => ("weakness", 180),
        "oxeye_daisy" => ("regeneration", 160),
        "cornflower" => ("jump_boost", 120),
        "lily_of_the_valley" => ("poison", 240),
        "wither_rose" => ("wither", 160),
        // cobblemon:pep_up_flower: FlowerBlock(LEVITATION, 10F).
        "pep_up_flower" => ("levitation", 200),
        _ => return None,
    };
    let mut stack = item_stack(host, "minecraft:suspicious_stew", 1)?;
    let mut e = Compound::new();
    e.insert("id".into(), Tag::String(format!("minecraft:{effect}").as_str().into()));
    e.insert("duration".into(), Tag::Int(ticks));
    let mut patch = Compound::new();
    patch.insert("minecraft:suspicious_stew_effects".into(), Tag::List(vec![Tag::Compound(e)]));
    if let Err(err) = stack.apply_components(&patch) {
        eprintln!("[cobblemon] suspicious stew effects not written: {err:?}");
    }
    Some(stack)
}

/// Slowpoke tails regrow a second at a time on party Pokémon (interaction cooldowns count down in party::heal);
/// wild ones regrow in [`tick_wild`].
pub fn tick(host: &mut dyn ServerHost) {
    let due: Vec<u32> = {
        let mut q = TRIMMING.lock().unwrap();
        q.iter_mut().for_each(|t| t.1 = t.1.saturating_sub(1));
        let due = q.iter().filter(|t| t.1 == 0).map(|t| t.0).collect();
        q.retain(|t| t.1 > 0);
        due
    };
    for e in due {
        finish_trim(host, e);
    }
    let second = { let mut t = TICKS.lock().unwrap(); *t += 1; *t % 20 == 0 };
    if !second {
        return;
    }
    let players = host.players().server_players();
    for player in players {
        let mut team = party::load(host, player.uuid());
        let mut changed = vec![];
        for (slot, p) in team.iter_mut().enumerate() {
            if !species_has_feature(&p.species, SLOWPOKE_TAIL) {
                continue;
            }
            let s = tail_seconds(p);
            if s == 0 {
                continue;
            }
            let before = p.aspects.clone();
            set_tail(p, s - 1);
            if p.aspects != before {
                changed.push(slot);
            }
        }
        if !changed.is_empty() {
            party::save(host, player.uuid(), &team);
            for slot in changed {
                let p = &team[slot];
                if let Some(e) = sendout::entity_of(player.uuid(), &p.uuid) {
                    crate::render::publish(host, e, p, true);
                }
            }
        }
    }
}

/// SlowpokeTailRegrowthSpeciesFeature.onSecondPassed from the entity delegate ticker: wild Slowpoke regrow too.
pub fn tick_wild(host: &mut dyn ServerHost, wild: &[u32]) {
    static T: Mutex<u32> = Mutex::new(0);
    if { let mut t = T.lock().unwrap(); *t += 1; *t % 20 != 0 } {
        return;
    }
    for &e in wild {
        let Some(mut p) = party::entity_load(host, e) else { continue };
        let s = tail_seconds(&p);
        if s == 0 || !species_has_feature(&p.species, SLOWPOKE_TAIL) {
            continue;
        }
        let before = p.aspects.clone();
        set_tail(&mut p, s - 1);
        if p.aspects != before {
            party::entity_save(host, e, &p);
        }
    }
}

#[cfg(test)]
#[test]
fn tables_and_tails() {
    assert_eq!(data::SETS.len(), 167);
    assert_eq!(tail_aspects(0).collect::<Vec<_>>(), ["regrown-tail-3", "regrown-tail-2", "regrown-tail-1"]);
    assert_eq!(tail_aspects(500).collect::<Vec<_>>(), ["regrown-tail-1"]);
    assert_eq!(tail_aspects(TAIL_REGROWTH_SECONDS).count(), 0);
    assert_eq!(dye_color("minecraft:light_blue_dye"), Some("light_blue"));
    assert_eq!(dye_color("minecraft:bone_meal"), None);
    let rotom = data::SETS.iter().find(|s| s.species == "rotom").unwrap();
    assert_eq!(rotom.interactions[1].aspects, ["wash-appliance"]);
    let furfrou = data::SETS.iter().find(|s| s.species == "furfrou").unwrap();
    assert!(furfrou.interactions[0].effects.iter().any(|e| matches!(e, Effect::Script(s) if s.contains("cobblemon:furfrou_trim"))));
    assert_eq!(TRIMS.iter().find(|t| t.0 == "lime").map(|t| (t.1, t.2)), Some(("dandy", "green")));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("interactions::TAILS", TAILS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("interactions::FLOWER_FED", FLOWER_FED.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("interactions::TRIMMING", TRIMMING.lock().map_or(0, |g| g.len())));
}
