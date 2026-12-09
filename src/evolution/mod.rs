//! Cobblemon's evolutions and move learning: level_up evolutions (pending until the player accepts them from the
//! summary, Evolution.optional), item_interact evolutions (a stone used on one's sent-out Pokémon), friendship,
//! Rare Candy / EXP Candies, and BenchMovePacket's move swap. Evolution data is tools/gen_evolutions.py's data.rs.
pub mod client;
mod data;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{
    AttachmentCodec, AttachmentType, Compound, Hand, Holder, Host, IPayloadContext, IPayloadHandler, Identifier,
    InteractionResult, ItemStack, LevelRef, PayloadBytes, PayloadHandleError, RegistryEntry, ServerHost, SoundSource, Tag,
    Text,
};
use serde_json::Value;

use crate::battle::team::MoveSlot;
use crate::party::{self, move_data, sendout, species, Pokemon};

/// C→S: "evolve <uuid> <evolution id>", "bench <uuid> <old|-> <new|->".
pub const ACTION: &str = "cobblemon:evolution";
/// Cobblemon config maxPokemonFriendship.
#[allow(non_snake_case)]
fn MAX_FRIENDSHIP() -> u32 {
    crate::config::get().maxPokemonFriendship as u32
}
/// Candies' experience (CandyItem.Calculator): Rare Candy is the rest of the current level.
const CANDIES: &[(&str, u32)] = &[
    ("cobblemon:rare_candy", 0),
    ("cobblemon:exp_candy_xs", 100),
    ("cobblemon:exp_candy_s", 800),
    ("cobblemon:exp_candy_m", 3000),
    ("cobblemon:exp_candy_l", 10000),
    ("cobblemon:exp_candy_xl", 30000),
];
/// TimeRange's named ranges over the day time (0..24000).
const TIMES: &[(&str, &[(i64, i64)])] = &[
    ("any", &[(0, 23999)]),
    ("day", &[(23460, 23999), (0, 12541)]),
    ("night", &[(12542, 23459)]),
    ("morning", &[(23000, 23999), (0, 4999)]),
    ("noon", &[(5000, 6999)]),
    ("afternoon", &[(7000, 12999)]),
    ("evening", &[(13000, 16999)]),
    ("midnight", &[(17000, 18999)]),
    ("predawn", &[(19000, 22999)]),
    ("dawn", &[(22300, 23999), (0, 166)]),
    ("dusk", &[(11834, 13701)]),
    ("twilight", &[(11834, 13701), (22300, 23999), (0, 166)]),
];

fn data() -> &'static HashMap<String, Value> {
    static D: OnceLock<HashMap<String, Value>> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(data::DATA).unwrap_or_default())
}

pub fn base_friendship(species: &str) -> u32 {
    data().get(species).and_then(|v| v["friendship"].as_u64()).unwrap_or(50) as u32
}

pub fn evolutions(species: &str) -> impl Iterator<Item = &'static Value> {
    data().get(species).and_then(|v| v["evolutions"].as_array()).into_iter().flatten().filter(|e| result(e).is_some())
}

pub fn evolution(species: &str, id: &str) -> Option<&'static Value> {
    evolutions(species).find(|e| e["id"] == id)
}

