//! Cobblemon's advancement criteria (advancement/CobblemonCriteria + events/AdvancementHandler): per-player counters
//! (PlayerAdvancementData, same field names) and the cobblemon:* triggers fired from capture, evolution, battles,
//! party changes and items. The advancement files come from tools/convert_world.py; each trigger here tests the
//! criterion's `conditions` the way the Kotlin criterion's `matches` does.
//! Also fired: pasture_use (pasture.rs), resurrect_pokemon (fossil/), trade_pokemon (trade/), plant_tumblestone and
//! plant_type_gem (right_click_block), has_learn_specific_tm, has_learn_all_tm and tms_learned (items/tm.rs).
//! Not fired yet (their systems aren't ported): eggs_collected, eggs_hatched; cast_poke_rod, reel_in_pokemon and
//! riding_stat_boost belong to fishing/ and riding/. `fire` is the entry point for them.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mod_api::{AttachmentCodec, AttachmentType, Compound, CriterionContext, CriterionTest, CriterionTestError, Holder, Identifier, ServerHost, Tag};
use serde_json::{json, Value};

use crate::party::Pokemon;

#[path = "advancements_data.rs"]
mod data;
use data::MIDDLE_STAGES;

#[path = "criteria_data.rs"]
mod criteria_data;

// ---- firing ----------------------------------------------------------------------------------------------------

struct Test<F>(F);

impl<F: Fn(&Value) -> bool + Send + Sync + 'static> CriterionTest for Test<F> {
    fn test(&self, cx: &dyn CriterionContext) -> Result<bool, CriterionTestError> {
        let c: Value = serde_json::from_str(&cx.conditions_json()).unwrap_or(Value::Null);
        Ok((self.0)(&c))
    }
}

/// SimpleCriterionTrigger.trigger: every open criterion of `trigger` whose conditions pass `test` is granted.
pub fn fire(host: &mut dyn ServerHost, player: u128, trigger: &str, test: impl Fn(&Value) -> bool + Send + Sync + 'static) {
    let (Some(p), Ok(id)) = (host.player(player), Identifier::parse(trigger)) else { return };
    // The 20 Dec registry rejects non-vanilla trigger IDs before a world opens.
    // Keep the original conditions and grant only the named criterion. The game
    // still owns requirement groups, persistence, rewards and completion toasts.
    static RULES: OnceLock<HashMap<String, Vec<(String, String, Value)>>> = OnceLock::new();
    let rules = RULES.get_or_init(|| serde_json::from_str(criteria_data::RULES).expect("generated criteria"));
    if let Some(rows) = rules.get(trigger) {
        for (adv, name, conditions) in rows {
            if !test(conditions) { continue }
            let Ok(key) = Identifier::parse(adv) else { continue };
            if let Some(progress) = p.advancement_progress(host, &key)
                && !progress.done
                && progress.criteria.iter().any(|c| c.name == *name && c.obtained_at.is_none())
            {
                p.award_advancement(host, &key, Some(name));
            }
        }
    }
    // Retain native dispatch for custom datapacks on hosts which allow them.
    if let Err(e) = p.trigger_criterion(host, &id, Arc::new(Test(test))) {
        eprintln!("[cobblemon] advancement trigger {trigger}: {e:?}");
    }
}

fn int(c: &Value, key: &str, default: i64) -> i64 {
    c[key].as_i64().unwrap_or(default)
}

fn string<'a>(c: &'a Value, key: &str) -> &'a str {
    c[key].as_str().unwrap_or("any")
}

/// `x == "any"` or x (namespace defaulting to cobblemon, asIdentifierDefaultingNamespace) names `id`.
fn names(x: &str, id: &str) -> bool {
    x == "any" || full(x) == full(id)
}

fn full(id: &str) -> String {
    if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") }
}

// ---- PlayerAdvancementData -------------------------------------------------------------------------------------

// shortcut: kept as one JSON string tag in the player's data instead of Cobblemon's general player data file.
static DATA: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "advancement_data",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};

fn load(host: &mut dyn ServerHost, player: u128) -> Value {
    let c = DATA.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default();
    let Some(Tag::String(s)) = c.get(&"data".into()) else { return json!({}) };
    serde_json::from_str(&s.to_string_lossy()).unwrap_or_else(|_| json!({}))
}

