//! `/cobblemon_testbattle`: one Bulbasaur vs Charmander battle on the Showdown thread, both sides picking random
//! moves from the game thread's server tick; the result goes to chat.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use super::protocol::Msg;
use super::{BattleId, BattleMon};

pub const COMMAND: &str = "cobblemon_testbattle";

/// Answers every move request with a random usable move (Cobblemon's RandomBattleAI), and keeps a tally.
#[derive(Default)]
pub struct AutoPlayer {
    pub turn: u32,
    pub damage: u32,
    pub winner: Option<String>,
    rng: u64,
}

impl AutoPlayer {
    pub fn on_msg(&mut self, m: &Msg) -> Option<String> {
        match m {
            Msg::Turn(t) => self.turn = *t,
            Msg::Damage { .. } => self.damage += 1,
            Msg::Win(w) => self.winner = Some(w.clone()),
            Msg::Tie => self.winner = Some("tie".into()),
            Msg::Request { side, json } if json["wait"] != true => {
                let moves = json["active"][0]["moves"].as_array()?;
                // Showdown omits PP for locked moves. Kotlin also represents
                // forced moves with 100/100 PP and a self target.
                let usable: Vec<usize> = (0..moves.len()).filter(|&i| {
                    let m = &moves[i];
                    (m["pp"] == 100 && m["maxpp"] == 100 && m["target"] == "self")
                        || (m["disabled"] != true && m["pp"].as_i64().is_none_or(|pp| pp > 0))
                }).collect();
                if usable.is_empty() {
                    let index = moves.iter().position(|m| m["id"] == "struggle")?;
                    return Some(format!(">{side} move {}", index + 1));
                }
                if self.rng == 0 {
                    self.rng = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64 | 1);
                }
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                return Some(format!(">{side} move {}", usable[self.rng as usize % usable.len()] + 1));
            }
            _ => {}
        }
        None
    }
}

static RUNNING: Mutex<Option<HashMap<BattleId, (AutoPlayer, Instant)>>> = Mutex::new(None);

/// Starts the battle; returns the line to show the player.
pub fn run() -> String {
    let p1 = [BattleMon::new("bulbasaur", 5, "overgrow", &[("tackle", 35), ("growl", 40)])];
    let p2 = [BattleMon::new("charmander", 5, "blaze", &[("scratch", 35), ("growl", 40)])];
    let id = super::start_battle("Bulbasaur", &p1, "Charmander", &p2);
    RUNNING.lock().unwrap().get_or_insert_default().insert(id, (AutoPlayer::default(), Instant::now()));
    format!("Test battle {id} started: Bulbasaur vs Charmander")
}

/// Call every server tick with that tick's `poll()`: answers requests, returns finished-battle lines for chat.
pub fn tick(chunks: &[(BattleId, String)]) -> Vec<String> {
    if chunks.is_empty() {
        return vec![];
    }
    let mut lock = RUNNING.lock().unwrap();
    let running = lock.get_or_insert_default();
    let mut done = vec![];
    for (id, chunk) in chunks {
        let Some((auto, started)) = running.get_mut(id) else { continue };
        let id = *id;
        for m in super::protocol::parse_chunk(chunk) {
            if let Msg::Error { text, .. } = &m {
                done.push(format!("Test battle {id} error: {text}"));
                auto.winner.get_or_insert_with(|| "nobody (error)".into());
            }
            if let Some(choice) = auto.on_msg(&m) {
                super::send(id, vec![choice]);
            }
        }
        if let Some(w) = &auto.winner {
            done.push(format!("Test battle {id}: {w} won after {} turns ({} ms)", auto.turn, started.elapsed().as_millis()));
            super::end_battle(id);
            running.remove(&id);
        }
    }
    done
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::debug::RUNNING", RUNNING.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}

#[test]
fn wild_ai_honours_pp_and_forced_moves() {
    use serde_json::json;
    let mut ai = AutoPlayer::default();
    let mut choose = |moves| ai.on_msg(&Msg::Request {
        side: "p2".into(), json: json!({"active": [{"moves": moves}]}),
    });
    assert_eq!(choose(json!([{"pp": 0}, {"pp": 3, "disabled": true}, {"pp": 4}])).as_deref(), Some(">p2 move 3"));
    assert_eq!(choose(json!([{"id": "thrash"}])).as_deref(), Some(">p2 move 1"));
    assert_eq!(choose(json!([{"id": "struggle", "pp": 0}])).as_deref(), Some(">p2 move 1"));
    assert_eq!(choose(json!([{"pp": 100, "maxpp": 100, "target": "self", "disabled": true}])).as_deref(), Some(">p2 move 1"));
}
