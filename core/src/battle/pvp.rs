//! Player-vs-player battles (BattleBuilder.pvp1v1 / pvp2v2 + PokemonBattle with PlayerBattleActors): singles,
//! doubles, triples and 2v2 multi battles, with spectators (SpectateBattleHandler). Each actor answers Showdown's
//! requests from BattleGUI through the shared `wild::ACTION` channel ("move 1", "choose move 1 +2, switch 3",
//! "forfeit", "unspectate"); everyone watching gets the same `wild::STATE` JSON, seen from their own side.
//! The challenge flow that starts these lives in challenge.rs.
use std::sync::Mutex;

use mod_api::ServerHost;
use serde_json::{json, Value};

use super::protocol::{parse_chunk, Msg};
use super::wild::{hp_line, line, minor_lines, move_lines, mon_name, tr};
use super::BattleId;
use crate::party::{self, Pokemon};

/// ColourLibrary: the player's own side, an ally, the opposing lead actor and its ally.
pub const SIDE_1: u32 = 0x2993F9;
pub const SIDE_1_ALLY: u32 = 0x34C2AC;
pub const SIDE_2: u32 = 0xE43838;
pub const SIDE_2_ALLY: u32 = 0xD55ABA;
/// BattleMessagePane keeps this many lines.
const LOG_SIZE: usize = 100;

/// BattleTypes: Showdown's gameType. Royal (freeforall) is left out, as the challenge screen leaves it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Singles,
    Doubles,
    Triples,
    Multi,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Singles, Kind::Doubles, Kind::Triples, Kind::Multi];

    /// The gameType, also the `cobblemon.battle.types.<name>` lang key.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Singles => "singles",
            Kind::Doubles => "doubles",
            Kind::Triples => "triples",
            Kind::Multi => "multi",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == s)
    }

    pub fn actors_per_side(self) -> usize {
        if self == Kind::Multi { 2 } else { 1 }
    }

    pub fn slots_per_actor(self) -> usize {
        match self {
            Kind::Doubles => 2,
            Kind::Triples => 3,
            _ => 1,
        }
    }

    pub fn pokemon_per_side(self) -> usize {
        self.actors_per_side() * self.slots_per_actor()
    }
}

/// BattleFormat: gen 9 Cobblemon rules, and the challenge screen's level rule (adjustLevel, -1 for none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub kind: Kind,
    pub adjust_level: i32,
    /// pvp1v1's cloneParties (also on with adjust_level) and healFirst.
    pub clone: bool,
    pub heal: bool,
    /// BattleFormat.setBattleRules: the rule names replacing the ruleset (comma-separated), None for the default.
    pub rules: Option<&'static str>,
}

/// BattleConfigureGUI.levelRulesetOption: Anything Goes, Level 50, 100 and 5 All.
pub const LEVEL_RULES: [i32; 4] = [-1, 50, 100, 5];

impl Format {
    /// BattleFormat.toFormatJSON (the bag clause never reaches Showdown).
    pub fn to_json(&self) -> String {
        let rules = match self.rules {
            Some(csv) => serde_json::to_string(&csv.split(',').filter(|r| !r.trim().is_empty()).collect::<Vec<_>>()).unwrap_or_default(),
            None => r#"["Obtainable","+Past","+Unobtainable"]"#.into(),
        };
        format!(r#"{{"mod":"cobblemon","gameType":"{}","gen":9,"ruleset":{rules},"effectType":"Format"}}"#, self.kind.name())
    }

    /// A plain format of `kind` at `adjust_level` (-1 for none).
    pub fn new(kind: Kind, adjust_level: i32) -> Format {
        Format { kind, adjust_level, clone: false, heal: false, rules: None }
    }

    fn cloned(&self) -> bool {
        self.clone || self.adjust_level > 0
    }
}

struct Actor {
    player: u128,
    name: String,
    /// p1..p4: side 1 is odd, side 2 even.
    sid: String,
    side: usize,
    team: Vec<Pokemon>,
    /// The uuid in each active slot ("" while empty).
    active: Vec<String>,
    request: Value,
    must_choose: bool,
    /// Where the player stood when the battle started (EntityBackedBattleActor.initialPos).
    start: [f64; 3],
}

struct Battle {
    id: BattleId,
    format: Format,
    actors: Vec<Actor>,
    spectators: Vec<u128>,
    /// (Pokémon, opponent it faced at a turn) by uuid: BattlePokemon.facedOpponents.
    faced: Vec<(String, String)>,
    /// Some(winner text) when Showdown ended it, Some("") for a tie or a stop.
    over: Option<String>,
    /// BattleMessagePane lines; some read differently for one player (`actor.sendMessage` vs the others').
    log: Vec<(Value, Option<(Vec<u128>, Value)>)>,
    /// adjustLevel battles fight with healed, re-levelled copies: nothing goes back to the parties.
    cloned: bool,
    /// The weather's id, for WeatherInstruction's end line.
    weather: String,
    timeline: crate::battle::extras::Timeline,
}

static BATTLES: Mutex<Vec<Battle>> = Mutex::new(vec![]);

pub fn in_battle(player: u128) -> bool {
    BATTLES.lock().unwrap().iter().any(|b| b.actors.iter().any(|a| a.player == player))
}

/// PokemonBattle.stop (/stopbattle, BattleRegistry.onPlayerDisconnect): ends at the next tick, nobody winning.
pub fn stop(player: u128) -> bool {
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.actors.iter().any(|a| a.player == player)) else { return false };
    b.over.get_or_insert_with(String::new);
    true
}

/// A player leaves: their battle stops and they stop watching any.
pub fn logged_out(player: u128) {
    stop(player);
    for b in BATTLES.lock().unwrap().iter_mut() {
        b.spectators.retain(|s| *s != player);
    }
    super::wild::unspectate(player);
    crate::npc::battle::unspectate(player);
}

