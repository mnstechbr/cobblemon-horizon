//! Thin dispatch. The Core never allocates a battle history without the extension.
use crate::battle_api::{extension, History};
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;

pub(crate) struct Timeline {
    pub(crate) turn: u32,
    history: Option<Box<dyn History>>,
}
impl Default for Timeline {
    fn default() -> Self {
        Self { turn: 0, history: extension().map(|e| (e.history)()) }
    }
}
impl Timeline {
    pub(crate) fn arrive(&mut self, id: &str) { if let Some(h) = &mut self.history { h.arrive(id); } }
    pub(crate) fn depart(&mut self, id: &str) { if let Some(h) = &mut self.history { h.depart(id); } }
    pub(crate) fn reveal_move(&mut self, id: &str, name: &str) {
        if let Some(h) = &mut self.history { h.reveal_move(id, name); }
    }
    pub(crate) fn event(&mut self, parts: &[&str]) {
        if let Some(h) = &mut self.history { h.event(parts, self.turn); }
    }
    pub(crate) fn view(&self) -> Value {
        self.history.as_ref().map_or(Value::Null, |h| h.view())
    }
}
pub(super) fn reset_scroll() { if let Some(e) = extension() { (e.reset_scroll)(); } }
pub(super) fn scroll(n: f64) { if let Some(e) = extension() { (e.scroll)(n); } }
pub(super) fn hidden() -> bool { extension().is_none_or(|e| (e.hidden)()) }
pub(super) fn toggle_odds() { if let Some(e) = extension() { (e.toggle_odds)(); } }
pub(super) fn held_ball(h: &dyn ClientHost) -> Option<&'static str> { (extension()?.held_ball)(h) }
pub(super) fn draw_field(h: &dyn ClientHost, d: &mut dyn DrawContext, v: &Value) {
    if let Some(e) = extension() { (e.draw_field)(h,d,v); }
}
pub(super) fn panel(h: &dyn ClientHost, d: &mut dyn DrawContext, s: &Value, tile: Option<&Value>, capture: bool, log: bool) {
    if let Some(e) = extension() { (e.panel)(h,d,s,tile,capture,log); }
}
pub(super) fn type_chart(h: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, slot: &Value, rect: [f32;4], mouse: [f32;2], bottom: f32) {
    if let Some(e) = extension() { (e.type_chart)(h,d,m,slot,rect,mouse,bottom); }
}
pub(super) fn switches(state: &Value, member: &Value) -> Vec<Text> {
    extension().map_or_else(Vec::new, |e| (e.switches)(state,member))
}
pub(super) fn reserved_top(state: &Value, h: f32) -> f32 {
    extension().map_or(0., |e| (e.reserved_top)(state,h))
}