/// The species an evolution makes (the first word of its result properties; `apply_result` does the rest).
pub fn result(e: &'static Value) -> Option<&'static str> {
    e["result"].as_str()?.split_whitespace().next().filter(|s| species(s).is_some())
}

/// AlphaLevelMatchingSensor.minimumEvolutionLevel: over the evolutions into `species`, the lowest of their highest
/// `level` requirement (1 without one); None when nothing evolves into it.
pub fn level_requirement_into(species: &str) -> Option<u32> {
    let level = |e: &Value| e["requirements"].as_array().into_iter().flatten().filter(|r| r["variant"] == "level").filter_map(|r| r["minLevel"].as_u64()).max().unwrap_or(1).max(1) as u32;
    data().values().flat_map(|v| v["evolutions"].as_array().into_iter().flatten()).filter(|e| e["result"].as_str().and_then(|r| r.split_whitespace().next()) == Some(species)).map(level).min()
}

/// Pokemon.relearnableMoves: level-up moves up to its level and benched moves, minus the moveset.
pub fn relearnable(p: &Pokemon) -> Vec<String> {
    let level = p.data().map_or(&[][..], |s| &s.level_moves[..]).iter().filter(|(l, _)| *l <= p.level).map(|(_, m)| m);
    let mut out: Vec<String> = vec![];
    for m in level.chain(&p.benched) {
        if move_data(m).is_some() && !out.contains(m) && !p.moves.iter().any(|x| x.id == *m) {
            out.push(m.clone());
        }
    }
    out
}

/// Where requirements look at the world: the owner's level and position, and the rest of the party.
struct World<'a> {
    level: Option<(LevelRef, &'a dyn Host)>,
    pos: [i32; 3],
    party: &'a [Pokemon],
    player: u128,
}

fn world<'a>(host: &'a dyn Host, player: u128, party: &'a [Pokemon]) -> World<'a> {
    let p = host.player(player);
    let pos = p.and_then(|p| p.entity().position(host)).map_or([0; 3], |p| p.map(|v| v.floor() as i32));
    World { level: p.and_then(|p| p.level(host)).map(|l| (l, host)), pos, party, player }
}

/// Membership of `id` in registry `registry`'s tag `tag` (no `#`).
fn in_tag(host: &dyn Host, registry: &str, id: &str, tag: &str) -> bool {
    let (Ok(reg), Ok(id)) = (Identifier::parse(registry), Identifier::parse(id)) else { return false };
    host.registry_entry_in_tag(&RegistryEntry::new(reg, id), tag).unwrap_or(false)
}

/// RegistryLikeCondition.fits: `#tag` or an id.
fn fits(host: Option<&dyn Host>, registry: &str, cond: &str, id: &str) -> bool {
    match cond.strip_prefix('#') {
        Some(tag) => host.is_some_and(|h| in_tag(h, registry, id, tag)),
        None => cond == id,
    }
}

/// Stats.getStat(path) as a stat slot, for the permanent stats.
fn stat_slot(name: &str) -> Option<usize> {
    ["hp", "attack", "defence", "special_attack", "special_defence", "speed"].iter().position(|s| *s == name)
}

/// PokemonProperties.parse(target).matches(p).
fn props_match(target: &str, p: &Pokemon) -> bool {
    crate::properties::Properties::parse(target).matches(p)
}

/// One EvolutionRequirement. Unported variants (structure, stat_compare...) fail.
fn passes(r: &Value, p: &Pokemon, w: &World) -> bool {
    let n = |k: &str| r[k].as_u64().map(|v| v as u32);
    match r["variant"].as_str().unwrap_or("") {
        "level" => p.level >= n("minLevel").unwrap_or(1) && p.level <= n("maxLevel").unwrap_or(u32::MAX),
        "friendship" => p.friendship >= n("amount").unwrap_or(0),
        "time_range" => {
            let Some(t) = w.level.and_then(|(l, h)| l.day_time(h)).map(|t| t.rem_euclid(24000)) else { return false };
            let range = r["range"].as_str().unwrap_or("any");
            TIMES.iter().find(|(k, _)| *k == range).is_some_and(|(_, rs)| rs.iter().any(|(a, b)| (*a..=*b).contains(&t)))
        }
        "held_item" => {
            let cond = r["itemCondition"].as_str().unwrap_or("");
            !p.held_item.is_empty() && fits(w.level.map(|(_, h)| h), "minecraft:item", cond, &p.held_item)
        }
        "structure" => {
            // shortcut: engine-blocked: the structures holding the owner's position (structures_at), where Cobblemon takes every
            // structure the chunk refers to; upgrade if the SDK exposes chunk structure references.
            let Some((l, h)) = w.level else { return false };
            let here: Vec<String> = l.structures_at(h, w.pos).unwrap_or_default().into_iter().map(|s| s.structure).collect();
            let any = |k: &str| r[k].as_str().map(|c| here.iter().any(|s| fits(Some(h), "minecraft:worldgen/structure", c, s)));
            any("structureCondition").unwrap_or(true) && !any("structureAnticondition").unwrap_or(false)
        }
        "stat_compare" | "stat_equal" => {
            let (a, b) = if r["variant"] == "stat_compare" { ("highStat", "lowStat") } else { ("statOne", "statTwo") };
            let (Some(a), Some(b)) = (stat_slot(r[a].as_str().unwrap_or("attack")), stat_slot(r[b].as_str().unwrap_or("defence"))) else {
                return false;
            };
            let st = p.stats();
            if r["variant"] == "stat_compare" { st[a] > st[b] } else { st[a] == st[b] }
        }
        "property_range" => {
            let (lo, hi) = r["range"].as_str().and_then(|x| x.split_once('-')).map_or((0, 256), |(a, b)| (a.parse().unwrap_or(0), b.parse().unwrap_or(256)));
            let v = p.int_features.get(r["feature"].as_str().unwrap_or("")).copied().unwrap_or(0);
            (lo..=hi).contains(&v)
        }
        "blocks_traveled" => p.int_features.get("blocks_traveled").copied().unwrap_or(0) as u32 >= n("amount").unwrap_or(0),
        "defeat" | "use_move" => {
            let key = if r["variant"] == "defeat" { r["target"].as_str() } else { r["move"].as_str() };
            let kind = r["variant"].as_str().unwrap_or("");
            p.evolution_progress.iter().any(|(k, t, a)| k == kind && key.is_some_and(|x| x.eq_ignore_ascii_case(t)) && *a >= n("amount").unwrap_or(1))
        }
        "advancement" => r["requiredAdvancement"].as_str().is_some_and(|a| has_advancement(w.player, a)),
        "moon_phase" => {
            // MoonPhase.ofWorld: world.moonPhase, (day time / 24000) % 8, in FULL_MOON.. order.
            const PHASES: [&str; 8] = ["FULL_MOON", "WANING_GIBBOUS", "THIRD_QUARTER", "WANING_CRESCENT", "NEW_MOON", "WAXING_CRESCENT", "FIRST_QUARTER", "WAXING_GIBBOUS"];
            let Some(t) = w.level.and_then(|(l, h)| l.day_time(h)) else { return false };
            r["moonPhase"].as_str().unwrap_or("FULL_MOON") == PHASES[(t.div_euclid(24000).rem_euclid(8)) as usize]
        }
        "has_move" => p.moves.iter().any(|m| r["move"] == m.id.as_str()),
        "has_move_type" => p.moves.iter().any(|m| move_data(&m.id).is_some_and(|d| r["type"] == d.kind.as_str())),
        "party_member" => {
            let target = r["target"].as_str().unwrap_or("");
            w.party.iter().any(|o| o.uuid != p.uuid && props_match(target, o)) == r["contains"].as_bool().unwrap_or(true)
        }
        "properties" => props_match(r["target"].as_str().unwrap_or(""), p),
        "negate" => !passes(&r["inner"], p, w),
        "biome" => {
            let is = |c: &Value| c.as_str().map(|c| in_biome(w, c));
            is(&r["biomeCondition"]).unwrap_or(true) && !is(&r["biomeAnticondition"]).unwrap_or(false)
        }
        "weather" => {
            let Some((l, h)) = w.level else { return false };
            let ok = |k: &str, now: Option<bool>| r[k].as_bool().is_none_or(|want| now == Some(want));
            ok("isRaining", l.is_raining(h)) && ok("isThundering", l.is_thundering(h))
        }
        _ => false,
    }
}

fn in_biome(w: &World, cond: &str) -> bool {
    let Some((level, h)) = w.level else { return false };
    let Some(biome) = level.biome_at(h, w.pos) else { return false };
    match cond.strip_prefix('#') {
        Some(tag) => level.biome_in_tag(h, &biome, tag).unwrap_or(false),
        None => biome == cond,
    }
}

fn all_pass(e: &Value, p: &Pokemon, w: &World) -> bool {
    e["requirements"].as_array().is_none_or(|rs| rs.iter().all(|r| passes(r, p, w)))
}

fn tell(host: &mut dyn ServerHost, player: u128, t: Text) {
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t);
    }
}

fn sound(host: &mut dyn ServerHost, player: u128, id: &str) {
    if let Some(p) = host.player(player) {
        p.play_sound(host, id, SoundSource::Players, 1.0, 1.0);
    }
}

fn move_name(m: &str) -> Text {
    Text::translate(format!("cobblemon.move.{m}"), vec![])
}

/// Evolution.forceEvolve: a sent-out Pokémon plays the 12 s evolution (the result at 11.2 s, the message at 12 s,
/// `tick_animations`); one in its ball evolves at once.
pub fn evolve(host: &mut dyn ServerHost, player: u128, party: &mut [Pokemon], i: usize, e: &'static Value) {
    if result(e).is_none() {
        return;
    }
    let uuid = party[i].uuid.clone();
    if sendout::entity_of(player, &uuid).is_some() {
        let mut anims = ANIMS.lock().unwrap();
        if !anims.iter().any(|a| a.uuid == uuid) {
            party[i].pending.clear();
            let id = e["id"].as_str().unwrap_or("").to_string();
            anims.push(Anim { player, uuid, species: party[i].species.clone(), id, ticks: 0 });
        }
        return;
    }
    let old_name = party[i].name();
    sound(host, player, "cobblemon:evolution.ui");
    evolution_method(host, player, party, i, e);
    let new_name = party[i].name();
    tell(host, player, Text::translate("cobblemon.ui.evolve.into", vec![old_name, new_name]));
    let (uuid, to) = (party[i].uuid.clone(), party[i].species.clone());
    sendout::respawn(host, player, &uuid, &to);
}