fn save(host: &mut dyn ServerHost, player: u128, d: &Value) {
    let mut c = Compound::new();
    c.insert("data".into(), Tag::String(d.to_string().as_str().into()));
    if let Err(e) = DATA.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] advancement data not saved: {e:?}");
    }
}

/// updateTotal…Count: one more, the new total.
fn bump(v: &mut Value, key: &str) -> i64 {
    let n = v[key].as_i64().unwrap_or(0) + 1;
    v[key] = json!(n);
    n
}

/// updateAspectsCollected: the Pokémon's aspects added to its species' set; the whole map.
fn collect_aspects(d: &mut Value, species: &str, aspects: &[String]) -> Value {
    let set = &mut d["aspectsCollected"][full(species)];
    if !set.is_array() {
        *set = json!([]);
    }
    let list = set.as_array_mut().unwrap();
    for a in aspects {
        if !list.iter().any(|x| x == a.as_str()) {
            list.push(json!(a));
        }
    }
    d["aspectsCollected"].clone()
}

/// AspectCriterion: every listed aspect was collected for the species.
fn aspects_test(collected: Value) -> impl Fn(&Value) -> bool + Send + Sync {
    move |c| {
        let have = &collected[full(c["species"].as_str().unwrap_or("cobblemon:pikachu"))];
        c["aspects"].as_array().into_iter().flatten().all(|a| have.as_array().is_some_and(|h| h.contains(a)))
    }
}

fn aspects_of(p: &Pokemon) -> Vec<String> {
    p.all_aspects()
}

// ---- triggers --------------------------------------------------------------------------------------------------

/// AdvancementHandler.onCapture.
pub fn on_capture(host: &mut dyn ServerHost, player: u128, p: &Pokemon) {
    let mut d = load(host, player);
    let total = bump(&mut d, "totalCaptureCount");
    let collected = collect_aspects(&mut d, &p.species, &aspects_of(p));
    let caught = |times: i64, ty: String| move |c: &Value| times >= int(c, "count", 0) && (string(c, "type") == ty || string(c, "type") == "any");
    fire(host, player, "cobblemon:catch_pokemon", caught(total, "any".into()));
    for ty in p.data().map(|s| s.types.clone()).unwrap_or_default() {
        let n = bump(&mut d["totalTypeCaptureCounts"], &ty);
        fire(host, player, "cobblemon:catch_pokemon", caught(n, ty));
    }
    if p.shiny {
        let n = bump(&mut d, "totalShinyCaptureCount");
        fire(host, player, "cobblemon:catch_shiny_pokemon", move |c| n >= int(c, "count", 0));
    }
    if p.aspects.iter().any(|a| a == "alpha") {
        let n = bump(&mut d, "totalAlphaCaptureCount");
        fire(host, player, "cobblemon:catch_alpha_pokemon", move |c| n >= int(c, "count", 0));
    }
    fire(host, player, "cobblemon:aspects_collected", aspects_test(collected));
    save(host, player, &d);
}

/// AdvancementHandler.onEvolve, called with the Pokémon before it becomes `to`.
pub fn on_evolve(host: &mut dyn ServerHost, player: u128, p: &Pokemon, to: &str) {
    let mut d = load(host, player);
    let n = bump(&mut d, "totalEvolvedCount");
    let collected = collect_aspects(&mut d, to, &aspects_of(p));
    save(host, player, &d);
    let (from, to) = (full(&p.species), full(to));
    fire(host, player, "cobblemon:pokemon_evolved", move |c| {
        n >= int(c, "count", 0) && names(string(c, "species"), &from) && names(string(c, "evolution"), &to)
    });
    fire(host, player, "cobblemon:aspects_collected", aspects_test(collected));
}

/// Evolution.shed's EVOLVE_POKEMON trigger: the pre-evolution into the shed species, with the count as it stands.
pub fn on_shed(host: &mut dyn ServerHost, player: u128, from: &str, to: &str) {
    let n = load(host, player)["totalEvolvedCount"].as_i64().unwrap_or(0);
    let (from, to) = (full(from), full(to));
    fire(host, player, "cobblemon:pokemon_evolved", move |c| {
        n >= int(c, "count", 0) && names(string(c, "species"), &from) && names(string(c, "evolution"), &to)
    });
}

