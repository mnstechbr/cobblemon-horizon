//! Thin dispatch. The Core never allocates a battle history without the extension.
use crate::battle_api::{extension, History};
use mod_api::{ClientHost, DrawContext, Text};
use crate::party::Pokemon;
use serde_json::{json, Value};

pub(crate) struct Timeline {
    pub(crate) turn: u32,
    history: Option<Box<dyn History>>,
    /// The fighters' entities the last state named.
    entities: Vec<Option<u32>>,
    /// Experience rows per player, set when the battle ends.
    xp: Vec<(u128, Value)>,
}
impl Default for Timeline {
    fn default() -> Self {
        Self { turn: 0, history: extension().map(|e| (e.history)()), entities: vec![], xp: vec![] }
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
    /// An HP change's cause (`[from] ability: Rough Skin|[of] p1a: x`), which arrives apart from the other lines.
    pub(crate) fn hp_event(&mut self, heal: bool, id: &str, from: Option<&str>) {
        let Some(from) = from else { return };
        let mut parts = vec![if heal { "-heal" } else { "-damage" }, id, ""];
        parts.extend(from.split('|'));
        self.event(&parts);
    }
    /// Whether the fighters' entities changed since the last call, so clients need a new state.
    pub(crate) fn moved(&mut self, now: Vec<Option<u32>>) -> bool {
        if !crate::config::get().battleExtras || self.entities == now { return false; }
        self.entities = now;
        true
    }
    pub(crate) fn earned(&mut self, player: u128, before: &[Pokemon], after: &[Pokemon]) {
        if crate::config::get().battleExtras { self.xp.push((player, xp_rows(before, after))); }
    }
    pub(crate) fn xp(&self, player: u128) -> &Value {
        self.xp.iter().find(|x| x.0 == player).map_or(&Value::Null, |x| &x.1)
    }
    pub(crate) fn view(&self) -> Value {
        self.history.as_ref().map_or(Value::Null, |h| h.view())
    }
}
/// [species, experience gained, old level, new level] of each Pokémon that earned some.
fn xp_rows(before: &[Pokemon], after: &[Pokemon]) -> Value {
    after.iter().filter_map(|a| {
        let b = before.iter().find(|b| b.uuid == a.uuid)?;
        (a.exp > b.exp).then(|| json!([a.species, a.exp - b.exp, b.level, a.level]))
    }).collect::<Vec<_>>().into()
}

#[test]
fn experience_rows_list_only_who_earned() {
    let before = [Pokemon::new("squirtle", 5).unwrap(), Pokemon::new("pidgey", 5).unwrap()];
    let mut after = before.clone();
    after[1].add_exp(5000);
    let rows = xp_rows(&before, &after);
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!((rows[0][0].as_str(), rows[0][1].as_u64(), rows[0][2].as_u64()), (Some("pidgey"), Some(5000), Some(5)));
    assert!(rows[0][3].as_u64() > Some(5));
}

pub(crate) fn plate(d: &mut dyn mod_api::BlockEntityDrawContext, mon: &Value, back: Option<mod_api::RenderTypeRef>, white: mod_api::RenderTypeRef) -> Result<(), String> {
    extension().map_or(Ok(()), |e| (e.plate)(d, mon, back, white))
}
pub(super) fn gained(rows: &Value) { if let Some(e) = extension() { (e.gained)(rows); } }
pub(super) fn summary(h: &dyn ClientHost, d: &mut dyn DrawContext) { if let Some(e) = extension() { (e.summary)(h, d); } }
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
pub(super) fn input_key(h: &mut dyn ClientHost, ev: &mut mod_api::InputKeyEvent<'_>) {
    if let Some(e) = extension() { (e.input_key)(h, ev); }
}
pub(super) fn overlay(h: &dyn ClientHost, d: &mut dyn DrawContext, s: &Value, bottoms: [f32; 2]) {
    if let Some(e) = extension() { (e.overlay)(h, d, s, bottoms); }
}
pub(super) fn switch_color(s: &Value, member: &Value) -> Option<u32> { (extension()?.switch_color)(s, member) }
pub(super) fn record(h: &mut dyn ClientHost, lines: &[Value], over: bool) {
    if let Some(e) = extension() { (e.record)(h, lines, over); }
}
pub(super) fn type_chart(h: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, state: &Value, rect: [f32;4], mouse: [f32;2], bottom: f32) {
    if let Some(e) = extension() { (e.type_chart)(h,d,m,state,rect,mouse,bottom); }
}
pub(super) fn switches(state: &Value, member: &Value) -> Vec<Text> {
    extension().map_or_else(Vec::new, |e| (e.switches)(state,member))
}
pub(super) fn reserved_top(state: &Value, h: f32) -> f32 {
    extension().map_or(0., |e| (e.reserved_top)(state,h))
}