/// Each battle's two sides (0 and 1) as their Pokémon out.
pub(crate) fn sides() -> Vec<(Vec<u32>, Vec<u32>)> {
    let side = |b: &Battle, s: usize| b.actors.iter().filter(|a| a.side == s).flat_map(|a| super::wild::out_entities(a.player)).collect();
    BATTLES.lock().unwrap().iter().map(|b| (side(b, 0), side(b, 1))).collect()
}

/// The sent-out entity of the Pokémon `ident` names.
fn entity_at(b: &Battle, ident: &str) -> Option<u32> {
    b.actors.iter().find(|a| a.sid == sid_of(ident)).and_then(|a| crate::party::sendout::entity_of(a.player, uuid_of(ident)))
}

fn sid_of(ident: &str) -> &str {
    ident.get(..2).unwrap_or("")
}

/// `p1a: <uuid>` â†’ slot 0.
fn slot_of(ident: &str) -> Option<usize> {
    super::protocol::actor_slot(ident)
}

fn uuid_of(ident: &str) -> &str {
    ident.split_once(": ").map_or("", |(_, u)| u)
}

impl Battle {
    fn actor(&mut self, sid: &str) -> Option<&mut Actor> {
        self.actors.iter_mut().find(|a| a.sid == sid)
    }

    fn mon(&mut self, ident: &str) -> Option<&mut Pokemon> {
        let uuid = uuid_of(ident).to_owned();
        self.actor(sid_of(ident))?.team.iter_mut().find(|m| m.uuid == uuid)
    }

    fn name_of(&mut self, ident: &str) -> Value {
        self.mon(ident).map_or(json!({ "l": ident }), |m| super::wild::log_actor(mon_name(m), ident))
    }

    fn log(&mut self, v: Value) {
        self.log_own(v, None);
    }

    /// A line `owners` read as `own` and everyone else as `v`.
    fn log_own(&mut self, v: Value, own: Option<(Vec<u128>, Value)>) {
        self.log.push((v, own));
        let extra = self.log.len().saturating_sub(LOG_SIZE);
        self.log.drain(..extra);
    }

    /// Everyone who sees this battle's screen.
    fn viewers(&self) -> Vec<u128> {
        self.actors.iter().map(|a| a.player).chain(self.spectators.iter().copied()).collect()
    }
}

/// One side to start: the players and the Pokémon each leads with (None: their first healthy one).
pub type SideSpec = Vec<(u128, Option<String>)>;

