//! Showdown protocol (sim/SIM-PROTOCOL.md) for the messages milestone M1 needs; everything else is `Other`.
//! Input is one BattleStream output chunk: "update\n|...", "sideupdate\np1\n|request|{..}" or "end\n{log json}".
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Hp {
    pub cur: u32,
    pub max: u32,
    /// "fnt", "par", "brn"... or empty.
    pub status: String,
}

/// "15/19", "15/19 par", "0 fnt".
pub fn parse_hp(s: &str) -> Option<Hp> {
    let (frac, status) = s.split_once(' ').unwrap_or((s, ""));
    let (cur, max) = frac.split_once('/').unwrap_or((frac, "0"));
    Some(Hp { cur: cur.parse().ok()?, max: max.parse().ok()?, status: status.into() })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// `|switch|p1a: Bulbasaur|Bulbasaur, L5, M|20/20` (also `drag`)
    Switch { ident: String, details: String, hp: Option<Hp> },
    /// `|move|p1a: Bulbasaur|Tackle|p2a: Charmander` (+ optional fields joined by '|', e.g. `[from] ability: Magic Bounce`)
    Move { user: String, mv: String, target: String, from: Option<String> },
    /// `|-damage|p2a: Charmander|15/19` (+ optional `[from] ...`)
    Damage { ident: String, hp: Option<Hp>, from: Option<String> },
    Heal { ident: String, hp: Option<Hp>, from: Option<String> },
    Faint(String),
    /// Winner's player name (the `name` given in `>player`).
    Win(String),
    Tie,
    Turn(u32),
    /// `side` is "p1"/"p2". The JSON is Showdown's request object (`active`, `side`, `wait`, `forceSwitch`...).
    Request { side: String, json: Value },
    Error { side: Option<String>, text: String },
    Other(String),
}

pub fn parse_chunk(chunk: &str) -> Vec<Msg> {
    let mut lines = chunk.lines();
    let side = match lines.next() {
        Some("sideupdate") => lines.next().map(str::to_owned),
        Some("end") => return vec![], // the full log as JSON; nothing new
        _ => None,
    };
    let mut out = vec![];
    // `|split|pN` is followed by the exact-HP line for that side and then the public (percent) line: keep the first.
    let mut skip_next = false;
    let mut after_split = false;
    for line in lines {
        if skip_next {
            skip_next = false;
            continue;
        }
        if line.starts_with("|split|") {
            after_split = true;
            continue;
        }
        if after_split {
            after_split = false;
            skip_next = true;
        }
        if let Some(m) = parse_line(line, side.as_deref()) {
            out.push(m);
        }
    }
    out
}

fn parse_line(line: &str, side: Option<&str>) -> Option<Msg> {
    let line = line.strip_prefix('|')?;
    let mut f = line.split('|');
    let kind = f.next()?;
    let mut arg = || f.next().unwrap_or("").to_owned();
    let from = |rest: String| (!rest.is_empty()).then_some(rest);
    Some(match kind {
        "switch" | "drag" => Msg::Switch { ident: arg(), details: arg(), hp: parse_hp(&arg()) },
        "move" => {
            let (user, mv, target) = (arg(), arg(), arg());
            Msg::Move { user, mv, target, from: from(f.by_ref().collect::<Vec<_>>().join("|")) }
        }
        // `from` keeps every optional argument after the HP (`[from] item: Leftovers|[of] p2a: ...`).
        "-damage" | "-heal" => {
            let (ident, hp) = (arg(), parse_hp(&arg()));
            let rest = from(f.by_ref().collect::<Vec<_>>().join("|"));
            if kind == "-damage" { Msg::Damage { ident, hp, from: rest } } else { Msg::Heal { ident, hp, from: rest } }
        }
        "faint" => Msg::Faint(arg()),
        "win" => Msg::Win(arg()),
        "tie" => Msg::Tie,
        "turn" => Msg::Turn(arg().parse().ok()?),
        // The request JSON may itself contain '|': take the raw rest of the line.
        "request" => {
            let json = line.strip_prefix("request|")?;
            if json.is_empty() {
                return None;
            }
            Msg::Request { side: side.unwrap_or("").into(), json: serde_json::from_str(json).ok()? }
        }
        "error" => Msg::Error { side: side.map(Into::into), text: line.strip_prefix("error|").unwrap_or("").into() },
        "" => return None,
        _ => Msg::Other(line.into()),
    })
}