/// A sent-out Pokémon's evolution in progress.
struct Anim {
    player: u128,
    uuid: String,
    species: String,
    id: String,
    ticks: u32,
}

static ANIMS: Mutex<Vec<Anim>> = Mutex::new(vec![]);

fn animating(uuid: &str) -> bool {
    ANIMS.lock().unwrap().iter().any(|a| a.uuid == uuid)
}

/// The forceEvolve timeline, every server tick: after 1 s the evolution animation (its sound), at 11.2 s
/// evolutionMethod, at 12 s the cry and "evolved into".
/// shortcut: engine-blocked: the evolved Pokémon is a new entity (sendout::respawn) at 11.2 s, where Cobblemon changes
/// the species of the same one: each species is its own entity type here and no host call changes an entity's type.
/// The animation is over by then and its remaining particles stay where they were.
fn tick_animations(host: &mut dyn ServerHost) {
    let mut done = vec![];
    let mut steps = vec![];
    {
        let mut anims = ANIMS.lock().unwrap();
        for (k, a) in anims.iter_mut().enumerate() {
            a.ticks += 1;
            match a.ticks {
                20 | 224 | 240 => steps.push((a.player, a.uuid.clone(), a.species.clone(), a.id.clone(), a.ticks)),
                _ => {}
            }
            if a.ticks >= 240 {
                done.push(k);
            }
        }
        for k in done.into_iter().rev() {
            anims.remove(k);
        }
    }
    for (player, uuid, species, id, t) in steps {
        match t {
            20 => {
                if let Some(e) = sendout::entity_of(player, &uuid).and_then(|e| host.entity(e)) {
                    e.play_sound(host, "cobblemon:evolution.full", 1.0, 1.0);
                    crate::render::play_evolution(host, e.id());
                }
            }
            224 => {
                let mut party = party::load(host, player);
                let Some(i) = party.iter().position(|p| p.uuid == uuid && p.species == species) else { continue };
                let Some(e) = evolution(&party[i].form_key(), &id) else { continue };
                evolution_method(host, player, &mut party, i, e);
                let to = party[i].species.clone();
                party::save(host, player, &party);
                sendout::respawn(host, player, &uuid, &to);
            }
            _ => {
                let party = party::load(host, player);
                let Some(p) = party.iter().find(|p| p.uuid == uuid) else { continue };
                let old = Text::translate(format!("cobblemon.species.{species}.name"), vec![]);
                tell(host, player, Text::translate("cobblemon.ui.evolve.into", vec![old, p.name()]));
                let mut party = party;
                if let Some(i) = party.iter().position(|p| p.uuid == uuid) {
                    if check(host, player, &mut party, i) {
                        party::save(host, player, &party);
                    }
                }
            }
        }
    }
}

/// result.apply: the species, then the result's other properties (feature words such as `alolan` or
/// `vivillon_wings=modern`, and a gender), then PokemonProperties.apply for every other key. Feature aspects the
/// new species also has carry over.
pub fn apply_result(p: &mut Pokemon, e: &Value) {
    let words: Vec<&str> = e["result"].as_str().unwrap_or("").split_whitespace().collect();
    let Some(to) = words.first().copied() else { return };
    let mut aspects = crate::aspects::defaults(to);
    for a in &p.aspects {
        crate::aspects::apply(to, &mut aspects, a, None);
    }
    for w in &words[1..] {
        match w.split_once('=') {
            _ if ["male", "female", "genderless"].contains(w) => p.gender = match *w { "male" => "M", "female" => "F", _ => "N" }.into(),
            Some((k, v)) => {
                crate::aspects::apply(to, &mut aspects, k, Some(v));
            }
            None => {
                crate::aspects::apply(to, &mut aspects, w, None);
            }
        }
    }
    p.species = to.into();
    p.aspects = aspects;
    let mut rest = crate::properties::Properties::parse(e["result"].as_str().unwrap_or(""));
    rest.species = None;
    rest.gender = None;
    rest.features.retain(|(k, v)| crate::gilded::int_feature(k, v.as_deref()).is_some());
    rest.apply(p);
    // EvolutionProgress.shouldKeep: only progress the new species' evolutions still count.
    let keep: Vec<(String, String)> = evolutions(&p.form_key())
        .flat_map(|e| e["requirements"].as_array().into_iter().flatten())
        .filter_map(|r| Some((r["variant"].as_str()?.to_string(), r["target"].as_str().or(r["move"].as_str())?.to_lowercase())))
        .collect();
    p.evolution_progress.retain(|(k, t, _)| keep.contains(&(k.clone(), t.to_lowercase())));
}

/// Evolution.evolutionMethod: becomes the result keeping its HP ratio and ability slot, learns the moves it could
/// relearn plus the evolution's own (moveset if there's room, else benched).
fn evolution_method(host: &mut dyn ServerHost, player: u128, party: &mut [Pokemon], i: usize, e: &'static Value) {
    let Some(to) = result(e) else { return };
    crate::advancements::on_evolve(host, player, &party[i], to);
    let p = &mut party[i];
    let prev = relearnable(p);
    let (before, ratio) = (p.data(), p.hp as f32 / p.max_hp().max(1) as f32);
    apply_result(p, e);
    p.form_changed(before, ratio);
    p.hp = if p.hp == 0 { 0 } else { ((ratio * p.max_hp() as f32).round() as u32).clamp(1, p.max_hp()) };
    let own = e["learnableMoves"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from);
    for m in prev.clone().into_iter().chain(own) {
        let Some(d) = move_data(&m) else { continue };
        if p.moves.iter().any(|x| x.id == m) {
            continue;
        }
        if p.moves.len() < 4 {
            p.moves.push(MoveSlot { id: m.clone(), pp: d.pp, max_pp: d.pp });
            if !prev.contains(&m) {
                let t = Text::translate("cobblemon.experience.learned_move", vec![p.name(), move_name(&m)]);
                tell(host, player, t);
            }
        } else if !p.benched.contains(&m) {
            p.benched.push(m);
        }
    }
    p.pending.clear();
    shed(host, player, party, i, e);
    if !matches!(host.player(player).and_then(|p| p.level(&*host)).map(|l| l.game_rule(&*host, "cobblemon:do_pokemon_loot")), Some(Ok(Some(mod_api::GameRuleValue::Bool(false))))) {
        evolution_drops(host, player, party, i, e);
    }
}