/// BattleBuilder.pvp1v1 / pvp2v2: checks every participant, then hands the battle to Showdown. Err holds the
/// BattleStartError lines, each for one player (or everyone when the player is None), in red.
pub fn start(host: &mut dyn ServerHost, format: Format, sides: [SideSpec; 2]) -> Result<(), Vec<(Option<u128>, mod_api::Text)>> {
    let kind = format.kind;
    let mut errors = vec![];
    let all: Vec<(u128, Option<String>)> = sides.iter().flatten().cloned().collect();
    let needed = kind.actors_per_side() * 2;
    if all.len() != needed {
        // IncorrectActorCountError
        let args = vec![mod_api::Text::literal(needed.to_string()), mod_api::Text::literal(all.len().to_string())];
        errors.push((None, tr("battle.error.incorrect_actor_count", args)));
    }
    let mut actors = vec![];
    for (side, spec) in sides.iter().enumerate() {
        for (i, (player, lead)) in spec.iter().enumerate() {
            let Some(p) = host.player(*player) else { continue };
            let name = p.name(&*host).unwrap_or_default();
            let mine = party::load(host, *player);
            // toBattleTeam(leadingPokemon): the whole party with the lead moved first, then sortedBy { health <= 0 }:
            // fainted members go in at 0 HP after the healthy ones (the switch screen lists them greyed out).
            let mut team: Vec<Pokemon> = mine.clone();
            if let Some(at) = lead.as_ref().and_then(|l| team.iter().position(|m| &m.uuid == l)) {
                let m = team.remove(at);
                team.insert(0, m);
            }
            // toBattleTeam(healPokemon): healFirst heals the party itself unless it plays copies.
            if format.heal {
                team.iter_mut().for_each(Pokemon::heal);
                if !format.cloned() {
                    party::save(host, *player, &team);
                }
            }
            team.sort_by_key(|m| m.hp == 0);
            // A level-adjusted format plays copies at that level, healed, before the count below.
            if format.adjust_level > 0 {
                for m in &mut team {
                    m.level = format.adjust_level as u32;
                    m.heal();
                }
            }
            let healthy = team.iter().filter(|m| m.hp > 0).count();
            if healthy < kind.slots_per_actor() {
                // InsufficientPokemonError, as the player sees it and as the others do.
                let (had, req) = (mod_api::Text::literal(healthy.to_string()), mod_api::Text::literal(kind.slots_per_actor().to_string()));
                let key = if healthy == 0 { "battle.error.no_pokemon" } else { "battle.error.insufficient_pokemon.personal" };
                errors.push((Some(*player), tr(key, vec![had.clone(), req.clone()])));
                for (other, _) in all.iter().filter(|(o, _)| o != player) {
                    errors.push((Some(*other), tr("battle.error.insufficient_pokemon", vec![mod_api::Text::literal(&name), had.clone(), req.clone()])));
                }
            }
            if super::wild::in_battle(*player) {
                // AlreadyInBattleError
                errors.push((Some(*player), tr("battle.error.in_battle.personal", vec![])));
                for (other, _) in all.iter().filter(|(o, _)| o != player) {
                    errors.push((Some(*other), tr("battle.error.in_battle", vec![mod_api::Text::literal(&name)])));
                }
            }
            actors.push(Actor {
                player: *player,
                name,
                sid: format!("p{}", side + 1 + 2 * i),
                side,
                team,
                active: vec![String::new(); kind.slots_per_actor()],
                request: Value::Null,
                must_choose: false,
                start: p.entity().position(&*host).unwrap_or_default(),
            });
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    if kind == Kind::Multi {
        arrange(host, &mut actors);
    }
    let names: Vec<String> = actors.iter().map(|a| format!("{:032x}", a.player)).collect();
    let teams: Vec<Vec<_>> = actors.iter().map(|a| a.team.iter().map(Pokemon::to_battle).collect()).collect();
    let players: Vec<(&str, &str, &[super::BattleMon])> = actors.iter().enumerate().map(|(i, a)| (a.sid.as_str(), names[i].as_str(), &teams[i][..])).collect();
    let id = super::start_format(&format.to_json(), &players);
    let b = Battle { id, format, actors, spectators: vec![], faced: vec![], over: None, log: vec![], cloned: format.cloned(), weather: String::new(), timeline: Default::default() };
    for v in b.viewers() {
        super::wild::cancel_close(v);
    }
    send_all(host, &b);
    // BattleBuilder: each side hears the other side's first player's theme (InitializeInstruction sends it).
    let themes = [sides[0][0].0, sides[1][0].0].map(|p| super::music::player_theme(host, p));
    for a in &b.actors {
        super::music::start(host, a.player, &themes[1 - a.side]);
    }
    BATTLES.lock().unwrap().push(b);
    Ok(())
}

/// The PvP battles for MoLang (battle/script.rs).
pub(crate) fn views() -> Vec<super::script::View> {
    use super::script::{format_string, ActorView, View, Who, DEFAULT_RULES};
    BATTLES.lock().unwrap().iter().map(|b| {
        let rules: Vec<&str> = b.format.rules.map_or(DEFAULT_RULES.to_vec(), |r| r.split(',').filter(|r| !r.trim().is_empty()).collect());
        View {
            id: b.id,
            kind: super::script::Kind::Pvp,
            format: format_string(b.format.kind, &rules, b.format.adjust_level),
            actors: b.actors.iter().map(|a| ActorView {
                who: Who::Player(a.player),
                team: a.team.clone(),
                faced: a.team.iter().filter(|m| b.faced.iter().any(|f| f.0 == m.uuid)).map(|m| m.uuid.clone()).collect(),
            }).collect(),
        }
    }).collect()
}

/// A script changed a battle copy.
pub(crate) fn set_mon(id: BattleId, m: &Pokemon) -> bool {
    let mut all = BATTLES.lock().unwrap();
    let Some(b) = all.iter_mut().find(|b| b.id == id) else { return false };
    if let Some(t) = b.actors.iter_mut().flat_map(|a| a.team.iter_mut()).find(|t| t.uuid == m.uuid) {
        *t = m.clone();
    }
    true
}

/// PokemonBattle.stop from a script.
pub(crate) fn stop_id(id: BattleId) -> bool {
    BATTLES.lock().unwrap().iter_mut().find(|b| b.id == id).map(|b| _ = b.over.get_or_insert_with(String::new)).is_some()
}

/// BattleBuilder.pvp2v2: swaps team mates so Showdown's left/right matches where the players stand. `actors` are
/// side 1's two then side 2's two; the showdown ids follow the new order (p1, p3 | p2, p4).
fn arrange(host: &dyn ServerHost, actors: &mut [Actor]) {
    let pos: Vec<[f64; 3]> = actors.iter().map(|a| host.player(a.player).and_then(|p| p.entity().position(host)).unwrap_or([0.0; 3])).collect();
    let mid = |a: usize| [(pos[a][0] + pos[a + 1][0]) / 2.0, (pos[a][2] + pos[a + 1][2]) / 2.0];
    let (c1, c2) = (mid(0), mid(2));
    if (c2[0] - c1[0]) * (pos[1][2] - c1[1]) - (c2[1] - c1[1]) * (pos[1][0] - c1[0]) < 0.0 {
        actors.swap(0, 1);
    }
    if (c1[0] - c2[0]) * (pos[3][2] - c2[1]) - (c1[1] - c2[1]) * (pos[3][0] - c2[0]) < 0.0 {
        actors.swap(2, 3);
    }
    for (i, a) in actors.iter_mut().enumerate() {
        a.side = i / 2;
        a.sid = format!("p{}", a.side + 1 + 2 * (i % 2));
    }
}

/// SpectateBattleHandler.spectateBattle: `player` watches `target`'s battle. The refusal's lang key otherwise.
pub fn spectate(host: &mut dyn ServerHost, player: u128, target: u128) -> Result<(), &'static str> {
    if player == target {
        return Err("command.spectatebattle.self_spectate_disallowed");
    }
    if super::wild::in_battle(player) {
        return Err("command.spectatebattle.while_battling_disallowed");
    }
    let mut battles = BATTLES.lock().unwrap();
    // One battle screen at a time: watching this one stops watching any other.
    for other in battles.iter_mut() {
        other.spectators.retain(|s| *s != player);
    }
    super::wild::unspectate(player);
    crate::npc::battle::unspectate(player);
    // BattleRegistry.getBattleByParticipatingPlayer: a wild or trainer battle can be watched as well.
    let Some(b) = battles.iter_mut().find(|b| b.actors.iter().any(|a| a.player == target)) else {
        drop(battles);
        if super::wild::spectate(host, player, target) || crate::npc::battle::spectate(host, player, target) {
            return Ok(());
        }
        return Err("command.spectatebattle.player_not_in_battle");
    };
    b.spectators.push(player);
    super::wild::cancel_close(player);
    send_to(host, b, player);
    Ok(())
}

/// The client's BattleGUI choices for a PvP battle, and a spectator's back button.
pub fn action(host: &mut dyn ServerHost, player: u128, text: &str) {
    let mut battles = BATTLES.lock().unwrap();
    if text == "unspectate" {
        // RemoveSpectatorHandler
        for b in battles.iter_mut() {
            b.spectators.retain(|s| *s != player);
        }
        drop(battles);
        super::wild::unspectate(player);
        crate::npc::battle::unspectate(player);
        return super::wild::close_later(player);
    }
    let Some(b) = battles.iter_mut().find(|b| b.over.is_none() && b.actors.iter().any(|a| a.player == player)) else { return };
    let Some(ai) = b.actors.iter().position(|a| a.player == player) else { return };
    if !b.actors[ai].must_choose {
        return;
    }
    if text == "forfeit" {
        // PokemonBattle.checkForfeit
        let a = &mut b.actors[ai];
        a.must_choose = false;
        let (sid, name) = (a.sid.clone(), a.name.clone());
        b.log(line("battle.forfeit", vec![json!({ "l": name })], Some("red")));
        super::send(b.id, vec![format!(">forcelose {sid}")]);
        return send_all(host, b);
    }
    let picks: Vec<String> = text.strip_prefix("choose ").unwrap_or(text).split(',').map(|s| s.trim().to_owned()).collect();
    let a = &mut b.actors[ai];
    if !valid_choice(&a.request, &picks) {
        return;
    }
    a.must_choose = false;
    let msg = format!(">{} {}", a.sid, picks.join(", "));
    super::send(b.id, vec![msg]);
    send_all(host, b);
}

/// ShowdownActionResponse.isValid, roughly: one answer per requested slot, each a verb this slot may use. Showdown
/// has the last word (an `[Invalid choice]` error asks again).
pub(crate) fn valid_choice(request: &Value, picks: &[String]) -> bool {
    let force = request["forceSwitch"].as_array();
    let slots = force.map_or_else(|| request["active"].as_array().map_or(0, Vec::len), Vec::len);
    if slots == 0 || picks.len() != slots {
        return false;
    }
    let team = request["side"]["pokemon"].as_array().map_or(&[][..], |v| &v[..]);
    let mut switched = vec![];
    picks.iter().enumerate().all(|(i, p)| {
        let mut w = p.split(' ');
        let verb = w.next().unwrap_or("");
        let n = w.next().and_then(|n| n.parse::<usize>().ok());
        let forced = force.map(|f| f[i] == true);
        match (verb, n) {
            ("pass", None) => true,
            ("switch", Some(n)) if n >= 1 && n <= team.len() => {
                let m = &team[n - 1];
                let ok = m["active"] != true && !m["condition"].as_str().is_some_and(|c| c.ends_with("fnt")) && !switched.contains(&n);
                switched.push(n);
                ok && forced != Some(false) && request["active"][i]["trapped"] != true
            }
            ("move", Some(n)) if forced.is_none() => {
                let moves = &request["active"][i]["moves"];
                n >= 1 && n <= moves.as_array().map_or(0, Vec::len) && moves[n - 1]["disabled"] != true
            }
            ("shift", None) => forced.is_none() && (i == 0 || i == 2) && request["active"].as_array().is_some_and(|a| a.len() == 3),
            _ => false,
        }
    })
}

/// Every server tick, with that tick's `super::poll()`.
pub fn tick(host: &mut dyn ServerHost, chunks: &[(BattleId, String)]) {
    let mut battles = std::mem::take(&mut *BATTLES.lock().unwrap());
    for (id, chunk) in chunks {
        if let Some(b) = battles.iter_mut().find(|b| b.id == *id) {
            for m in parse_chunk(chunk) {
                on_msg(host, b, m);
            }
        }
    }
    // Spectators who went offline stop watching.
    for b in &mut battles {
        b.spectators.retain(|s| host.player(*s).is_some());
        let entities = b.actors.iter().flat_map(|a| a.active.iter().map(|u| crate::party::sendout::entity_of(a.player, u))).collect();
        if b.over.is_none() && b.timeline.moved(entities) { send_all(host, b); }
    }
    let (done, mut running): (Vec<_>, Vec<_>) = battles.into_iter().partition(|b| b.over.is_some());
    BATTLES.lock().unwrap().append(&mut running);
    for b in done {
        finish(host, b);
    }
}

fn on_msg(host: &mut dyn ServerHost, b: &mut Battle, m: Msg) {
    let heal = matches!(m, Msg::Heal { .. });
    match m {
        Msg::Switch { ident, hp, .. } => {
            b.timeline.arrive(&ident);
            // SwitchInstruction: the Pokémon lands at getSendOutPosition and the one it replaces is recalled.
            // A level-adjusted battle shows its battle copy (effectedPokemon).
            let uuid_now = ident.split_once(": ").map_or("", |(_, u)| u).to_owned();
            if let Some((player, old, at)) = send_out_for(&*host, b, &ident, &uuid_now) {
                let copy = if b.cloned { b.mon(&ident).cloned() } else { None };
                super::wild::swap_out(host, player, &old, &uuid_now, Some(at), copy.as_ref());
            }
            let uuid = uuid_of(&ident).to_owned();
            if let (Some(slot), Some(a)) = (slot_of(&ident), b.actor(sid_of(&ident))) {
                let old = a.active.get(slot).cloned().unwrap_or_default();
                let (player, owner) = (a.player, json!({ "l": a.name }));
                let old = a.team.iter().find(|m| m.uuid == old && m.hp > 0 && m.uuid != uuid).map(|m| super::wild::log_actor(mon_name(m), &ident));
                if let Some(s) = a.active.get_mut(slot) {
                    *s = uuid.clone();
                }
                // SwitchInstruction: the owner reads "X, come back!" / "Go! Y!", the others "<player> withdrew X!" /
                // "<player> sent out Y!".
                if let Some(old) = old {
                    let own = line("battle.withdraw.self", vec![old.clone()], None);
                    b.log_own(line("battle.withdraw.other", vec![owner.clone(), old], None), Some((vec![player], own)));
                }
                let n = b.name_of(&ident);
                let own = line("battle.switch.self", vec![n.clone()], None);
                b.log_own(line("battle.switch.other", vec![owner, n], None), Some((vec![player], own)));
            }
            if let (Some(m), Some(hp)) = (b.mon(&ident), hp) {
                m.set_hp(&hp);
            }
        }
        Msg::Damage { ident, hp, from } | Msg::Heal { ident, hp, from } => {
            if !heal {
                super::wild::damage_effects(host, entity_at(b, &ident), hp.as_ref(), from.as_deref());
            }
            if let (Some(x), Some(hp)) = (b.mon(&ident), hp) {
                let change=super::wild::hp_delta(x,hp.cur,&ident);
                x.set_hp(&hp);
                if let Some(entry)=change {b.log(entry);}
            }
            b.timeline.hp_event(heal, &ident, from.as_deref());
            let v = hp_line(heal, &ident, from.as_deref(), &mut |i| b.name_of(i));
            for v in v {
                b.log(v);
            }
        }
        Msg::Move { user, mv, target, from } => {
            b.timeline.reveal_move(&user, &mv);
            // UseMoveEvolutionProgress counts on effectedPokemon: the battle copy (thrown away) when level-adjusted.
            let id: String = mv.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
            if !b.cloned { if let Some(m) = b.mon(&user) { crate::evolution::on_use_move(m, &id); } }
            let sp = b.mon(&user).map(|m| m.species.clone()).unwrap_or_default();
            let spread = super::protocol::spread_idents(from.as_deref(), |sid, slot| {
                b.actors.iter().find(|a| a.sid == sid)?.active.get(slot).map(String::as_str)
            });
            super::effects::on_move(host, b.id, &id, &sp, &user, &target, spread, |ident| entity_at(b, ident));
            let alive = b.mon(&target).is_some_and(|m| m.hp > 0);
            let lines = move_lines(&user, &mv, &target, alive, from.as_deref(), &mut |i| b.name_of(i));
            for v in lines {
                b.log(v);
            }
        }
        Msg::Faint(ident) => {
            b.timeline.depart(&ident);
            // FaintInstruction: the entity's health goes to 0, so it plays its faint pose and is gone.
            if let Some(a) = b.actor(sid_of(&ident)) {
                let player = a.player;
                super::wild::faint_entity(host, player, uuid_of(&ident));
            }
            if let Some(m) = b.mon(&ident) {
                m.hp = 0;
                super::rewards::on_faint(m);
            }
            let n = b.name_of(&ident);
            b.log(line("battle.fainted", vec![n], Some("red")));
        }
        // PokemonBattle.turn: every living active Pokémon faces the opposing living ones.
        Msg::Turn(t) => {
            b.timeline.turn = t;
            let alive = |b: &Battle, side: usize| -> Vec<String> {
                b.actors
                    .iter()
                    .filter(|a| a.side == side)
                    .flat_map(|a| a.active.iter().filter(|u| a.team.iter().any(|m| &&m.uuid == u && m.hp > 0)).cloned())
                    .collect()
            };
            let (s1, s2) = (alive(b, 0), alive(b, 1));
            for (mine, theirs) in [(&s1, &s2), (&s2, &s1)] {
                for m in mine {
                    for o in theirs {
                        if !b.faced.iter().any(|(x, y)| x == m && y == o) {
                            b.faced.push((m.clone(), o.clone()));
                        }
                    }
                }
            }
            b.log(line("battle.turn", vec![json!({ "l": t.to_string() })], Some("aqua")));
        }
        Msg::Win(w) => b.over = Some(w),
        Msg::Tie => b.over = Some(String::new()),
        Msg::Request { side, json } => {
            let Some(a) = b.actor(&side) else { return };
            let force = json["forceSwitch"].is_array();
            a.must_choose = json["wait"] != true && (json["active"].is_array() || force);
            a.request = json;
        }
        Msg::Error { side: Some(s), text } => {
            eprintln!("[cobblemon] pvp battle {}: {text}", b.id);
            if let Some(a) = b.actor(&s) {
                a.must_choose = text.starts_with("[Invalid choice]") || a.must_choose;
            }
        }
        Msg::Other(l) => {
            let f: Vec<&str> = l.split('|').collect();
            b.timeline.event(&f);
            match f[0] {
                // `|pp_update|p1: <uuid>|tackle: 34, growl: 40`
                "pp_update" => {
                    if let Some(m) = b.mon(f.get(1).copied().unwrap_or("")) {
                        for (id, pp) in f.get(2).copied().unwrap_or("").split(", ").filter_map(|s| s.split_once(": ")) {
                            if let (Some(slot), Ok(pp)) = (m.moves.iter_mut().find(|m| m.id.replace('_', "") == id), pp.parse()) {
                                slot.pp = pp;
                            }
                        }
                    }
                }
                "-status" | "-curestatus" => {
                    let cure = f[0] == "-curestatus";
                    let status = f.get(2).copied().unwrap_or("").to_owned();
                    if let Some(m) = b.mon(f.get(1).copied().unwrap_or("")) {
                        m.status = if cure { String::new() } else { status };
                    }
                    super::wild::line_effects(host, &f, entity_at(b, f.get(1).copied().unwrap_or("")));
                    let mut weather = std::mem::take(&mut b.weather);
                    let v = minor_lines(&f, &mut |i| b.name_of(i), &mut weather);
                    b.weather = weather;
                    for v in v {
                        b.log(v);
                    }
                }
                // `|swap|p1a: <uuid>|<position>`: shift and Ally Switch move a Pokémon to another slot.
                "swap" => {
                    let ident = f.get(1).copied().unwrap_or("");
                    let to: Option<usize> = f.get(2).and_then(|p| p.parse().ok());
                    let Some(from) = slot_of(ident) else { return };
                    let Some(a) = b.actor(sid_of(ident)) else { return };
                    let Some(to) = to.filter(|&t| from < a.active.len() && t < a.active.len() && t != from) else { return };
                    a.active.swap(from, to);
                    // SwapInstruction: the two entities trade send-out spots.
                    let (player, ua, ub) = (a.player, a.active[to].clone(), a.active[from].clone());
                    let ent = |host: &dyn ServerHost, u: &str| crate::party::sendout::entity_of(player, u).and_then(|id| host.entity(id));
                    if let (Some(ea), Some(eb)) = (ent(&*host, &ua), ent(&*host, &ub)) {
                        if let (Some(pa), Some(pb)) = (ea.position(&*host), eb.position(&*host)) {
                            crate::safe_pos::place(host, ea, pb);
                            crate::safe_pos::place(host, eb, pa);
                        }
                    }
                    if super::wild::opt(&f, "silent").is_none() {
                        let n = b.name_of(ident);
                        let v = if super::wild::opt(&f, "from").is_some_and(|e| e.ends_with("Ally Switch")) {
                            let m = b.name_of(&format!("{}a: {ub}", sid_of(ident)));
                            line("battle.activate.allyswitch", vec![n, m], None)
                        } else {
                            line("battle.shift", vec![n], None)
                        };
                        b.log(v);
                    }
                }
                _ => {
                    if let Some(m) = b.mon(f.get(1).copied().unwrap_or("")).filter(|_| f[0] == "-activate") {
                        super::wild::sketch(&f, m);
                    }
                    if let Some(m) = b.mon(f.get(1).copied().unwrap_or("")) {
                        super::wild::take_item(&*host, &f, m, "pvp");
                    }
                    let ident = f.get(1).copied().unwrap_or("");
                    let at = entity_at(b, ident);
                    super::wild::eat_sound(host, &f, at);
                    super::wild::line_effects(host, &f, at);
                    let mut weather = std::mem::take(&mut b.weather);
                    let v = minor_lines(&f, &mut |i| b.name_of(i), &mut weather);
                    b.weather = weather;
                    // SideStartInstruction / SideEndInstruction: each side reads its own ally/opponent wording.
                    let side2: Vec<u128> = b.actors.iter().filter(|a| a.sid.ends_with(['2', '4'])).map(|a| a.player).collect();
                    for v in v {
                        let flip = matches!(f[0], "-sidestart" | "-sideend").then(|| flipped_side(&v)).flatten();
                        match flip {
                            Some(o) => b.log_own(v, Some((side2.clone(), o))),
                            None => b.log(v),
                        }
                    }
                }
            }
        }
        _ => return,
    }
    send_all(host, b);
}

/// ActiveBattlePokemon.getSendOutPosition for the Pokémon `uuid` switching into `ident`'s slot: (its player, the
/// uuid it replaces, (the spot, the point it faces: the opposing actors' start)). None when nothing changes.
fn send_out_for(host: &dyn ServerHost, b: &Battle, ident: &str, uuid: &str) -> Option<(u128, String, ([f64; 3], [f64; 3]))> {
    use crate::party::sendout;
    let slot = slot_of(ident)?;
    let a = b.actors.iter().find(|a| a.sid == sid_of(ident))?;
    let old = a.active.get(slot)?.clone();
    let mine = a.team.iter().find(|m| m.uuid == uuid).filter(|_| old != uuid)?;
    // Several actors on a side stand at their average.
    let avg = |side: usize| {
        let v: Vec<[f64; 3]> = b.actors.iter().filter(|x| x.side == side).map(|x| x.start).collect();
        let n = v.len().max(1) as f64;
        [0, 1, 2].map(|i| v.iter().map(|p| p[i]).sum::<f64>() / n)
    };
    let (me, foe) = (avg(a.side), avg(1 - a.side));
    // getOppositeOpponent (singles): the other side's active Pokémon.
    let foe_mon = b.actors.iter().filter(|x| x.side != a.side).flat_map(|x| x.active.iter().filter_map(move |u| x.team.iter().find(|m| &m.uuid == u))).next();
    let spot = sendout::SendOutSpot {
        actor: me,
        foe,
        width: sendout::width(mine),
        foe_width: foe_mon.map(sendout::width),
        per_side: b.format.kind.slots_per_actor() * b.format.kind.actors_per_side(),
        letter: ident.as_bytes().get(2).map_or('a', |c| *c as char),
        pvw: false,
    };
    let p = host.player(a.player)?;
    Some((a.player, old, (sendout::send_out_position(host, p.entity(), &spot), foe)))
}

fn finish(host: &mut dyn ServerHost, mut b: Battle) {
    super::end_battle(b.id);
    let winners: Vec<usize> = (0..b.actors.len()).filter(|&i| !b.over.as_deref().unwrap_or("").is_empty() && b.over.as_deref().unwrap_or("").contains(&format!("{:032x}", b.actors[i].player))).collect();
    if !b.cloned {
        // PokemonBattle.end: each fainted Pokémon gives EVs (and, when its whole team fell, experience) to the
        // opposing Pokémon still standing that faced it or hold an Exp. Share (battle/rewards.rs).
        let mut stored: Vec<Vec<Pokemon>> = b.actors.iter().map(|a| party::load(host, a.player)).collect();
        for (a, s) in b.actors.iter().zip(stored.iter_mut()) {
            for m in &a.team {
                let Some(p) = s.iter_mut().find(|p| p.uuid == m.uuid) else { continue };
                p.hp = m.hp;
                p.status = m.status.clone();
                p.moves = m.moves.clone();
                p.benched = m.benched.clone();
                p.friendship = m.friendship;
                p.evolution_progress = m.evolution_progress.clone();
                if m.held_item.is_empty() {
                    (p.held_item, p.held_item_nbt) = (String::new(), String::new());
                }
            }
        }
        let before = stored.clone();
        for a in &b.actors {
            let fainted: Vec<&Pokemon> = a.team.iter().filter(|m| m.hp == 0).collect();
            let wiped = a.team.iter().all(|m| m.hp == 0);
            for (i, o) in b.actors.iter().enumerate().filter(|(_, o)| o.side != a.side) {
                let faced = |mine: &str, foe: &str| b.faced.contains(&(mine.to_owned(), foe.to_owned()));
                // DefeatEvolutionProgress: each standing opponent that faced a fainted Pokémon.
                for m in o.team.iter().filter(|m| m.hp > 0) {
                    let Some(p) = stored[i].iter_mut().find(|p| p.uuid == m.uuid) else { continue };
                    for f in fainted.iter().filter(|f| faced(&m.uuid, &f.uuid)) {
                        crate::evolution::on_defeat(p, f);
                    }
                }
                super::rewards::award(Some(&*host), o.player, &mut stored[i], &o.team, &fainted, &faced, wiped, crate::config::get().allowExperienceFromPvP);
            }
        }
        for (a, (s, old)) in b.actors.iter().zip(stored.iter().zip(&before)) {
            b.timeline.earned(a.player, old, s);
            party::save(host, a.player, s);
            party::sync(host, a.player, s);
        }
    }
    for &i in &winners {
        crate::advancements::on_battle_won_vs(host, b.actors[i].player, "pvp");
    }
    for a in &b.actors { crate::spawn::callbacks::battle_ended(host, a.player, &b.faced.iter().map(|x| x.0.clone()).collect::<Vec<_>>()); }
    if !winners.is_empty() {
        // WinInstruction: "<names> won the battle!"
        let names: Vec<&str> = winners.iter().map(|&i| b.actors[i].name.as_str()).collect();
        b.log(line("battle.win", vec![json!({ "l": names.join(" & ") })], None));
    }
    for a in &mut b.actors {
        a.must_choose = false;
    }
    send_all(host, &b);
    for v in b.viewers() {
        super::wild::close_later(v);
    }
}

// ---- client state ----------------------------------------------------------------------------------------------

/// One active Pokémon as BattleOverlay draws it. `flat`: exact HP for its owner, a ratio (in `hp`, `maxhp` 1)
/// for everyone else (ClientBattlePokemon.isHpFlat).
pub(crate) fn mon_view(p: &Pokemon, pnx: &str, actor: &str, hue: u32, flat: bool) -> Value {
    let (hp, max) = if flat { (json!(p.hp), json!(p.max_hp())) } else { (json!(p.hp as f64 / p.max_hp().max(1) as f64), json!(1)) };
    json!({
        "species": p.species, "level": p.level, "gender": p.gender, "hp": hp, "maxhp": max, "flat": flat,
        "status": p.status, "pnx": pnx, "actor": actor, "hue": hue, "aspects": p.all_aspects(),
    })
}

/// Showdown's request as BattleGUI's SingleActionRequests: one per active slot, with what it may do. `pass` slots
/// are answered with a pass by the client (BattleGUI.deriveRootActionSelection).
pub(crate) fn requests_view(request: &Value, sid: &str) -> Vec<Value> {
    let letter = |i: usize| (b'a' + i as u8) as char;
    if let Some(force) = request["forceSwitch"].as_array() {
        return force.iter().enumerate().map(|(i, f)| json!({ "pnx": format!("{sid}{}", letter(i)), "forceSwitch": f == true, "pass": f != true })).collect();
    }
    let Some(active) = request["active"].as_array() else { return vec![] };
    active
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let mon = &request["side"]["pokemon"][i];
            let pass = mon["condition"].as_str().is_some_and(|c| c.ends_with("fnt")) || mon["commanding"] == true || !a["moves"].is_array();
            let moves: Vec<Value> = a["moves"]
                .as_array()
                .map_or(&[][..], |v| &v[..])
                .iter()
                .map(|m| {
                    let id = m["id"].as_str().unwrap_or("");
                    let d = party::move_data(id);
                    json!({
                        "id": id, "pp": m["pp"], "maxpp": m["maxpp"], "disabled": m["disabled"] == true,
                        "target": m["target"].as_str().unwrap_or("normal"),
                        "type": d.map_or("normal", |d| d.kind.as_str()), "category": d.map_or("status", |d| d.category.as_str()),
                    })
                })
                .collect();
            let g = super::gimmick::view(a, &moves);
            let stats=if crate::config::get().battleExtras {json!({"atk":mon["stats"]["atk"],"spa":mon["stats"]["spa"],"def":mon["stats"]["def"]})}else{Value::Null};
            json!({ "pnx": format!("{sid}{}", letter(i)), "forceSwitch": false, "pass": pass, "trapped": a["trapped"] == true, "moves": moves,
                "stats":stats, "item":if crate::config::get().battleExtras {mon["item"].as_str()}else{None}, "ability":if crate::config::get().battleExtras {mon["ability"].as_str()}else{None}, "gimmicks": g["gimmicks"], "gimmickMoves": g["gimmickMoves"], "dynamaxed": g["dynamaxed"] })
        })
        .collect()
}