/// PokemonBattle's dispatch queue: Showdown output is played one instruction at a time with the wait each
/// Cobblemon instruction leaves after itself (dispatchWaiting/dispatchGo, the action-effect holds of moves and
/// boosts, faint and send-out animations). Chunks go in as Showdown sends them; out come one-instruction chunks
/// ready this tick. A side's request waits behind the update Showdown sends after it (RequestInstruction is acted
/// on at the next turn), so choices open once the turn's lines have played.
/// shortcut: a request whose update lands in the next tick's poll is not held back; Showdown writes both in one go.
#[derive(Default)]
struct Pace {
    queue: std::collections::VecDeque<String>,
    /// Ticks before the next instruction.
    wait: u32,
    /// Ticks left on the last move's whole timeline (a MoveInstruction waits for the one before it).
    move_left: u32,
    last_switch: bool,
    win_waited: bool,
}

static PACE: std::sync::Mutex<Vec<(super::BattleId, Pace)>> = std::sync::Mutex::new(Vec::new());
/// Battles whose win comes from a capture (WinInstruction skips its 2 s wait, BattleCaptureAction).
static CAPTURED: std::sync::Mutex<Vec<super::BattleId>> = std::sync::Mutex::new(Vec::new());

pub fn skip_win_wait(id: super::BattleId) {
    CAPTURED.lock().unwrap().push(id);
}

/// Forget a battle's queue (it ended).
pub fn forget(id: super::BattleId) {
    PACE.lock().unwrap().retain(|(b, _)| *b != id);
    CAPTURED.lock().unwrap().retain(|b| *b != id);
}

/// Split an `update` chunk into units of one instruction (`|split|pN` with its two lines is one).
fn units(chunk: &str) -> Vec<String> {
    let mut lines = chunk.lines();
    if lines.next() != Some("update") {
        return vec![chunk.to_owned()];
    }
    let mut out = vec![];
    let mut cur: Vec<&str> = vec![];
    let mut need = 0;
    for l in lines {
        if need > 0 {
            cur.push(l);
            need -= 1;
            if need == 0 {
                out.push(format!("update\n{}", cur.join("\n")));
                cur.clear();
            }
            continue;
        }
        if l.starts_with("|split|") {
            cur.push(l);
            need = 2;
            continue;
        }
        if l.is_empty() || l == "|" {
            continue;
        }
        out.push(format!("update\n{l}"));
    }
    if !cur.is_empty() {
        out.push(format!("update\n{}", cur.join("\n")));
    }
    out
}

/// The instruction line of a unit (the private line of a split).
fn unit_line(unit: &str) -> &str {
    let mut it = unit.lines().skip(1);
    let first = it.next().unwrap_or("");
    if first.starts_with("|split|") { it.next().unwrap_or("") } else { first }
}

fn kind(line: &str) -> &str {
    line.strip_prefix('|').and_then(|l| l.split('|').next()).unwrap_or("")
}

/// Seconds × 20 each instruction waits after itself (battles/interpreter/instructions).
fn wait_after(line: &str, last_switch: bool) -> u32 {
    let popup = if line.contains("[from] ability:") { 10 } else { 0 };
    popup + match kind(line) {
        "-block" | "-center" | "-combine" | "-endability" | "-enditem" | "-item" | "-clearboost" | "-clearallboost"
        | "-clearnegativeboost" | "-fail" | "-fieldend" | "-fieldstart" | "-setboost" | "-singlemove" | "-singleturn"
        | "-waiting" | "-weather" => 30,
        "-sidestart" | "-sideend" | "-swapboost" | "-mustrecharge" => 40,
        "-fieldactivate" => 50,
        "-copyboost" | "-invertboost" | "-mega" | "-terastallize" | "-zpower" | "-zbroken" | "-sethp" | "swap"
        | "-curestatus" | "-status" | "-end" | "-formechange" | "detailschange" | "-immune" | "-heal" | "-transform"
        | "-ability" => 20,
        // boost.json / unboost.json hold "effects" 0.85 s; generic_damage (non-move damage) 0.3 s.
        "-boost" | "-unboost" => 17,
        "-damage" if line.contains("[from]") => 6,
        // generic_move holds 1.3 s (animation at 1.2 s, impact, 0.1 s).
        "move" => 26,
        // FaintInstruction: 2.5 s faint, then its line and 0.5 s.
        "faint" => 60,
        // SEND_OUT_DURATION, or 0.5 s for a switch right after another.
        "switch" | "drag" => if last_switch { 10 } else { 30 },
        _ => 0,
    }
}