/// AdvancementHandler.onWinBattle for a won wild battle (PvW); `captured` is wasWildCapture.
pub fn on_battle_won(host: &mut dyn ServerHost, player: u128, wild: &Pokemon, captured: bool) {
    let mut d = load(host, player);
    if !captured {
        bump(&mut d["totalDefeatedCounts"], &full(&wild.species));
        // Cobblemon passes the battle victory total here, before this victory counts.
        let n = int(&d, "totalBattleVictoryCount", 0);
        fire(host, player, "cobblemon:pokemon_defeated", move |c| n >= int(c, "count", 0));
    }
    let total = bump(&mut d, "totalBattleVictoryCount");
    let pvw = bump(&mut d, "totalPvWBattleVictoryCount");
    let pvp = int(&d, "totalPvPBattleVictoryCount", 0);
    save(host, player, &d);
    fire(host, player, "cobblemon:battles_won", move |c| battle_test(c, "pvw", total, pvw, pvp));
}

/// AdvancementHandler.onWinBattle for a won PvP (`kind` "pvp") or trainer (`kind` "pvn") battle.
pub fn on_battle_won_vs(host: &mut dyn ServerHost, player: u128, kind: &'static str) {
    let mut d = load(host, player);
    let total = bump(&mut d, "totalBattleVictoryCount");
    bump(&mut d, if kind == "pvp" { "totalPvPBattleVictoryCount" } else { "totalPvNBattleVictoryCount" });
    let (pvw, pvp) = (int(&d, "totalPvWBattleVictoryCount", 0), int(&d, "totalPvPBattleVictoryCount", 0));
    save(host, player, &d);
    fire(host, player, "cobblemon:battles_won", move |c| battle_test(c, kind, total, pvw, pvp));
}

/// BattleCountableCriterion.matches for a battle of `kind` (pvw, pvp or pvn).
fn battle_test(c: &Value, kind: &str, total: i64, pvw: i64, pvp: i64) -> bool {
    let types: Vec<&str> = match c["battle_types"].as_array() {
        Some(a) => a.iter().filter_map(Value::as_str).collect(),
        None => vec!["any"],
    };
    let mut ok = types.is_empty() || types.contains(&"any");
    let mut times = total;
    if types.contains(&"pvp") {
        (ok, times) = (kind == "pvp", pvp);
    }
    if types.contains(&"pvw") {
        (ok, times) = (kind == "pvw", pvw);
    }
    if types.contains(&"pvn") {
        (ok, times) = (kind == "pvn", pvw);
    }
    if types.len() > 1 {
        times = total;
    }
    ok && times >= int(c, "count", 0)
}

/// POKEMON_INTERACT: an item used on a Pokémon (PokemonSelectingItem, ReviveItem, BagItemConvertible).
pub fn on_interact(host: &mut dyn ServerHost, player: u128, species: &str, item: &str) {
    let (species, item) = (full(species), item.to_string());
    fire(host, player, "cobblemon:pokemon_interact", move |c| names(string(c, "species"), &species) && names(string(c, "item"), &item));
}

/// PokemonCriterion triggers (PICK_STARTER, PASTURE_USE, RESURRECT_POKEMON): the species and the
/// `properties` string (PokemonProperties.CODEC), matched against the Pokémon.
pub fn on_pokemon(host: &mut dyn ServerHost, player: u128, trigger: &str, p: &Pokemon) {
    let p = p.clone();
    fire(host, player, trigger, move |c| pokemon_test(c, &p));
}

/// PokemonCriterion.matches.
fn pokemon_test(c: &Value, p: &Pokemon) -> bool {
    names(string(c, "species"), &full(&p.species)) && c["properties"].as_str().is_none_or(|s| crate::properties::Properties::parse(s).matches(p))
}

/// The item id a Pokémon holds, `minecraft:air` for none (heldItem().item key).
fn held(p: &Pokemon) -> String {
    if p.held_item.is_empty() { "minecraft:air".into() } else { full(&p.held_item) }
}

/// TradePokemonCriterion.matches: each held item matches its condition (default air) or is air.
fn trade_test(c: &Value, traded: &str, received: &str, held1: &str, held2: &str) -> bool {
    let item = |key: &str| full(c[key].as_str().unwrap_or("minecraft:air"));
    names(string(c, "traded"), traded)
        && names(string(c, "received"), received)
        && (held1 == item("traded_held_item") || held1 == "minecraft:air")
        && (held2 == item("received_held_item") || held2 == "minecraft:air")
}