/// Shed Pokémon waiting for the party: added on the next tick, after the evolving party is saved.
static SHEDS: Mutex<Vec<(u128, Pokemon)>> = Mutex::new(vec![]);

/// Evolution.shed: a copy of the evolved Pokémon, without its held item, becomes the shedder (Shedinja) in the owner's
/// party, for the last Poké Ball in their inventory (none taken with infinite materials) and a free party slot.
fn shed(host: &mut dyn ServerHost, player: u128, party: &[Pokemon], i: usize, e: &Value) {
    let Some(to) = e["shedder"].as_str() else { return };
    let Some(pr) = host.player(player) else { return };
    let ball = if pr.has_infinite_materials(&*host) == Some(true) {
        None
    } else {
        let slots = pr.inventory_slots(&*host).unwrap_or_default();
        let Some(b) = slots.into_iter().filter(|(_, s)| in_tag(&*host, "minecraft:item", &s.item().id(&*host), "cobblemon:poke_balls")).last() else { return };
        Some(b)
    };
    if party.len() >= party::PARTY_SIZE {
        return;
    }
    let mut s = party[i].clone();
    s.uuid = party::new_uuid();
    s.set_held_item("", false);
    crate::properties::Properties::parse(to).apply(&mut s);
    s.caught_ball = ball.as_ref().map_or("cobblemon:poke_ball".into(), |(_, b)| b.item().id(&*host).to_string());
    let from = species_before(e, &party[i]);
    SHEDS.lock().unwrap().push((player, s));
    crate::advancements::on_shed(host, player, &from, to);
    if let Some((slot, mut b)) = ball {
        let _ = b.set_count(b.count() - 1);
        let _ = pr.set_inventory_slot(host, slot, (b.count() > 0).then_some(b));
    }
}

/// preEvolution's species: the one whose evolution `e` is (the id's first part, `nincada_ninjask`).
fn species_before(e: &Value, p: &Pokemon) -> String {
    e["id"].as_str().and_then(|id| id.split('_').next()).filter(|s| species(s).is_some()).unwrap_or(&p.species).to_string()
}

/// Evolution.drops (EvolutionItemDropEntry: entries whose requirements the evolved Pokémon meets) by the config's
/// defaultDropItemMethod: at the sent-out entity, else at the owner; on the owner; or into the inventory.
fn evolution_drops(host: &mut dyn ServerHost, player: u128, party: &[Pokemon], i: usize, e: &'static Value) {
    let Some(d) = e.get("drops") else { return };
    let w = world(&*host, player, party);
    let range = |v: &Value| match v {
        Value::Number(n) => n.as_u64().map(|n| (n as u32, n as u32)),
        Value::String(s) => s.split_once('-').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))).or(s.parse().ok().map(|n| (n, n))),
        _ => None,
    };
    let entries = d["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["requirements"].as_array().is_none_or(|rs| rs.iter().all(|r| passes(r, &party[i], &w))))
        .filter_map(|x| {
            Some(party::drops::Entry {
                item: x["item"].as_str()?,
                percentage: x["percentage"].as_f64().unwrap_or(100.0) as f32,
                quantity: x["quantity"].as_u64().unwrap_or(1) as u32,
                range: range(&x["quantityRange"]),
                max_selectable: x["maxSelectableTimes"].as_u64().unwrap_or(1) as u32,
            })
        })
        .collect();
    let t = party::drops::Table { aspects: vec![], amount: range(&d["amount"]).unwrap_or((1, 1)), entries };
    let mut roll = |n: u32| party::rand(n);
    let picks: Vec<(&str, u32)> = party::drops::get_drops(&t, &mut roll).into_iter().map(|x| (x.item, party::drops::count(x, &mut roll))).collect();
    let Some(pr) = host.player(player) else { return };
    let (Some(level), Some(owner_at)) = (pr.level(&*host), pr.entity().position(&*host)) else { return };
    let entity_at = sendout::entity_of(player, &party[i].uuid).and_then(|id| host.entity(id)).and_then(|en| en.position(&*host));
    let at = entity_at.unwrap_or(owner_at);
    let in_lava = level.block_state(&*host, at.map(|v| v.floor() as i32)).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("minecraft:lava"));
    let cfg = crate::config::get();
    let method = if in_lava { "to-inventory" } else { cfg.defaultDropItemMethod.as_str() };
    for (item, n) in picks {
        let Some(key) = Identifier::parse(item).ok().and_then(|id| host.item_key(&id)) else {
            eprintln!("[cobblemon] Unable to load drop item: {item}");
            continue;
        };
        let Some(stack) = ItemStack::new(key, n) else { continue };
        match method {
            "on-player" => _ = level.spawn_item(host, owner_at[0], owner_at[1], owner_at[2], stack, 10),
            // player.addItem: what fits goes in, the rest is lost (creative keeps nothing back); drop.item.full when
            // not all of it went in.
            "to-inventory" => {
                let name = crate::items::item_name(&*host, item);
                let creative = pr.has_infinite_materials(&*host) == Some(true);
                let fit = if creative { n } else { n.min(inventory_room(&*host, pr, &stack)) };
                let given = fit > 0 && ItemStack::new(key, fit).is_some_and(|s| pr.give_stack(host, s).is_ok());
                let succeeded = fit == n && (given || creative);
                if cfg.announceDropItems {
                    let t = if succeeded {
                        Text::translate("cobblemon.drop.item.inventory", vec![Text::literal(n.to_string()), name.with_style(crate::battle::ui::style(false, false, Some("#55FF55")))])
                    } else {
                        Text::translate("cobblemon.drop.item.full", vec![name]).with_style(crate::battle::ui::style(false, false, Some("#FF5555")))
                    };
                    tell(host, player, t);
                }
            }
            _ => _ = level.spawn_item(host, at[0], at[1], at[2], stack, 10),
        }
    }
}

/// How many of `stack` Inventory.add takes: the room left in matching stacks (main inventory and off hand) and in
/// empty main slots.
fn inventory_room(host: &dyn ServerHost, pr: mod_api::PlayerRef, stack: &ItemStack) -> u32 {
    let max = host.max_stack_size(stack.item()).unwrap_or(64);
    let slots = pr.inventory_slots(host).unwrap_or_default();
    let used = slots.iter().filter(|(i, _)| *i < 36).count() as u32;
    let merge: u32 = slots.iter().filter(|(i, s)| (*i < 36 || *i == 40) && s.item() == stack.item() && s.same_components(stack)).map(|(_, s)| max.saturating_sub(s.count())).sum();
    merge + (36 - used.min(36)) * max
}

