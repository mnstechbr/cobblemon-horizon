//! Battle+ log decoration, derived only from the public side order sent to this viewer.
use super::{ClientHost, DrawContext, Text, Value, style, text};

const ALLY: &str = "#78F39A";
const FOE: &str = "#FF787F";
const MOVE: &str = "#CF9BFF";

fn team(slot: &str) -> Option<usize> {
    match slot.get(..2)? {
        "p1" | "p3" => Some(0),
        "p2" | "p4" => Some(1),
        _ => None,
    }
}
fn perspective(state: &Value) -> Option<usize> {
    state["extras"]["turn"].as_u64()?;
    // A fainted lead can leave a null slot. Try the partner, then the opposing side.
    for side in 0..2 {
        for mon in state["sides"][side].as_array().into_iter().flatten() {
            if let Some(owner) = mon["pnx"].as_str().and_then(team) {
                return Some(owner ^ side);
            }
        }
    }
    if state["spectating"] == true {
        Some(0)
    } else {
        None
    }
}
pub(super) fn color(arg: &Value, viewer: usize) -> Option<&'static str> {
    if arg["k"]
        .as_str()
        .is_some_and(|key| key.starts_with("cobblemon.move."))
    {
        return Some(MOVE);
    }
    let owner = team(arg["actorSlot"].as_str()?)?;
    Some(if owner == viewer { ALLY } else { FOE })
}

fn heading(state: &Value, actor: &str, own: bool) -> Text {
    let side = if own { 0 } else { 1 };
    let name = state["sides"][side]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|mon| {
            mon["pnx"]
                .as_str()?
                .starts_with(actor)
                .then(|| mon["actor"].as_str())
                .flatten()
                .filter(|s| !s.is_empty())
        });
    let title = match name {
        Some(name) => Text::literal(name),
        None if state["spectating"] == true => Text::literal(actor.to_uppercase()),
        None => Text::translate(
            if own {
                "cobblemon.extra.ally"
            } else {
                "cobblemon.extra.foe"
            },
            vec![],
        ),
    };
    title.with_style(style(true, false, Some(if own { ALLY } else { FOE })))
}

use cobblemon::battle_api::{Kind, Row};

fn kind(v: &Value, viewer: usize) -> Kind {
    match v["k"].as_str() {
        Some("cobblemon.battle.turn") => Kind::Turn,
        Some(
            "cobblemon.battle.used_move"
            | "cobblemon.battle.used_move_on"
            | "cobblemon.battle.ability.magicbounce",
        ) => v["a"][0]["actorSlot"]
            .as_str()
            .and_then(team)
            .map_or(Kind::Normal, |side| Kind::Actor(side == viewer)),
        _ => Kind::Normal,
    }
}

pub(super) fn rows(host: &dyn ClientHost, state: &Value, entries: &[Value]) -> Vec<Row> {
    let viewer = perspective(state);
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Some(side) = viewer {
            match kind(entry, side) {
                Kind::Turn => {
                    let n = entry["a"][0]["l"].as_str().unwrap_or("");
                    let title = Text::translate("cobblemon.extra.turn", vec![Text::literal(n)])
                        .with_style(style(true, false, Some("#FFE696")));
                    result.push(Row(title, Kind::Turn));
                    continue;
                }
                kind @ Kind::Actor(own) => {
                    let source = entry["a"][0]["actorSlot"].as_str().unwrap_or("");
                    result.push(Row(heading(state, source, own), kind));
                }
                Kind::Normal => {}
            }
        }
        let message = super::log_text(entry, viewer);
        result.extend(
            host.text_split(&message, 146)
                .unwrap_or_default()
                .into_iter()
                .map(|line| Row(line, Kind::Normal)),
        );
    }
    result
}

pub(super) fn paint(host: &dyn ClientHost, d: &mut dyn DrawContext, row: &Row, x: f32, y: f32) {
    let w = host.text_width(&row.0).unwrap_or(1).max(1) as f32;
    let scale = (136. / w).min(0.9);
    let left = match row.1 {
        Kind::Normal => return,
        Kind::Turn => {
            let span = ((151. - w * scale) / 2. - 4.).max(0.);
            d.fill([x + 2., y + 4., span, 1.], 0xffbb9953);
            d.fill([x + 149. - span, y + 4., span, 1.], 0xffbb9953);
            x + (151. - w * scale) / 2.
        }
        Kind::Actor(own) => {
            d.fill([x, y, 151., 10.], if own { 0xe518392d } else { 0xe54a242c });
            d.fill([x, y, 2., 10.], if own { 0xff78f39a } else { 0xffff787f });
            x + 5.
        }
    };
    text(d, row.0.clone(), left, y + 1., scale, 1., false, None);
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn battle_log_distinguishes_mirrors_partners_and_spectators() {
        let mut state = json!({"extras":{"turn":2},"sides":[[null,{"pnx":"p4a"}],[{"pnx":"p1b"}]]});
        let mut v = json!({"k":"cobblemon.battle.used_move_on","a":[{"k":"cobblemon.species.oddish.name","actorSlot":"p2"},{"k":"cobblemon.move.absorb"},{"k":"cobblemon.species.oddish.name","actorSlot":"p3"}]});
        let side = perspective(&state).unwrap();
        assert_eq!(side, 1);
        assert_eq!(kind(&v, side), Kind::Actor(true));
        for (i, c) in [ALLY, MOVE, FOE].iter().enumerate() {
            assert_eq!(color(&v["a"][i], side), Some(*c))
        }
        state["sides"] = json!([[], []]);
        state["spectating"] = json!(true);
        assert_eq!(kind(&v, perspective(&state).unwrap()), Kind::Actor(false));
        v["k"] = json!("cobblemon.battle.turn");
        assert_eq!(kind(&v, 0), Kind::Turn);
        state["extras"] = Value::Null;
        assert_eq!(perspective(&state), None);
    }
}
