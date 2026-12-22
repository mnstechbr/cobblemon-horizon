use super::{ClientHost, DrawContext, Value};
use crate::battle_api::{extension, Row};
pub(super) use crate::battle_api::Kind;

pub(super) fn color(arg: &Value, viewer: usize) -> Option<&'static str> {
    (extension()?.color)(arg,viewer)
}
pub(super) fn rows(host: &dyn ClientHost, state: &Value, entries: &[Value]) -> Vec<Row> {
    if let Some(e) = extension() { return (e.rows)(host,state,entries); }
    entries.iter().flat_map(|entry| {
        host.text_split(&super::log_text(entry,None),146).unwrap_or_default()
    }).map(|line| Row(line,Kind::Normal)).collect()
}
pub(super) fn paint(host: &dyn ClientHost, d: &mut dyn DrawContext, row: &Row, x: f32, y: f32) {
    if let Some(e) = extension() { (e.paint)(host,d,row,x,y); }
}
