//! Battle gimmicks in BattleGUI: ShowdownMoveset's gimmick flags, sanitised against the player's key items
//! (ShowdownActionRequest.sanitize), and BattleGimmickButton with its Z / Max / gimmick move tiles
//! (BattleMoveSelection.gimmickButtons). 1.8.4 ships no key items, so the buttons only show when the server's
//! `defaultKeyItems` grants them.
// GeneralPlayerData.keyItems is the config's defaultKeyItems, added on initialize, and nothing in 1.8.4 adds any other,
// so reading defaultKeyItems gives the same set without a per-player store.
use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::{ClientHost, SoundPlay};
use serde_json::{json, Value};

/// ShowdownMoveset.Gimmick ids, in getGimmicks order.
pub const IDS: [&str; 5] = ["mega", "ultra", "zmove", "max", "terastal"];

/// BattleGimmickButton's WIDTH / HEIGHT (drawn at SCALE 0.5) and SPACING; BattleBackButton.WIDTH.
pub const WIDTH: f32 = 36.0;
pub const HEIGHT: f32 = 34.0;
const SPACING: f32 = 26.0;
const BACK_WIDTH: f32 = 58.0;

// ---- server ------------------------------------------------------------------------------------------------------

/// The key item each gimmick needs (sanitize's TODO list of ids).
fn trigger_item(gimmick: &str) -> &'static str {
    match gimmick {
        "mega" => "cobblemon:key_stone",
        "max" => "cobblemon:dynamax_band",
        "terastal" => "cobblemon:tera_orb",
        _ => "cobblemon:z_ring",
    }
}

fn has_key_item(item: &str) -> bool {
    crate::config::get().defaultKeyItems.iter().any(|k| k == item || format!("cobblemon:{k}") == item)
}

/// One move of Showdown's canZMove / maxMoves.maxMoves list as a tile reads it: the cleaned id, its type (the
/// base move's when it has no data), target and disabled.
fn gimmick_move(m: &Value, base_type: &str) -> Value {
    if !m.is_object() {
        return Value::Null;
    }
    let id: String = m["move"].as_str().unwrap_or("").to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect();
    let kind = crate::party::move_data(&id).map_or(base_type, |d| d.kind.as_str());
    json!({ "id": id, "type": kind, "target": m["target"].as_str().unwrap_or("self"), "disabled": m["disabled"] == true })
}

/// The gimmick fields one slot's request carries to BattleGUI: `gimmicks` (getGimmicks after sanitize),
/// `gimmickMoves` (setGimmickMapping: canZMove, else maxMoves, per move) and `dynamaxed` (hasActiveGimmick).
/// `moves` is the slot's move list as requests_view built it.
pub fn view(active: &Value, moves: &[Value]) -> Value {
    let mut can_z = active["canZMove"].as_array().cloned();
    let can_dmax = active["canDynamax"] == true;
    let max_moves = active["maxMoves"]["maxMoves"].as_array().cloned();
    let dynamaxed = !can_dmax && max_moves.is_some();
    let mut flags = [active["canMegaEvo"] == true, active["canUltraBurst"] == true, can_z.is_some(), can_dmax, active["canTerastallize"].is_string()];
    for (i, g) in IDS.iter().enumerate() {
        if flags[i] && !has_key_item(trigger_item(g)) {
            flags[i] = false;
        }
    }
    if !flags[2] {
        can_z = None;
    }
    let gimmicks: Vec<&str> = if dynamaxed { vec![] } else { IDS.iter().zip(flags).filter(|(_, f)| *f).map(|(g, _)| *g).collect() };
    let mapping = can_z.or(max_moves);
    let gimmick_moves: Vec<Value> = moves
        .iter()
        .enumerate()
        .map(|(i, m)| mapping.as_ref().map_or(Value::Null, |g| gimmick_move(&g[i.min(g.len().saturating_sub(1))], m["type"].as_str().unwrap_or("normal"))))
        .collect();
    json!({ "gimmicks": gimmicks, "gimmickMoves": gimmick_moves, "dynamaxed": dynamaxed })
}

/// Splits a single-slot answer "move 1 mega" into the verb, the number and the gimmick suffix (" mega", or empty
/// when the last word is no gimmick id; MoveActionResponse.isValid's VALID_GIMMICK_IDS).
pub fn parse(text: &str) -> Option<(&str, usize, String)> {
    let mut w = text.split(' ');
    let verb = w.next()?;
    let n = w.next()?.parse::<usize>().ok()?;
    let suffix = match w.next() {
        Some(g) if IDS.contains(&g) => format!(" {g}"),
        Some(_) => return None,
        None => String::new(),
    };
    Some((verb, n, suffix))
}