/// The switch screen's tiles: the actor's team in Showdown's order (the switch index).
pub(crate) fn team_view(team: &[Pokemon], request: &Value, active: &[String]) -> Vec<Value> {
    let order: Vec<&Pokemon> = match request["side"]["pokemon"].as_array() {
        Some(ps) => ps.iter().filter_map(|p| team.iter().find(|m| p["details"].as_str().is_some_and(|d| d.contains(&m.uuid)))).collect(),
        None => team.iter().collect(),
    };
    order
        .iter()
        .map(|m| {
            let mut row = json!({ "uuid": m.uuid, "species": m.species, "level": m.level, "gender": m.gender, "hp": m.hp, "maxhp": m.max_hp(), "active": active.contains(&m.uuid), "aspects": m.all_aspects() });
            if crate::config::get().battleExtras {
                row["preview"] = json!({"ability":m.ability,"item":m.held_item, "stats":m.stats(),"speed":m.stats()[5], "moves":m.moves.iter().map(|mv| &mv.id).collect::<Vec<_>>()});
            }
            row
        })
        .collect()
}

/// Pokémon able to fight and team size per actor, as the standard battle announces them.
pub(crate) fn team_counts(teams: &[(&str, &[Pokemon])]) -> Value {
    if !crate::config::get().battleExtras { return Value::Null; }
    teams.iter().map(|(sid, team)| ((*sid).to_owned(), json!([team.iter().filter(|m| m.hp > 0).count(), team.len()]))).collect::<serde_json::Map<_, _>>().into()
}

