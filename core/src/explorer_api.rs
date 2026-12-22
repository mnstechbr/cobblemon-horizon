//! Narrow bridge between the shared Pokédex and the optional Explorer crate.
//! The client panel and server sampler are supplied by the addon, never by the core.
use mod_api::{ClientHost, ConfigFiles, DrawContext, LevelRef, ServerHost, Text};
use serde_json::{Map, Value};
use std::sync::OnceLock;
use std::time::Instant;

pub use crate::battle::ui::battle_active;
pub use crate::pokedex::client::COLORS;
pub use crate::pokedex::{is_pokedex, species_knowledge};

pub type Records = Map<String, Value>;
pub type Device = (&'static str, &'static str);
pub type Weights = Vec<(String, f64)>;
pub type Forecast = Vec<(&'static str, Weights)>;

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
    fn draw(&self, host: &dyn ClientHost, draw: &mut dyn DrawContext, records: &Records);
    fn guide(&self, host: &dyn ClientHost, draw: &mut dyn DrawContext) -> Option<()>;
}

pub struct Explorer {
    pub load: fn(&dyn ConfigFiles),
    pub device: fn(&str) -> Option<Device>,
    pub open: fn(&'static str, &str) -> Box<dyn Panel>,
    pub survey: fn(&dyn ServerHost, u128, &str) -> Option<Value>,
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

pub fn local_weights(host: &dyn ServerHost, level: LevelRef, pos: [f64; 3]) -> Forecast {
    let cfg = crate::spawn::best_config::get();
    let tiers: Vec<_> = cfg
        .world
        .iter()
        .filter(|(_, w)| *w > 0.)
        .map(|&(name, _)| name)
        .collect();
    let groups = crate::spawn::local_weights(host, level, pos, &tiers);
    tiers.into_iter().zip(groups).collect()
}
