use cobblemon::battle_api::{self, strong_ai, ui, wild};
use ui::{log_text, style, text};
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
mod extras;
mod log;
mod record;
pub fn install(r: &mut dyn mod_api::Registrar) {
    extras::register_keys(r);
    use extras::*;
    battle_api::register(battle_api::Extension {
        history: || Box::<Timeline>::default(),
        hidden, toggle_odds, held_ball, draw_field, type_chart, panel, switches,
        input_key, plate, gained, summary, overlay, switch_color, skin: extras::SKIN, record: record::record,
        reserved_top, scroll, reset_scroll, color: log::color, rows: log::rows, paint: log::paint,
    });
}