/// The state `viewer` sees: their side first (side 1 for spectators), hues as ActiveClientBattlePokemon.getHue.
fn state_for(b: &Battle, viewer: u128) -> Value {
    let me = b.actors.iter().find(|a| a.player == viewer);
    let persp = me.map_or(0, |a| a.side);
    let side = |s: usize| -> Vec<Value> {
        let mut actors: Vec<&Actor> = b.actors.iter().filter(|a| a.side == s).collect();
        actors.sort_by(|x, y| x.sid.cmp(&y.sid));
        let lead = actors.first().map(|a| a.player);
        actors
            .iter()
            .flat_map(|a| {
                let hue = match me {
                    Some(m) if m.side != s => if Some(a.player) == lead { SIDE_2 } else { SIDE_2_ALLY },
                    Some(m) => if m.player == a.player { SIDE_1 } else { SIDE_1_ALLY },
                    None => if s == 0 { SIDE_1 } else { SIDE_2 },
                };
                a.active.iter().enumerate().map(move |(i, u)| {
                    let pnx = format!("{}{}", a.sid, (b'a' + i as u8) as char);
                    a.team.iter().find(|m| &m.uuid == u).map_or(Value::Null, |m| {
                        let mut v = mon_view(m, &pnx, &a.name, hue, a.player == viewer);
                        if crate::config::get().battleExtras { v["entity"] = json!(crate::party::sendout::entity_of(a.player, u)); }
                        v
                    })
                })
            })
            .collect()
    };
    let (requests, team) = match me {
        Some(a) if a.must_choose => (requests_view(&a.request, &a.sid), team_view(&a.team, &a.request, &a.active)),
        Some(a) => (vec![], team_view(&a.team, &a.request, &a.active)),
        None => (vec![], vec![]),
    };
    json!({
        "active": true, "pvw": false, "teams": team_counts(&b.actors.iter().map(|a| (a.sid.as_str(), &a.team[..])).collect::<Vec<_>>()), "spectating": me.is_none(), "mustChoose": me.is_some_and(|a| a.must_choose),
        "slots": b.format.kind.slots_per_actor(), "actorsPerSide": b.format.kind.actors_per_side(),
        "sides": [side(persp), side(1 - persp)], "requests": requests, "team": team,
        "extras": b.timeline.view(), "xp": b.timeline.xp(viewer), "log": b.log.iter().map(|(v, own)| match own { Some((p, o)) if p.contains(&viewer) => o, _ => v }).collect::<Vec<_>>(),
    })
}