/// AdvancementHandler.onTradeCompleted for one side: `traded` left the player, `received` came in.
pub fn on_trade(host: &mut dyn ServerHost, player: u128, traded: &Pokemon, received: &Pokemon) {
    let (t, r, h1, h2) = (full(&traded.species), full(&received.species), held(traded), held(received));
    fire(host, player, "cobblemon:trade_pokemon", move |c| trade_test(c, &t, &r, &h1, &h2));
    let mut d = load(host, player);
    bump(&mut d, "totalTradedCount");
    let collected = collect_aspects(&mut d, &received.species, &aspects_of(received));
    fire(host, player, "cobblemon:aspects_collected", aspects_test(collected));
    save(host, player, &d);
}

/// TMMoveManager.learn: `new` TM ids just learned; `all` when every TM is now learned.
pub fn on_tms_learned(host: &mut dyn ServerHost, player: u128, new: &[String], all: bool) {
    let mut d = load(host, player);
    let n = int(&d, "totalTMLearnedCount", 0) + new.len() as i64;
    d["totalTMLearnedCount"] = json!(n);
    save(host, player, &d);
    for id in new {
        let id = full(id);
        fire(host, player, "cobblemon:has_learn_specific_tm", move |c| { let tm = string(c, "tm"); tm == "any" || full(tm) == id });
    }
    fire(host, player, "cobblemon:tms_learned", move |c| n >= int(c, "count", 0));
    if all {
        fire(host, player, "cobblemon:has_learn_all_tm", |_| true);
    }
}

const TUMBLESTONES: [&str; 3] = ["cobblemon:tumblestone", "cobblemon:black_tumblestone", "cobblemon:sky_tumblestone"];

/// The type gem cluster an item places: a cluster block item or a GemItem (`<type>_gem`).
fn plants_gem_cluster(item: &str) -> bool {
    let Some(path) = item.strip_prefix("cobblemon:") else { return false };
    let ty = path.strip_suffix("_gem_cluster").or_else(|| path.strip_suffix("_gem")).unwrap_or("");
    crate::battle::ui::TYPES.iter().any(|(t, _)| *t == ty)
}

/// AdvancementHandler.onTumbleStonePlaced / onTypeGemClusterPlaced / onTypeGemItemPlaced (RIGHT_CLICK_BLOCK):
/// PlantTumblestoneCriterion is met when a tumblestone heat source is within one block of the clicked block
/// (TumblestoneBlock.canGrow of the small budding stage), PlantTypeGemCriterion when the clicked block is a
/// deepslate crystal core.
pub fn plant_criteria(host: &mut dyn ServerHost, click: &mod_api::BlockClick<'_>) {
    let Some(item) = click.stack.map(|s| s.item().id(&*host)) else { return };
    let tumble = TUMBLESTONES.contains(&item.as_str());
    if !tumble && !plants_gem_cluster(&item) {
        return;
    }
    let Some(level) = host.level(click.dimension.key().id()) else { return };
    let [x, y, z] = click.pos;
    let ok = if tumble {
        (-1..=1).flat_map(|dx| (-1..=1).flat_map(move |dy| (-1..=1).map(move |dz| [x + dx, y + dy, z + dz]))).any(|p| {
            level.block_state(&*host, p).is_some_and(|s| host.block_in_tag(s.block(), "cobblemon:tumblestone_heat_source") == Some(true))
        })
    } else {
        level.block_state(&*host, click.pos).is_some_and(|s| s.block().id(&*host) == "cobblemon:deepslate_crystal_core")
    };
    let trigger = if tumble { "cobblemon:plant_tumblestone" } else { "cobblemon:plant_type_gem" };
    fire(host, click.player, trigger, move |_| ok);
}

/// Party levels last seen, by Pokémon uuid (LEVEL_UP_EVENT fires on a level change).
fn levels() -> &'static Mutex<HashMap<String, u32>> {
    static L: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// CobbledStarterHandler.chooseStarter's PICK_STARTER.
pub fn starter_picked(host: &mut dyn ServerHost, player: u128, p: &Pokemon) {
    on_pokemon(host, player, "cobblemon:pick_starter", p);
}

