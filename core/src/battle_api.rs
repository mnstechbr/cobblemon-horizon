//! Stable, dependency-first entry points for battle overlays and public events.
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
use std::sync::OnceLock;
pub mod config { pub use crate::config::{Config, get}; }
pub mod ball { pub use crate::ball::BALLS; }
pub mod party { pub use crate::party::{SpeciesData, MoveData, form_data, move_data}; }
pub mod strong_ai { pub use crate::battle::strong_ai::{TYPES, mult, type_immune_ability}; }
pub mod wild { pub use crate::battle::wild::effect; }
pub mod ui { pub use crate::battle::ui::{TYPES, blit, text, style, hovered, spread_damage, log_text}; }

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
