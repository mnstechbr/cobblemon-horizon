//! Extension points for an optional trainer campaign. The base NPC engine remains usable
//! with no registered campaign. The provider owns routes, saves, UI and gameplay policy.
pub use crate::battle::wild::in_battle;
pub use crate::gamerules::{DO_POKEMON_SPAWNING, get as rule};
pub use crate::items::battle_input;
pub use crate::npc::battle::npc_in_battle;
pub use crate::npc::dialogue::{OPENED, npc_in_dialogue, player_in_dialogue};
pub use crate::npc::{KIND, KRandom, is_npc, npc_pokemon, provide_party, res};
pub use crate::party::{Pokemon, load, move_data, rand};
use mod_api::{
    ClientHost, ConfigFiles, DrawContext, Flow, HostSide, LevelRef, RightClickItemEvent,
    ServerHost, Text,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

pub struct BattleOptions {
    pub skill: Option<i64>,
    pub max_items: Option<u32>,
    pub bag: Option<(String, u32)>,
}

/// Callbacks registered once from the dependent package's Hooks::register.
/// The option of a party builder distinguishes standard NPCs from a failed custom build.
pub struct Provider {
    pub classes: fn(&mut HashMap<String, Value>),
    pub load: fn(&dyn ConfigFiles),
    pub tick: fn(&mut dyn ServerHost),
    pub command: fn(&mut dyn ServerHost, u128, &str, &str) -> Text,
    pub spawn_level: fn(&str) -> Result<Option<u32>, Text>,
    pub challenge: fn(&mut dyn ServerHost, u128, u32),
    pub victory: fn(&mut dyn ServerHost, u128, u32),
    /// The trainer won: the player's team was wiped out.
    pub defeat: fn(&mut dyn ServerHost, u128, u32),
    /// The highest level this player's Pokémon may reach through experience.
    /// Called without a host, from inside reward calculations.
    pub level_cap: fn(u128) -> Option<u32>,
    /// Prepares the offers of an Association member. True lets the game open its trade screen.
    pub association: fn(&mut dyn ServerHost, u128, u32) -> bool,
    /// Operator command: action, target player and value.
    pub admin: fn(&mut dyn ServerHost, Option<u128>, &str, u128, &str) -> Text,
    pub party: fn(&str, Option<&Value>) -> Option<Option<Vec<Pokemon>>>,
    pub options: fn(&str, Option<&Value>) -> Option<BattleOptions>,
    pub medicine: fn(&mut Option<(String, u32)>, &[String], &[Pokemon], String) -> String,
    pub use_card: fn(HostSide<'_>, &mut RightClickItemEvent<'_>) -> Flow,
    pub draw: fn(&dyn ClientHost, &mut dyn DrawContext, &Value, [f32; 2]),
    pub click: fn(&mut Value, [f32; 2], [f32; 2]) -> bool,
}

static PROVIDER: OnceLock<Provider> = OnceLock::new();

pub fn install(api: Provider) {
    let _ = PROVIDER.set(api);
}

pub(crate) fn provider() -> Option<&'static Provider> {
    PROVIDER.get()
}

/// The part of `xp` a Pokémon may still receive under its trainer's level cap.
pub fn limited_xp(player: u128, p: &Pokemon, xp: u32) -> u32 {
    let cap = provider().filter(|_| enabled()).and_then(|api| (api.level_cap)(player));
    clamp_xp(p, xp, cap)
}
fn clamp_xp(p: &Pokemon, xp: u32, cap: Option<u32>) -> u32 {
    match cap {
        Some(cap) if p.level >= cap => 0,
        Some(cap) => xp.min(crate::party::exp_for(p.exp_group(), cap).saturating_sub(p.exp)),
        None => xp,
    }
}

#[test]
fn level_cap_stops_experience_at_the_cap() {
    let mut p = npc_pokemon("oddish level=14", 14).unwrap();
    assert_eq!(clamp_xp(&p, 1_000_000, None), 1_000_000);
    p.add_exp(clamp_xp(&p, 1_000_000, Some(15)));
    assert_eq!(p.level, 15);
    assert_eq!(clamp_xp(&p, 10, Some(15)), 0);
    assert_eq!(clamp_xp(&p, 10, Some(9)), 0);
}