/// The party changed (party::save): PARTY_CHECK, LEVEL_UP for Pokémon that gained levels.
pub fn party_saved(host: &mut dyn ServerHost, player: u128, party: &[Pokemon]) {
    crate::items::tm::sync_party(host, player, party);
    let species: Vec<String> = party.iter().map(|p| full(&p.species)).collect();
    fire(host, player, "cobblemon:party", move |c| party_test(c, &species));
    let ups: Vec<(u32, bool)> = {
        let mut l = levels().lock().unwrap();
        party.iter().filter_map(|p| {
            let old = l.insert(p.uuid.clone(), p.level)?;
            (p.level > old).then(|| (p.level, !MIDDLE_STAGES.contains(&p.species.as_str())))
        }).collect()
    };
    for (level, check) in ups {
        // LevelUpCriterion: evolutionCheck is false only for a Pokémon with both a pre-evolution and evolutions
        fire(host, player, "cobblemon:level_up", move |c| int(c, "level", 0) == level as i64 && c["has_evolved"].as_bool().unwrap_or(true) == check);
    }
}

/// PartyCheckCriterion.matches: all "any" and the same size, or every listed species present.
fn party_test(c: &Value, party: &[String]) -> bool {
    let want: Vec<String> = c["party"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|s| {
        if s == "any" || s.ends_with(":any") { "any".to_string() } else { full(s) }
    }).collect();
    if want.iter().all(|w| w == "any") && want.len() == party.len() {
        return true;
    }
    let matches: Vec<&String> = party.iter().filter(|s| want.contains(s)).collect();
    want.iter().all(|w| matches.contains(&w)) && matches.len() == want.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions() {
        let c = json!({ "party": ["any", "any", "any", "any", "any", "any"] });
        assert!(party_test(&c, &vec!["cobblemon:a".to_string(); 6]));
        assert!(!party_test(&c, &vec!["cobblemon:a".to_string(); 5]));
        assert!(party_test(&json!({ "party": ["cobblemon:pikachu"] }), &["cobblemon:pikachu".into()]));
        assert!(battle_test(&json!({ "count": 1 }), "pvw", 1, 1, 0));
        assert!(!battle_test(&json!({ "count": 1, "battle_types": ["pvp"] }), "pvw", 5, 5, 0));
        assert!(battle_test(&json!({ "count": 1, "battle_types": ["pvp"] }), "pvp", 2, 0, 1));
        assert!(names("any", "cobblemon:x") && names("nincada", "cobblemon:nincada") && !names("cobblemon:a", "cobblemon:b"));
        let mut d = json!({});
        let col = collect_aspects(&mut d, "vivillon", &["vivillon-wings-archipelago".into()]);
        assert!(aspects_test(col.clone())(&json!({ "species": "cobblemon:vivillon", "aspects": ["vivillon-wings-archipelago"] })));
        assert!(!aspects_test(col)(&json!({ "species": "cobblemon:wailord", "aspects": ["alpha"] })));
        assert_eq!(bump(&mut d, "totalCaptureCount"), 1);
        let any = json!({ "traded": "any", "received": "any" });
        assert!(trade_test(&any, "cobblemon:a", "cobblemon:b", "minecraft:air", "minecraft:air"));
        // TradePokemonCriterion.matches: a held item must equal the condition's (default minecraft:air)
        assert!(!trade_test(&any, "cobblemon:a", "cobblemon:b", "cobblemon:everstone", "minecraft:air"));
        let sk = json!({ "traded": "cobblemon:shelmet", "received": "karrablast" });
        assert!(trade_test(&sk, "cobblemon:shelmet", "cobblemon:karrablast", "minecraft:air", "minecraft:air"));
        assert!(!trade_test(&sk, "cobblemon:karrablast", "cobblemon:shelmet", "minecraft:air", "minecraft:air"));
        let held = json!({ "traded_held_item": "cobblemon:metal_coat" });
        assert!(trade_test(&held, "cobblemon:a", "cobblemon:b", "cobblemon:metal_coat", "minecraft:air"));
        assert!(plants_gem_cluster("cobblemon:fire_gem") && plants_gem_cluster("cobblemon:fairy_gem_cluster") && !plants_gem_cluster("cobblemon:gem"));
        let shiny = crate::party::parse_properties("charmander shiny=yes").unwrap();
        assert!(pokemon_test(&json!({ "species": "charmander", "properties": "shiny=true" }), &shiny));
        assert!(!pokemon_test(&json!({ "properties": "shiny=false" }), &shiny));
        assert!(!pokemon_test(&json!({ "species": "cobblemon:squirtle" }), &shiny));
    }
}