/// UseMoveEvolutionProgress (MoveInstruction): a move used in battle counts toward use_move requirements.
pub fn on_use_move(p: &mut Pokemon, mv: &str) {
    let used = evolutions(&p.form_key()).flat_map(|e| e["requirements"].as_array().into_iter().flatten()).any(|r| r["variant"] == "use_move" && r["move"] == mv);
    if used {
        bump(p, "use_move", mv);
    }
}

/// DefeatEvolutionProgress (PokemonBattle's experience pass): a fainted opponent this Pokémon faced counts for each
/// defeat requirement whose target it matches.
pub fn on_defeat(p: &mut Pokemon, fainted: &Pokemon) {
    let targets: Vec<&str> = evolutions(&p.form_key())
        .flat_map(|e| e["requirements"].as_array().into_iter().flatten())
        .filter(|r| r["variant"] == "defeat")
        .filter_map(|r| r["target"].as_str())
        .filter(|t| props_match(t, fainted))
        .collect();
    for t in targets {
        bump(p, "defeat", t);
    }
}

fn bump(p: &mut Pokemon, kind: &str, key: &str) {
    match p.evolution_progress.iter_mut().find(|(k, t, _)| k == kind && t.eq_ignore_ascii_case(key)) {
        Some((_, _, a)) => *a += 1,
        None => p.evolution_progress.push((kind.into(), key.into(), 1)),
    }
}

// ---- advancement requirements: the player's completed advancements that evolutions ask for ------------------------

// shortcut: engine-blocked: kept from player_advancement_done in the player's data (the SDK can't read a player's advancement
// progress); advancements finished before this mod tracked them don't count until done again.
static DONE: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "evolution_advancements",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};
static DONE_CACHE: Mutex<Option<HashMap<u128, HashSet<String>>>> = Mutex::new(None);

fn has_advancement(player: u128, id: &str) -> bool {
    DONE_CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&player)).is_some_and(|s| s.contains(id))
}

fn load_done(host: &mut dyn ServerHost, player: u128) {
    if DONE_CACHE.lock().unwrap().get_or_insert_default().contains_key(&player) {
        return;
    }
    let c = DONE.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default();
    let set = match c.get(&"done".into()) {
        Some(Tag::String(s)) => s.to_string_lossy().split(',').filter(|x| !x.is_empty()).map(String::from).collect(),
        _ => HashSet::new(),
    };
    DONE_CACHE.lock().unwrap().get_or_insert_default().insert(player, set);
}

/// Hooks::player_advancement_done.
pub fn advancement_done(host: &mut dyn ServerHost, player: u128, advancement: &str) {
    let wanted = data().values().flat_map(|v| v["evolutions"].as_array().into_iter().flatten())
        .flat_map(|e| e["requirements"].as_array().into_iter().flatten())
        .any(|r| r["requiredAdvancement"] == advancement);
    if !wanted {
        return;
    }
    load_done(host, player);
    let text = {
        let mut g = DONE_CACHE.lock().unwrap();
        let set = g.get_or_insert_default().entry(player).or_default();
        set.insert(advancement.to_string());
        set.iter().cloned().collect::<Vec<_>>().join(",")
    };
    let mut c = Compound::new();
    c.insert("done".into(), Tag::String(text.as_str().into()));
    if let Err(e) = DONE.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] evolution advancements not saved: {e:?}");
    }
}

// ---- blocks traveled (PokemonEntity.updateBlocksTraveled) ------------------------------------------------------

/// Sent-out Pokémon whose species counts blocks: party uuid → (player, last block position).
static WALKERS: Mutex<Option<HashMap<String, (u128, Option<[i32; 3]>, i32)>>> = Mutex::new(None);

pub fn counts_blocks(species: &str) -> bool {
    evolutions(species).flat_map(|e| e["requirements"].as_array().into_iter().flatten()).any(|r| r["variant"] == "blocks_traveled")
}

/// Every tick: the squared block distance each walker moved, unless riding or falling.
fn tick_walkers(host: &mut dyn ServerHost) {
    let mut g = WALKERS.lock().unwrap();
    for (uuid, (player, last, gained)) in g.get_or_insert_default().iter_mut() {
        let Some((id, e)) = sendout::entity_of(*player, uuid).and_then(|id| Some((id, host.entity(id)?))) else { *last = None; continue };
        let Some(pos) = e.position(&*host).map(|p| p.map(|v| v.floor() as i32)) else { continue };
        let still = e.is_passenger(&*host) == Some(true) || falling(&*host, e, id, uuid);
        if let (Some(l), false) = (*last, still) {
            let d: i32 = (0..3).map(|k| (pos[k] - l[k]) * (pos[k] - l[k])).sum();
            *gained += d;
        }
        *last = Some(pos);
    }
}

/// Last Y and blocks fallen per walker: Entity.fallDistance, grown by each downward move off the ground and
/// reset on the ground or in water (engine-blocked: EntityRef has a fall-distance setter but no getter).
static FALLEN: Mutex<Option<HashMap<String, (f64, f64)>>> = Mutex::new(None);

/// PokemonEntity.isFalling: fallDistance > 0, air below and not flying.
fn falling(host: &dyn ServerHost, e: mod_api::EntityRef, id: u32, uuid: &str) -> bool {
    let Some(p) = e.position(host) else { return false };
    let mut g = FALLEN.lock().unwrap();
    let (last_y, fallen) = g.get_or_insert_default().entry(uuid.to_owned()).or_insert((p[1], 0.0));
    *fallen = fall_step(*fallen, *last_y, p[1], e.on_ground(host) == Some(true) || e.is_in_water(host) == Some(true));
    *last_y = p[1];
    let below = [p[0].floor() as i32, p[1].floor() as i32 - 1, p[2].floor() as i32];
    let air = e.level(host).and_then(|l| l.block_state(host, below)).and_then(|s| host.block_state_string(s))
        .is_some_and(|s| matches!(s.split('[').next(), Some("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")));
    *fallen > 0.0 && air && !crate::ai::flying(id)
}

/// Entity.checkFallDamage's fallDistance: zero when grounded (or in water), else grown by a downward move.
fn fall_step(fallen: f64, last_y: f64, y: f64, grounded: bool) -> f64 {
    if grounded { 0.0 } else if y < last_y { fallen + (last_y - y) } else { fallen }
}

#[cfg(test)]
mod fall_test {
    #[test]
    fn steps() {
        assert_eq!(super::fall_step(0.0, 10.0, 9.5, false), 0.5);
        assert_eq!(super::fall_step(0.5, 9.5, 9.7, false), 0.5);
        assert_eq!(super::fall_step(2.0, 9.0, 8.0, true), 0.0);
    }
}

