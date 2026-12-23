//! Narrow bridge between the shared Pokédex and the optional Explorer crate.
//! The client panel and server sampler are supplied by the addon, never by the core.
use mod_api::{ClientHost, ConfigFiles, DrawContext, LevelRef, ServerHost, Text};
use serde_json::{Map, Value};
use std::sync::OnceLock;
use std::time::Instant;

pub use crate::battle::ui::battle_active;
pub use crate::pokedex::client::COLORS;
pub use crate::pokedex::{is_pokedex, species_knowledge};
pub mod config { pub use crate::config::{Config, get, update}; }

pub type Records = Map<String, Value>;
pub type Device = (&'static str, &'static str);
pub type Weights = Vec<(String, f64)>;
pub type Forecast = Vec<(&'static str, Weights)>;
/// Per tier: each name, its weight and the spawn details behind it.
pub type Details = Vec<(&'static str, Vec<(String, f64, Vec<Value>)>)>;

/// What the Core does after a panel saw a key or a click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Ignored,
    Used,
    /// Track or release the selected Pokémon.
    Track,
}

pub trait Panel: Send {
    fn pending(&mut self) -> Option<Vec<u8>>;
    fn receive(&mut self, request: Option<u64>, report: &Value);
    fn mirror_scan(&mut self, other: &dyn Panel, request: Option<u64>, report: &Value);
    fn scan(&self) -> (u64, Instant);
    fn tracked(&self) -> Option<&(u32, String)>;
    fn radar_panel(&self) -> bool;
    fn track(&mut self, previous: Option<&dyn Panel>) -> bool;
    fn active(&self) -> bool;
    fn step(&mut self, down: bool);
    fn next(&mut self);
    fn draw(&mut self, host: &dyn ClientHost, draw: &mut dyn DrawContext, records: &Records);
    /// Called from the Core's own hooks, which own the settings file.
    fn key(&mut self, host: &dyn ClientHost, key: &str) -> Reply;
    fn typed(&mut self, ch: char);
    fn click(&mut self, host: &dyn ClientHost, mouse: [f32; 2]) -> Reply;
    /// The finder's overlay while the device is held and nothing is open.
    fn overlay(&self, host: &dyn ClientHost, draw: &mut dyn DrawContext, records: &Records);
    fn guide(&self, host: &dyn ClientHost, draw: &mut dyn DrawContext) -> Option<()>;
}

pub struct Explorer {
    pub load: fn(&dyn ConfigFiles),
    pub device: fn(&str) -> Option<Device>,
    pub open: fn(&'static str, &str) -> Box<dyn Panel>,
    /// Whether the player holds a device that shows the overlay.
    pub overlay: fn(&dyn ClientHost) -> bool,
    pub survey: fn(&mut dyn ServerHost, u128, &str) -> Option<Value>,
    /// Return the response and whether the modified records need to be saved.
    pub catalogue: fn(&mut dyn ServerHost, &mut Records, &str, &str) -> (Text, bool),
}

static SERVICE: OnceLock<Explorer> = OnceLock::new();

pub fn register(service: Explorer) -> bool {
    SERVICE.set(service).is_ok()
}

pub(crate) fn service() -> Option<&'static Explorer> {
    SERVICE.get()
}

pub fn enabled() -> bool {
    service().is_some() && crate::config::settings().localHabitat
}

pub fn species() -> Vec<&'static str> {
    crate::pokedex::data()
        .species
        .iter()
        .filter_map(|(&id, sp)| sp.implemented.then_some(id))
        .collect()
}

pub fn spawn_details() -> &'static [Value] {
    crate::spawn::details()
}

pub fn wild_candidate(id: &str, entity: u32, tags: &[impl AsRef<str>]) -> bool {
    crate::party::species(id).is_some()
        && !crate::pasture::tethered(entity)
        && !crate::battle::wild::entity_in_battle(entity)
        && !crate::capture::busy(entity)
        && !tags
            .iter()
            .any(|s| s.as_ref() == crate::party::sendout::OUT_TAG)
}

pub fn fishing(
    host: &dyn ServerHost,
    player: u128,
    level: LevelRef,
    pos: [f64; 3],
) -> (bool, Forecast) {
    crate::fishing::survey(host, player, level, pos)
}

pub fn records(host: &mut dyn ServerHost, player: u128) -> Records {
    crate::pokedex::records_of(host, player)
}

/// What the finder tells about a wild Pokémon. IVs leave the server only as how many are perfect.
pub fn wild_info(host: &mut dyn ServerHost, entity: u32) -> Option<Value> {
    let p = crate::party::entity_load(host, entity)?;
    Some(info(&p))
}

fn info(p: &crate::party::Pokemon) -> Value {
    use crate::npc::pokemon_fns as fns;
    let form = fns::form(p);
    let extra = fns::extra(&p.species, form.map_or("Normal", |f| f.name));
    let egg = extra.and_then(|x| p.moves.iter().find(|m| x.egg.contains(&m.id.as_str())));
    serde_json::json!({
        "level": p.level, "gender": p.gender, "shiny": p.shiny, "alpha": p.is_alpha,
        "types": form.map(|f| f.types.clone()).unwrap_or_default(),
        "ability": p.ability, "hidden": p.hidden_ability,
        "size": crate::spawn::alpha::size_category(p.scale_modifier as f64),
        "perfect": p.ivs.iter().filter(|&&v| v >= 31).count(),
        "egg": egg.map(|m| m.id.as_str()), "held": p.held_item,
        "ev": crate::battle::rewards::ev_yield(&p.form_key()),
        "labels": extra.map(|x| x.labels.clone()).unwrap_or_default(),
        "aspects": p.all_aspects(),
    })
}

#[test]
fn wild_info_counts_perfect_ivs_without_revealing_them() {
    let mut p = crate::party::Pokemon::new("pikachu", 12).unwrap();
    p.ivs = [31, 3, 31, 0, 30, 31];
    p.shiny = true;
    let v = info(&p);
    assert_eq!((v["perfect"].as_u64(), v["level"].as_u64()), (Some(3), Some(12)));
    assert_eq!(v["types"], serde_json::json!(["electric"]));
    assert_eq!(v["ev"], serde_json::json!([0, 0, 0, 0, 0, 2]));
    assert!(v["shiny"] == true && v.get("ivs").is_none());
}

/// A Pokémon's portrait inside `rect`, black when `shadow`.
pub fn portrait(d: &mut dyn DrawContext, species: &str, aspects: &[String], shadow: bool, rect: [f32; 4]) {
    let [x, y, w, h] = rect;
    let place = crate::render::GuiPlace {
        clip: [x, y, x + w, y + h],
        at: [x + w / 2., y + h * 0.04],
        frame: crate::party::client::slot_frame(w * 0.45),
        animate: false,
    };
    crate::render::gui_pokemon(d, species, aspects, if shadow { 0 } else { 0xFFFFFF }, place);
}

pub fn local_details(host: &dyn ServerHost, level: LevelRef, pos: [f64; 3]) -> Details {
    let cfg = crate::spawn::best_config::get();
    let tiers: Vec<_> = cfg
        .world
        .iter()
        .filter(|(_, w)| *w > 0.)
        .map(|&(name, _)| name)
        .collect();
    let groups = crate::spawn::local_details(host, level, pos, &tiers);
    tiers.into_iter().zip(groups).collect()
}