/// The instruction lines queued after the move just given out, up to the next move or turn (MoveInstruction's
/// subsequent instructions).
pub fn upcoming(id: super::BattleId) -> Vec<String> {
    let all = PACE.lock().unwrap();
    let Some((_, p)) = all.iter().find(|(b, _)| *b == id) else { return vec![] };
    p.queue.iter().map(|u| unit_line(u)).take_while(|l| !matches!(kind(l), "move" | "turn")).map(String::from).collect()
}

/// Showdown getSlot() offsets multi's second actor by the first actor's active count.
/// p3b and p4b are each the first (and only) slot in that actor's own list.
pub(crate) fn actor_slot(ident: &str) -> Option<usize> {
    match ident.as_bytes() {
        [b'p', b'1' | b'2', c @ b'a'..=b'c', ..] => Some(usize::from(*c - b'a')),
        [b'p', b'3' | b'4', b'b', ..] => Some(0),
        _ => None,
    }
}

/// Resolve the slots only when dispatching the move, after earlier switches and swaps.
/// An explicit empty spread means nobody was hit. Only absence means use the single target.
pub(crate) fn spread_idents<'a>(rest: Option<&str>, active: impl Fn(&str, usize) -> Option<&'a str>) -> Option<Vec<String>> {
    let slots = rest?.split('|').find_map(|f| f.trim().strip_prefix("[spread]"))?;
    let mut targets = Vec::new();
    for key in slots.split(',').map(str::trim).filter(|s| s.len() == 3) {
        let Some(slot) = actor_slot(key) else { continue };
        let Some(uuid) = active(&key[..2], slot).filter(|u| !u.is_empty()) else { continue };
        let ident = format!("{key}: {uuid}");
        if !targets.contains(&ident) {
            targets.push(ident);
        }
    }
    Some(targets)
}

#[test]
fn spread_resolves_current_slots_and_preserves_an_empty_hit_list() {
    let active = |side: &str, slot| match (side, slot) {
        ("p1", 1) => Some("ally"),
        ("p2", 0) => Some("switched"),
        ("p2", 1) => Some(""),
        ("p2", 2) => Some("third"),
        ("p4", 0) => Some("multi"),
        _ => None,
    };
    let lines = parse_chunk("update\n|move|p1a: u|Surf|p2a: switched|[from] ability: Test|[spread] p2a,p1b,p2b,p2c,p2a");
    let Msg::Move { from, .. } = &lines[0] else { panic!() };
    assert_eq!(spread_idents(from.as_deref(), active).unwrap(), ["p2a: switched", "p1b: ally", "p2c: third"]);
    assert_eq!(spread_idents(Some("[spread] p4b"), active).unwrap(), ["p4b: multi"]);
    assert_eq!(spread_idents(Some("[spread] "), active), Some(vec![]));
    assert_eq!(spread_idents(Some("[from] move: Metronome"), active), None);
    assert_eq!(spread_idents(None, active), None);
}

/// MoveInstruction: the instructions after the move wait `hold` ticks (its "effects" hold), the next move `total`.
pub fn hold(id: super::BattleId, hold: u32, total: u32) {
    if let Some((_, p)) = PACE.lock().unwrap().iter_mut().find(|(b, _)| *b == id) {
        p.wait = hold;
        p.move_left = total.max(hold);
    }
}

/// A wait at `speed` percent; nothing that waited stops waiting.
fn quicker(ticks: u32, speed: i32) -> u32 {
    (ticks * 100).div_ceil(speed.clamp(100, 400) as u32)
}

#[test]
fn battle_speed_shortens_every_wait_but_keeps_order_gaps() {
    assert_eq!((quicker(26, 100), quicker(26, 200), quicker(66, 400), quicker(1, 400), quicker(0, 400)), (26, 13, 17, 1, 0));
}

