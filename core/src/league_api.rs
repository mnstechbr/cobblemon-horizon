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