fn send_to(host: &mut dyn ServerHost, b: &Battle, viewer: u128) {
    let state = state_for(b, viewer);
    if let Some(p) = host.player(viewer) {
        let _ = p.send_payload(host, &mod_api::PayloadId(super::wild::STATE.into()), mod_api::PayloadBytes(state.to_string().into_bytes()));
    }
}

/// A side line's key seen from the other side (`battle.sidestart.ally.x` â†” `battle.sidestart.opponent.x`).
fn flipped_side(v: &Value) -> Option<Value> {
    let mut v = v.clone();
    let k = v.pointer_mut("/k")?;
    let key = k.as_str()?.to_owned();
    let flip = if key.contains(".ally.") { key.replacen(".ally.", ".opponent.", 1) } else { key.replacen(".opponent.", ".ally.", 1) };
    *k = Value::String(flip);
    Some(v)
}

fn send_all(host: &mut dyn ServerHost, b: &Battle) {
    for v in b.viewers() {
        send_to(host, b, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(Kind::Multi.pokemon_per_side(), 2);
        assert_eq!(Kind::Triples.pokemon_per_side(), 3);
        assert_eq!(Kind::parse("doubles"), Some(Kind::Doubles));
        let f = Format::new(Kind::Doubles, -1);
        assert!(f.to_json().contains(r#""gameType":"doubles""#));
        assert!(Format { rules: Some("Obtainable, ,Sleep Clause"), ..f }.to_json().contains(r#""ruleset":["Obtainable","Sleep Clause"]"#));
        assert!(Format { rules: Some(""), ..f }.to_json().contains(r#""ruleset":[]"#));
        assert_eq!(slot_of("p2b: abc"), Some(1));
        assert_eq!(slot_of("p3b: abc"), Some(0));
        assert_eq!((sid_of("p3b: abc"), uuid_of("p3b: abc")), ("p3", "abc"));
    }

    #[test]
    fn choices() {
        let req: Value = serde_json::from_str(
            r#"{"active":[{"moves":[{"id":"tackle","disabled":false},{"id":"growl","disabled":true}]},{"moves":[{"id":"tackle"}]}],
            "side":{"pokemon":[{"active":true,"condition":"20/20"},{"active":true,"condition":"20/20"},{"condition":"0 fnt"},{"condition":"5/20"}]}}"#,
        )
        .unwrap();
        let ok = |s: &str| valid_choice(&req, &s.split(',').map(|x| x.trim().to_owned()).collect::<Vec<_>>());
        assert!(ok("move 1 +1, move 1 -1"));
        assert!(ok("move 1, switch 4"));
        assert!(!ok("move 2, move 1"), "disabled move");
        assert!(!ok("move 1"), "one answer per slot");
        assert!(!ok("switch 3, move 1"), "fainted");
        assert!(!ok("switch 4, switch 4"), "same Pokémon twice");
        assert!(!ok("shift, move 1"), "shift is for triples");
        let force: Value = serde_json::from_str(r#"{"forceSwitch":[true,false],"side":{"pokemon":[{"active":true,"condition":"0 fnt"},{"active":true},{"condition":"9/9"}]}}"#).unwrap();
        assert!(valid_choice(&force, &["switch 3".into(), "pass".into()]));
        assert!(!valid_choice(&force, &["move 1".into(), "pass".into()]));
        assert_eq!(requests_view(&force, "p2")[1], json!({"pnx": "p2b", "forceSwitch": false, "pass": true}));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::pvp::BATTLES", BATTLES.lock().map_or(0, |g| g.len())));
}