/// Queue this tick's chunks and give back the instructions due now, in order.
pub fn pace(chunks: Vec<(super::BattleId, String)>) -> Vec<(super::BattleId, String)> {
    let mut all = PACE.lock().unwrap();
    let mut held: Vec<(super::BattleId, String)> = vec![];
    for (i, (id, chunk)) in chunks.iter().enumerate() {
        let p = match all.iter().position(|(b, _)| b == id) {
            Some(i) => &mut all[i].1,
            None => {
                all.push((*id, Pace::default()));
                &mut all.last_mut().unwrap().1
            }
        };
        let update_follows = chunks[i + 1..].iter().any(|c| c.0 == *id && c.1.starts_with("update"));
        if chunk.starts_with("sideupdate") && chunk.contains("|request|") && update_follows {
            held.push((*id, chunk.clone()));
            continue;
        }
        p.queue.extend(units(chunk));
        if chunk.starts_with("update") && !update_follows {
            for (_, c) in held.iter().filter(|h| h.0 == *id) {
                p.queue.push_back(c.clone());
            }
            held.retain(|h| h.0 != *id);
        }
    }
    let captured = CAPTURED.lock().unwrap().clone();
    let cfg = crate::config::get();
    let speed = if cfg.battleExtras { cfg.battleAnimationSpeed } else { 100 };
    let mut out = vec![];
    for (id, p) in all.iter_mut() {
        p.wait = p.wait.saturating_sub(1);
        p.move_left = p.move_left.saturating_sub(1);
        while p.wait == 0 {
            let Some(u) = p.queue.front() else { break };
            let line = unit_line(u);
            let k = kind(line);
            if k == "move" && p.move_left > 0 {
                p.wait = p.move_left;
                break;
            }
            // WinInstruction waits 2 s before the battle ends (none after a capture); here before its line.
            if (k == "win" || k == "tie") && !p.win_waited && !captured.contains(id) {
                p.win_waited = true;
                p.wait = quicker(40, speed);
                break;
            }
            let u = p.queue.pop_front().unwrap();
            let line = unit_line(&u).to_owned();
            p.wait = quicker(wait_after(&line, p.last_switch), speed);
            p.last_switch = matches!(kind(&line), "switch" | "drag");
            if kind(&line) == "move" {
                p.move_left = quicker(66, speed);
            }
            out.push((*id, u));
        }
    }
    out
}

#[cfg(test)]
#[test]
fn paces_instructions() {
    let id = 9_999;
    let req = "sideupdate\np1\n|request|{}".to_owned();
    let upd = "update\n|\n|split|p1\n|switch|p1a: a|A|20/20\n|switch|p1a: a|A|100/100\n|move|p1a: a|Tackle|p2a: b\n|turn|1".to_owned();
    let first = pace(vec![(id, req), (id, upd)]);
    assert_eq!(first.len(), 1);
    assert!(first[0].1.contains("|split|p1") && first[0].1.lines().count() == 4);
    let mut rest = vec![];
    for _ in 0..200 {
        rest.extend(pace(vec![]).into_iter().filter(|c| c.0 == id).map(|c| c.1));
    }
    assert_eq!(rest.len(), 3);
    assert!(rest[0].contains("|move|") && rest[1].contains("|turn|") && rest[2].contains("|request|"));
    forget(id);
}

#[cfg(test)]
#[test]
fn parses_chunks() {
    let c = "update\n|\n|t:|1\n|split|p1\n|switch|p1a: Bulbasaur|Bulbasaur, L5, M|20/20\n|switch|p1a: Bulbasaur|Bulbasaur, L5, M|100/100\n|move|p1a: Bulbasaur|Tackle|p2a: Charmander\n|-damage|p2a: Charmander|0 fnt\n|faint|p2a: Charmander\n|win|p1uuid\n|turn|3";
    let m = parse_chunk(c);
    assert_eq!(m[0], Msg::Other("t:|1".into()));
    assert_eq!(m[1], Msg::Switch { ident: "p1a: Bulbasaur".into(), details: "Bulbasaur, L5, M".into(), hp: Some(Hp { cur: 20, max: 20, status: "".into() }) });
    assert!(matches!(&m[2], Msg::Move { mv, .. } if mv == "Tackle"));
    assert!(matches!(&m[3], Msg::Damage { hp: Some(Hp { cur: 0, status, .. }), .. } if status == "fnt"));
    let h = parse_chunk("update\n|-heal|p2a: x|20/20|[from] drain|[of] p1a: y");
    assert!(matches!(&h[0], Msg::Heal { from: Some(r), .. } if r == "[from] drain|[of] p1a: y"));
    assert_eq!(&m[4..], &[Msg::Faint("p2a: Charmander".into()), Msg::Win("p1uuid".into()), Msg::Turn(3)]);
    let r = parse_chunk("sideupdate\np2\n|request|{\"wait\":true,\"side\":{\"id\":\"p2\"}}");
    assert!(matches!(&r[0], Msg::Request { side, json } if side == "p2" && json["wait"] == true));
    let e = parse_chunk("sideupdate\np1\n|error|[Invalid choice] nope");
    assert_eq!(e[0], Msg::Error { side: Some("p1".into()), text: "[Invalid choice] nope".into() });
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::protocol::PACE", PACE.lock().map_or(0, |g| g.len())));
    out.push(("battle::protocol::CAPTURED", CAPTURED.lock().map_or(0, |g| g.len())));
}