/// TradeEvolution.attemptEvolution's test after a trade: the first trade evolution whose requiredContext matches
/// what it was traded for (empty matches anything) and whose requirements pass for its new owner.
pub fn trade_evolution(host: Option<&dyn Host>, player: u128, p: &Pokemon, other: &Pokemon) -> Option<&'static Value> {
    let party = std::slice::from_ref(p);
    let w = match host {
        Some(h) => world(h, player, party),
        None => World { level: None, pos: [0; 3], party, player },
    };
    evolutions(&p.form_key()).filter(|e| e["variant"] == "trade").find(|e| {
        e["requiredContext"].as_str().is_none_or(|c| c.is_empty() || props_match(c, other)) && all_pass(e, p, &w)
    })
}

/// StandardExperienceCalculator's evolutionMultiplier: some evolution of `p` has a level requirement and all of its
/// requirements pass now. `host` None: world-dependent requirements fail.
pub fn could_level_evolve(host: Option<&dyn Host>, player: u128, party: &[Pokemon], p: &Pokemon) -> bool {
    let w = match host {
        Some(h) => world(h, player, party),
        None => World { level: None, pos: [0; 3], party, player },
    };
    evolutions(&p.form_key()).any(|e| {
        e["requirements"].as_array().is_some_and(|rs| rs.iter().any(|r| r["variant"] == "level")) && all_pass(e, p, &w)
    })
}

/// Evolution.evolve: the held item goes when the evolution consumes it (TradeEvolution's default), then it waits
/// for the player (optional, the default) or happens at once.
pub fn start(host: &mut dyn ServerHost, player: u128, party: &mut [Pokemon], i: usize, e: &'static Value) {
    if e["consumeHeldItem"].as_bool().unwrap_or(true) {
        party[i].set_held_item("", true);
    }
    if !e["optional"].as_bool().unwrap_or(true) {
        return evolve(host, player, party, i, e);
    }
    let id = e["id"].as_str().unwrap_or("").to_string();
    if !party[i].pending.contains(&id) {
        party[i].pending.push(id);
        sound(host, player, "cobblemon:evolution.notification");
    }
}

/// PassiveEvolution checks for one Pokémon: level_up evolutions that now pass become pending (or happen at once
/// when not optional); non-permanent pending ones that stopped passing are dropped. True when it changed.
fn check(host: &mut dyn ServerHost, player: u128, party: &mut [Pokemon], i: usize) -> bool {
    let mut changed = false;
    if animating(&party[i].uuid) {
        return false;
    }
    for _ in 0..3 {
        // A fresh evolution may pass its own level_up checks at once (Bulbasaur given at 40 → Venusaur).
        let w_party = party.to_vec();
        let w = world(&*host, player, &w_party);
        let p = &party[i];
        let mut add = None;
        let mut drop = vec![];
        for e in evolutions(&p.form_key()).filter(|e| e["variant"] == "level_up") {
            let id = e["id"].as_str().unwrap_or("").to_string();
            let ok = all_pass(e, p, &w);
            let pending = p.pending.contains(&id);
            if ok && !pending && add.is_none() {
                add = Some((e, id));
            } else if !ok && pending && !e["permanent"].as_bool().unwrap_or(false) {
                drop.push(id);
            }
        }
        if !drop.is_empty() {
            party[i].pending.retain(|x| !drop.contains(x));
            changed = true;
        }
        let Some((e, id)) = add else { break };
        changed = true;
        if e["optional"].as_bool().unwrap_or(true) {
            party[i].pending.push(id);
            sound(host, player, "cobblemon:evolution.notification");
            continue;
        }
        evolve(host, player, party, i, e);
    }
    changed
}

/// Pokemon.exchangeMove: forget (new None, keeps one move), learn into an empty slot (0 PP), or swap keeping the PP
/// ratio; the move left goes to the bench. `new` must be relearnable.
pub fn exchange_move(p: &mut Pokemon, old: Option<&str>, new: Option<&str>) -> bool {
    if new.is_some_and(|n| !relearnable(p).iter().any(|r| r == n)) {
        return false;
    }
    let at = old.and_then(|o| p.moves.iter().position(|m| m.id == o));
    match (at, new.and_then(|n| move_data(n).map(|d| (n, d)))) {
        (Some(i), None) if p.moves.len() > 1 => {
            let m = p.moves.remove(i);
            if !p.benched.contains(&m.id) {
                p.benched.push(m.id);
            }
        }
        (None, Some((n, d))) if old.is_none() && p.moves.len() < 4 => {
            p.moves.push(MoveSlot { id: n.into(), pp: 0, max_pp: d.pp });
            p.benched.retain(|b| b != n);
        }
        (Some(i), Some((n, d))) => {
            let m = &p.moves[i];
            let pp = (m.pp as f32 / m.max_pp.max(1) as f32 * d.pp as f32).round() as u32;
            let gone = std::mem::replace(&mut p.moves[i], MoveSlot { id: n.into(), pp, max_pp: d.pp });
            p.benched.retain(|b| b != n);
            if !p.benched.contains(&gone.id) {
                p.benched.push(gone.id);
            }
        }
        _ => return false,
    }
    true
}

/// Levels gained with a player raise friendship (LEVEL_UP_FRIENDSHIP_CALCULATOR): +3 under 100, +2 under 200.
pub fn level_up_friendship(p: &mut Pokemon, levels: u32) {
    for _ in 0..levels {
        let add = match p.friendship {
            0..=99 => 3,
            100..=199 => 2,
            _ => 0,
        };
        let before = p.friendship;
        p.friendship = (p.friendship + add).min(MAX_FRIENDSHIP());
        crate::ball::earned_friendship(p, before);
    }
}

/// CandyItem: experience for a candy id on this Pokémon, None for other items.
fn candy_exp(item: &str, p: &Pokemon) -> Option<u32> {
    let &(_, xp) = CANDIES.iter().find(|(id, _)| *id == item)?;
    Some(if xp > 0 { xp } else { party::exp_for(p.exp_group(), p.level + 1).saturating_sub(p.exp) })
}