pub use crate::config::{Config, settings};
/// The species' own traits, for building themed teams.
pub struct Traits {
    pub types: &'static [String],
    pub total: u32,
    pub labels: &'static [&'static str],
    /// The level at which it evolves from its earlier stage, when that takes a level.
    pub from_level: Option<u32>,
    /// The level at which it evolves further, when that takes a level.
    pub next_level: Option<u32>,
    pub evolved: bool,
    pub evolves: bool,
}
pub fn species() -> Vec<&'static str> {
    let mut all: Vec<_> = crate::pokedex::data().species.values().filter(|s| s.implemented).map(|s| s.id).collect();
    all.sort_unstable();
    all
}
fn evolution_level(e: &'static Value) -> Option<u32> {
    e["requirements"].as_array()?.iter().find_map(|r| r["minLevel"].as_u64()).map(|n| n as u32)
}
pub fn traits(id: &str) -> Option<Traits> {
    let s = crate::party::species(id)?;
    let extra = crate::npc::pokemon_fns::extra(id, "Normal");
    let pre = extra.map_or("", |e| e.pre).split_whitespace().next().unwrap_or("");
    let from = crate::evolution::evolutions(pre).find(|e| crate::evolution::result(e) == Some(id));
    let next: Vec<_> = crate::evolution::evolutions(id).collect();
    Some(Traits {
        types: &s.types,
        total: s.base.iter().sum(),
        labels: extra.map_or(&[], |e| &e.labels),
        from_level: from.and_then(evolution_level),
        next_level: next.iter().filter_map(|e| evolution_level(e)).min(),
        evolved: !pre.is_empty(),
        evolves: !next.is_empty(),
    })
}

pub fn enabled() -> bool {
    crate::config::get().trainerLeague
}
pub fn spawning_enabled() -> bool {
    crate::config::get().enableSpawning
}
pub fn dimension_blocked(id: &str) -> bool {
    crate::config::get()
        .worldSpawningBlocklist
        .iter()
        .any(|s| s == id)
}
pub fn implemented(id: &str) -> bool {
    crate::pokedex::data()
        .species
        .get(id)
        .is_some_and(|s| s.implemented)
}
pub fn nature(id: &str) -> bool {
    crate::party::NATURES.contains(&id)
}
pub fn item_name(host: &dyn ServerHost, id: &str) -> Text {
    crate::items::item_name(host, id)
}
pub fn find_floor(
    host: &dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    dir: [i32; 2],
) -> Option<[f64; 3]> {
    crate::pasture::find_floor(host, level, pos, dir, 10, [0.6, 1.8], &Value::Null)
}

pub fn start(host: &mut dyn ServerHost, player: u128, npc: u32, format: &str, practice: bool) {
    crate::npc::battle::start(host, player, npc, format, -1, practice, false, "");
}

pub fn identity(host: &mut dyn ServerHost, id: u32) -> Option<(String, Option<Value>)> {
    crate::npc::with(host, id, |n| (n.class.clone(), n.interaction.clone()))
}

/// Return only the data needed for locating visitors. No callbacks run under the NPC lock.
pub fn identities() -> Vec<(u32, String, Option<Value>)> {
    crate::npc::npcs(|m| {
        m.iter()
            .map(|(&id, n)| (id, n.class.clone(), n.interaction.clone()))
            .collect()
    })
}

pub fn initialize(
    host: &mut dyn ServerHost,
    id: u32,
    class: &str,
    level: u32,
    marker: Value,
    label: Option<String>,
) {
    crate::npc::initialize(host, id, class, level);
    crate::npc::with(host, id, |n| {
        n.interaction = Some(marker);
        if let Some(name) = &label {
            n.name = name.clone();
        }
    });
    if let (Some(name), Some(e)) = (label, host.entity(id)) {
        let _ = e.set_custom_name(host, Some(Text::literal(name)));
    }
    crate::npc::save(host, id);
}

pub fn remove_visitor(id: u32) {
    crate::npc::npcs(|m| {
        if m.get(&id)
            .and_then(|n| n.interaction.as_ref())
            .is_some_and(|v| v["type"] == "league" && v["visitor"] == true)
        {
            m.remove(&id);
        }
    });
}