// ---- client: BattleGimmickButton ---------------------------------------------------------------------------------

static TOGGLE_SOUND: AtomicBool = AtomicBool::new(false);

/// The gimmick buttons BattleMoveSelection shows for `req`: its gimmicks minus those another slot's answer already
/// used this turn (pendingGimmickUsedThisTurn), each with its rect right of the back button at `back` (x, y).
pub fn buttons(req: &Value, answers: &[Option<String>], back: [f32; 2]) -> Vec<(&'static str, [f32; 4])> {
    let used = |g: &str| answers.iter().flatten().any(|a| a.split(' ').next_back() == Some(g));
    IDS.iter()
        .filter(|g| req["gimmicks"].as_array().is_some_and(|v| v.iter().any(|x| x == **g)) && !used(g))
        .enumerate()
        .map(|(i, g)| (*g, [back[0] + BACK_WIDTH * 0.65 + SPACING * i as f32, back[1], WIDTH * 0.5, HEIGHT * 0.5]))
        .collect()
}

/// BattleGimmickButton.toggle: the anvil sound, played on the next client tick.
pub fn toggle(current: Option<&'static str>, g: &'static str) -> Option<&'static str> {
    TOGGLE_SOUND.store(true, Ordering::Relaxed);
    if current == Some(g) { None } else { Some(g) }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    if TOGGLE_SOUND.swap(false, Ordering::Relaxed) {
        host.play_local_sound(&SoundPlay::ui("minecraft:block.anvil.land"), 0);
    }
}

/// The gimmick a tile answers with: the toggled button's (Z-Power and Ultra Burst both make ZPowerTiles, which
/// answer "zmove"), or "max" for a Dynamaxed Pokémon's base tiles.
pub fn response_id(req: &Value, toggled: Option<&str>) -> Option<&'static str> {
    match toggled {
        Some("ultra") | Some("zmove") => Some("zmove"),
        Some(g) => IDS.iter().find(|i| **i == g).copied(),
        None if req["dynamaxed"] == true => Some("max"),
        None => None,
    }
}

/// The move tile `i` shows with `toggled` (GimmickTile): the gimmick move's id, type and target over the base move
/// when there is one; Z-Power and Max tiles without one can't be chosen.
pub fn tile(req: &Value, i: usize, toggled: Option<&str>) -> Value {
    let base = req["moves"][i].clone();
    let Some(g) = response_id(req, toggled) else { return base };
    let gm = &req["gimmickMoves"][i];
    let mut m = base;
    if gm.is_object() {
        for k in ["id", "type", "target"] {
            m[k] = gm[k].clone();
        }
        if gm["disabled"] == true {
            m["disabled"] = json!(true);
        }
    } else if g == "zmove" || g == "max" {
        m["disabled"] = json!(true);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(parse("move 2 mega"), Some(("move", 2, " mega".into())));
        assert_eq!(parse("move 2"), Some(("move", 2, String::new())));
        assert_eq!(parse("move 2 boom"), None);
        assert_eq!(parse("switch 3"), Some(("switch", 3, String::new())));
    }

    #[test]
    fn tiles() {
        let req = json!({
            "moves": [{"id": "tackle", "type": "normal", "target": "normal", "pp": 5}, {"id": "growl", "type": "normal", "target": "allAdjacentFoes", "pp": 5}],
            "gimmicks": ["zmove", "terastal"],
            "gimmickMoves": [{"id": "breakneckblitz", "type": "normal", "target": "normal", "disabled": false}, null],
            "dynamaxed": false,
        });
        assert_eq!(tile(&req, 0, Some("zmove"))["id"], "breakneckblitz");
        assert_eq!(tile(&req, 1, Some("zmove"))["disabled"], true);
        assert_eq!(tile(&req, 1, Some("terastal"))["id"], "growl");
        assert_eq!(tile(&req, 1, None)["disabled"], Value::Null);
        let b = buttons(&req, &[Some("move 1 terastal".into()), None], [9.0, 100.0]);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].0, "zmove");
        assert_eq!(b[0].1[0], 9.0 + 58.0 * 0.65);
        assert_eq!(response_id(&req, Some("ultra")), Some("zmove"));
    }
}