/// Uses one of `stack` from the player's `hand` on party slot `i`: a candy, or an item_interact evolution item.
fn use_item(host: &mut dyn ServerHost, player: u128, hand: Hand, stack: &ItemStack, i: usize) -> bool {
    let id = stack.item().id(&*host);
    let mut party = party::load(host, player);
    let Some(p) = party.get_mut(i) else { return false };
    let used = if let Some(xp) = candy_exp(&id, p) {
        if p.level >= 100 || xp == 0 {
            return false;
        }
        p.add_exp(xp);
        sound(host, player, "cobblemon:item.medicine.candy.use");
        true
    } else {
        let w_party = party.clone();
        let w = world(&*host, player, &w_party);
        let p = &party[i];
        let Some(e) = evolutions(&p.form_key()).find(|e| e["variant"] == "item_interact" && e["requiredContext"] == id.as_str() && all_pass(e, p, &w))
            .or_else(|| (id == LINK_CABLE).then(|| link_cable_evolution(p, &w)).flatten()) else {
            return false;
        };
        sound(host, player, "cobblemon:item.use");
        evolve(host, player, &mut party, i, e);
        true
    };
    if used {
        crate::advancements::on_interact(host, player, &party[i].species, &id);
        check(host, player, &mut party, i);
        party::save(host, player, &party);
        let creative = host.player(player).and_then(|p| p.is_creative(&*host)).unwrap_or(false);
        let left = if creative { Some(stack.clone()) } else { stack.clone().shrink(1) };
        if let Some(l) = host.player(player).and_then(|p| host.living(p.entity())) {
            let _ = l.set_hand_item(host, hand, left);
        }
    }
    used
}

/// entity_interact: one's own sent-out Pokémon right-clicked with a candy or an evolution item.
pub fn entity_interact(host: &mut dyn ServerHost, entity: i32, hand: Hand, stack: Option<&ItemStack>) -> Option<InteractionResult> {
    let stack = stack?;
    let (player, uuid) = sendout::owner_by_entity(entity as u32)?;
    // The hook doesn't name the clicking player: only the owner may, and only with the item really in hand.
    if host.players().acting_player().is_some_and(|a| a.uuid() != player) {
        return None;
    }
    let held = host.player(player).and_then(|p| host.living(p.entity())).and_then(|l| l.hand_item(&*host, hand))?;
    if held.item().id(&*host) != stack.item().id(&*host) {
        return None;
    }
    let i = party::load(host, player).iter().position(|p| p.uuid == uuid)?;
    use_item(host, player, hand, stack, i).then_some(InteractionResult::Success)
}

const LINK_CABLE: &str = "cobblemon:link_cable";

/// LinkCableItem.processInteraction: the first trade evolution with no requiredContext (not one needing a specific
/// partner, like Shelmet and Karrablast) whose requirements pass.
fn link_cable_evolution(p: &Pokemon, w: &World) -> Option<&'static Value> {
    evolutions(&p.form_key()).find(|e| e["variant"] == "trade" && e["requiredContext"].as_str().is_none_or(str::is_empty) && all_pass(e, p, w))
}

/// An EXP Candy (CandyItem, a PokemonSelectingItem with no bag item).
pub fn is_candy(item: &str) -> bool {
    CANDIES.iter().any(|(id, _)| *id == item)
}

/// CandyItem.applyToPokemon from PartySelectGUI's pick: the candy in `hand` on party slot `slot`.
pub fn use_candy(host: &mut dyn ServerHost, player: u128, hand: Hand, slot: usize) -> bool {
    let Some(stack) = host.player(player).and_then(|p| host.living(p.entity())).and_then(|l| l.hand_item(&*host, hand)) else { return false };
    use_item(host, player, hand, &stack, slot)
}

/// Is this an item the evolution code uses on Pokémon (client side, to claim the click)?
pub fn is_usable(item: &str) -> bool {
    item == LINK_CABLE
        || CANDIES.iter().any(|(id, _)| *id == item)
        || data().values().flat_map(|v| v["evolutions"].as_array().into_iter().flatten()).any(|e| e["requiredContext"] == item)
}

enum Job {
    Evolve(u128, String, String),
    Bench(u128, String, Option<String>, Option<String>),
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);
/// Seconds each sent-out Pokémon has been out since its last friendship point.
static OUT_SECS: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
static TICKS: Mutex<u32> = Mutex::new(0);

pub struct ActionHandler;

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text: String = String::from_utf8_lossy(&payload.0).chars().take(120).collect();
        let w: Vec<&str> = text.split(' ').collect();
        let opt = |s: &str| (s != "-").then(|| s.to_string());
        let job = match w.as_slice() {
            ["evolve", uuid, id] => Job::Evolve(player.uuid(), uuid.to_string(), id.to_string()),
            ["bench", uuid, old, new] => Job::Bench(player.uuid(), uuid.to_string(), opt(old), opt(new)),
            _ => return Ok(()),
        };
        JOBS.lock().unwrap().push(job);
        Ok(())
    }
}

fn run(host: &mut dyn ServerHost, job: Job) {
    let player = match &job {
        Job::Evolve(p, ..) | Job::Bench(p, ..) => *p,
    };
    if crate::battle::wild::in_battle(player) {
        return;
    }
    let mut party = party::load(host, player);
    match job {
        Job::Evolve(_, uuid, id) => {
            let Some(i) = party.iter().position(|p| p.uuid == uuid && p.pending.contains(&id)) else { return };
            let Some(e) = evolution(&party[i].form_key(), &id) else { return };
            evolve(host, player, &mut party, i, e);
            check(host, player, &mut party, i);
        }
        Job::Bench(_, uuid, old, new) => {
            let Some(p) = party.iter_mut().find(|p| p.uuid == uuid) else { return };
            if !exchange_move(p, old.as_deref(), new.as_deref()) {
                return;
            }
        }
    }
    party::save(host, player, &party);
}

/// Every server tick: client actions; once a second, friendship while out and the passive evolution checks.
pub fn tick(host: &mut dyn ServerHost) {
    let jobs = std::mem::take(&mut *JOBS.lock().unwrap());
    for job in jobs {
        run(host, job);
    }
    let sheds = std::mem::take(&mut *SHEDS.lock().unwrap());
    for (player, p) in sheds {
        crate::pc::give(host, player, p);
    }
    tick_animations(host);
    tick_walkers(host);
    {
        let mut t = TICKS.lock().unwrap();
        *t += 1;
        if *t % 20 != 0 {
            return;
        }
    }
    for player in host.players().server_players().into_iter().map(|p| p.uuid()) {
        if crate::battle::wild::in_battle(player) {
            continue;
        }
        let mut party = party::load(host, player);
        let out = sendout::out_uuids(player);
        let mut changed = false;
        load_done(host, player);
        {
            // Walkers: the out Pokémon that count blocks; their steps go into blocks_traveled.
            let mut g = WALKERS.lock().unwrap();
            let w = g.get_or_insert_default();
            w.retain(|u, (pl, _, _)| *pl != player || out.contains(u));
            FALLEN.lock().unwrap().get_or_insert_default().retain(|u, _| w.contains_key(u));
            for p in party.iter_mut().filter(|p| out.contains(&p.uuid) && counts_blocks(&p.form_key())) {
                let entry = w.entry(p.uuid.clone()).or_insert((player, None, 0));
                if entry.2 > 0 {
                    *p.int_features.entry("blocks_traveled".into()).or_insert(0) += std::mem::take(&mut entry.2);
                    changed = true;
                }
            }
        }
        for i in 0..party.len() {
            // PokemonEntity: +1 friendship every 2 minutes out, up to 160.
            if out.contains(&party[i].uuid) {
                let mut g = OUT_SECS.lock().unwrap();
                let secs = g.get_or_insert_default().entry(party[i].uuid.clone()).or_insert(0);
                *secs += 1;
                if *secs >= 120 {
                    *secs = 0;
                    if party[i].friendship < 160 {
                        let before = party[i].friendship;
                        party[i].friendship += 1;
                        crate::ball::earned_friendship(&mut party[i], before);
                        changed = true;
                    }
                }
            }
            changed |= check(host, player, &mut party, i);
        }
        if changed {
            party::save(host, player, &party);
        }
    }
}

