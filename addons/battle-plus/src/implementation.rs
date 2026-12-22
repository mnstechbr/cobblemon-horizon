use cobblemon::battle_api::{self, strong_ai, ui, wild};
use ui::{log_text, style, text};
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
mod extras;
mod log;
pub fn install() {
    use extras::*;
    battle_api::register(battle_api::Extension {
        history: || Box::<Timeline>::default(),
        hidden, toggle_odds, held_ball, draw_field, type_chart, panel, switches,
        reserved_top, scroll, reset_scroll, color: log::color, rows: log::rows, paint: log::paint,
    });
}
