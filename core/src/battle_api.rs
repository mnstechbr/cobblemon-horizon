//! Stable, dependency-first entry points for battle overlays and public events.
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
use std::sync::OnceLock;
pub mod config { pub use crate::config::{Config, get, update}; }
/// Whether this client's Pokédex has met the species of a loaded Pokémon entity.
pub fn entity_known(entity: u32) -> bool {
    crate::render::species_of(entity).is_none_or(|s| crate::pokedex::client::encountered(&s))
}
pub use crate::pokedex::client::encountered as species_known;
/// The addon that registers the catch panel's keys, listed under its name in Controls.
pub const ADDON: &str = "cobblemon_battle_plus";
pub const TOGGLE_KEY: &str = "catch_toggle";
pub const COMPARE_KEY: &str = "catch_compare";
/// Whether the key that shows the ball comparison is held, inside or outside a battle.
pub fn comparing(host: &dyn ClientHost) -> bool {
    let key = host.mod_key(ADDON, COMPARE_KEY).map_or_else(|| "key.keyboard.g".to_owned(), |(k, _)| k);
    host.is_key_down(&key)
}
/// Whether the player is asking for the detail boxes: they stay off the screen until the addon's key is held.
pub fn details(host: &dyn ClientHost) -> bool {
    host.mod_key(ADDON, COMPARE_KEY).is_some() && comparing(host)
}
pub mod ball { pub use crate::ball::BALLS; }
pub mod party { pub use crate::party::{SpeciesData, MoveData, form_data, move_data}; }
pub mod strong_ai { pub use crate::battle::strong_ai::{TYPES, mult, type_immune_ability}; }
pub mod wild { pub use crate::battle::wild::effect; }
pub mod ui { pub use crate::battle::ui::{TYPES, blit, metal_box, text, style, hovered, spread_damage, log_text}; }

pub trait History: Send {
    fn arrive(&mut self, ident: &str);
    fn depart(&mut self, ident: &str);
    fn reveal_move(&mut self, ident: &str, name: &str);
    fn event(&mut self, parts: &[&str], turn: u32);
    fn view(&self) -> Value;
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Normal, Turn, Actor(bool) }
pub struct Row(pub Text, pub Kind);

pub struct Extension {
    pub history: fn() -> Box<dyn History>,
    pub hidden: fn() -> bool,
    pub toggle_odds: fn(),
    pub held_ball: fn(&dyn ClientHost) -> Option<&'static str>,
    pub draw_field: fn(&dyn ClientHost, &mut dyn DrawContext, &Value),
    /// The panel's keys. Called from the Core's own hook, which owns the settings file.
    pub input_key: fn(&mut dyn ClientHost, &mut mod_api::InputKeyEvent<'_>),
    /// Popups and team rows under each side's tiles: the state and the bottom of the left and right tiles.
    pub overlay: fn(&dyn ClientHost, &mut dyn DrawContext, &Value, [f32; 2]),
    /// Battle textures (`battle/…`) this addon draws in its own look, from its own namespace.
    pub skin: &'static [&'static str],
    /// The outline of a switch tile, by type matchup with the opposing side.
    pub switch_color: fn(&Value, &Value) -> Option<u32>,
    /// A fighter's plate in the world: its battle view, the label background and a white pixel.
    pub plate: fn(&mut dyn mod_api::BlockEntityDrawContext, &Value, Option<mod_api::RenderTypeRef>, mod_api::RenderTypeRef) -> Result<(), String>,
    /// Experience rows of a battle that just ended ([species, gained, old level, new level]), and their drawing.
    pub gained: fn(&Value),
    pub summary: fn(&dyn ClientHost, &mut dyn DrawContext),
    /// New battle log lines; `true` once the battle is over.
    pub record: fn(&mut dyn ClientHost, &[Value], bool),
    pub type_chart: fn(&dyn ClientHost, &mut dyn DrawContext, &Value, &Value, [f32;4], [f32;2], f32),
    pub panel: fn(&dyn ClientHost, &mut dyn DrawContext, &Value, Option<&Value>, bool, bool),
    pub switches: fn(&Value, &Value) -> Vec<Text>,
    pub reserved_top: fn(&Value, f32) -> f32,
    pub scroll: fn(f64),
    pub reset_scroll: fn(),
    pub color: fn(&Value, usize) -> Option<&'static str>,
    pub rows: fn(&dyn ClientHost, &Value, &[Value]) -> Vec<Row>,
    pub paint: fn(&dyn ClientHost, &mut dyn DrawContext, &Row, f32, f32),
}
static EXT: OnceLock<Extension> = OnceLock::new();
pub fn register(extension: Extension) { let _ = EXT.set(extension); }
pub(crate) fn extension() -> Option<&'static Extension> { EXT.get() }