#[cfg(test)]
#[test]
fn evolution_data_and_moves() {
    let mut p = party::parse_properties("bulbasaur level=15").unwrap();
    let e = evolution("bulbasaur", "bulbasaur_ivysaur").unwrap();
    assert_eq!(result(e), Some("ivysaur"));
    assert_eq!(p.friendship, 50);
    let w = World { level: None, pos: [0; 3], party: &[], player: 0 };
    assert!(!all_pass(e, &p, &w));
    p.level = 16;
    assert!(all_pass(e, &p, &w));
    assert!(props_match("bulbasaur gender=female", &Pokemon { gender: "F".into(), ..p.clone() }));
    // Forgetting benches the move; it comes back through the empty slot with 0 PP.
    let first = p.moves[0].id.clone();
    assert!(exchange_move(&mut p, Some(&first), None));
    assert!(relearnable(&p).contains(&first) && p.benched.contains(&first));
    assert!(exchange_move(&mut p, None, Some(&first)));
    assert_eq!(p.moves.last().map(|m| (m.id.as_str(), m.pp)), Some((first.as_str(), 0)));
    assert!(!exchange_move(&mut p, None, Some("hyperbeam")));
    let mut q = p.clone();
    level_up_friendship(&mut q, 2);
    assert_eq!(q.friendship, 56);
    // Trade evolutions: Karrablast needs a Shelmet in exchange, Onix a Metal Coat held.
    let (k, sh, onix) = (party::parse_properties("karrablast").unwrap(), party::parse_properties("shelmet").unwrap(), party::parse_properties("onix").unwrap());
    assert_eq!(trade_evolution(None, 0, &k, &sh).and_then(result), Some("escavalier"));
    assert!(trade_evolution(None, 0, &k, &onix).is_none() && trade_evolution(None, 0, &onix, &k).is_none());
    let coat = Pokemon { held_item: "cobblemon:metal_coat".into(), ..onix };
    assert_eq!(trade_evolution(None, 0, &coat, &k).and_then(result), Some("steelix"));
    assert!(is_usable("cobblemon:water_stone") && is_usable("cobblemon:rare_candy") && !is_usable("minecraft:stone"));
}


#[cfg(test)]
#[test]
fn new_requirements_and_results() {
    let w = World { level: None, pos: [0; 3], party: &[], player: 0 };
    // Tyrogue: attack above defence → Hitmonlee.
    let mut t = party::parse_properties("tyrogue level=20").unwrap();
    t.ivs = [0; 6];
    t.evs = [0, 252, 0, 0, 0, 0];
    let lee = evolution("tyrogue", "tyrogue_hitmonlee").expect("tyrogue_hitmonlee");
    assert!(all_pass(lee, &t, &w));
    // Hyper training counts: defence trained far above wins Hitmonchan's compare.
    t.evs = [0; 6];
    t.hyper_train_iv(2, 31);
    assert!(!all_pass(lee, &t, &w));
    // Primeape: 20 Rage Fists.
    let mut pr = party::parse_properties("primeape level=40").unwrap();
    for _ in 0..20 {
        on_use_move(&mut pr, "ragefist");
    }
    let ann = evolutions("primeape").find(|e| result(e) == Some("annihilape")).unwrap();
    assert!(pr.evolution_progress.iter().any(|(k, m, a)| k == "use_move" && m == "ragefist" && *a == 20));
    assert!(ann["requirements"].as_array().unwrap().iter().filter(|r| r["variant"] == "use_move").all(|r| passes(r, &pr, &w)));
    // Bisharp: defeats of Bisharp holding a King's Rock.
    let mut bi = party::parse_properties("bisharp level=60").unwrap();
    let foe = Pokemon { held_item: "cobblemon:kings_rock".into(), ..party::parse_properties("bisharp").unwrap() };
    on_defeat(&mut bi, &party::parse_properties("bisharp").unwrap());
    assert!(bi.evolution_progress.is_empty());
    on_defeat(&mut bi, &foe);
    assert_eq!(bi.evolution_progress.len(), 1);
    // Regional results keep their aspect.
    let mut cubone = party::parse_properties("cubone level=28").unwrap();
    let alolan = evolutions("cubone").find(|e| e["result"] == "marowak alolan").unwrap();
    apply_result(&mut cubone, alolan);
    assert_eq!(cubone.species, "marowak");
    assert!(cubone.aspects.iter().any(|a| a == "alolan"), "{:?}", cubone.aspects);
    // Full PokemonProperties targets: Inkay named Dinnerbone, Gimmighoul with 999 coins.
    let mut inkay = party::parse_properties("inkay level=30").unwrap();
    let dinner = evolution("inkay", "inkay_malamar_dinnerbone").unwrap();
    assert!(!all_pass(dinner, &inkay, &w));
    inkay.nickname = "Dinnerbone".into();
    assert!(all_pass(dinner, &inkay, &w));
    let mut g = party::parse_properties("gimmighoul").unwrap();
    let gh = evolution("gimmighoul", "gimmighoul_gholdengo").unwrap();
    assert!(!all_pass(gh, &g, &w));
    g.int_features.insert("gimmighoul_coins".into(), 999);
    assert!(all_pass(gh, &g, &w));
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("evolution::ANIMS", ANIMS.lock().map_or(0, |g| g.len())));
    out.push(("evolution::SHEDS", SHEDS.lock().map_or(0, |g| g.len())));
    out.push(("evolution::DONE_CACHE", DONE_CACHE.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("evolution::WALKERS", WALKERS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("evolution::FALLEN", FALLEN.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("evolution::JOBS", JOBS.lock().map_or(0, |g| g.len())));
    out.push(("evolution::OUT_SECS", OUT_SECS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
