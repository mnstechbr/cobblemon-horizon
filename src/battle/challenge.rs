//! The battle request flow between players: RequestInteractionsHandler (the send key at a player opens the player
//! interaction wheel with what is possible), ChallengeManager (single/double/triple challenges and team-to-team
//! multi challenges), TeamManager (teaming up for multi battles) and SpectateBattleHandler. All of it rides one
//! Câ†’S channel (`REQUEST`, text commands) and one Sâ†’C channel (`NOTIFY`, JSON); the battles themselves are pvp.rs.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Text};
use serde_json::{json, Value};

use super::pvp::{self, Format, Kind};
use super::wild::{dist, traced};
use crate::party;

/// Câ†’S: `challenge <target> <lead uuid> <kind> <level>`, `respond <target> <request> <lead uuid> <0|1>`,
/// `team <target>`, `team_respond <target> <request> <0|1>`, `team_leave`, `spectate <target>` (targets are
/// player uuids in hex).
pub const REQUEST: &str = "cobblemon:battle_request";
/// Sâ†’C: `{"t": "options" | "challenge" | "challenge_expired" | "team" | "team_expired", ...}`.
pub const NOTIFY: &str = "cobblemon:battle_requests";

/// Cobblemon config: battlePvPMaxDistance, tradeMaxDistance (team requests use it), battleSpectateMaxDistance,
/// allowSpectating.
#[allow(non_snake_case)]
fn PVP_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.battlePvPMaxDistance
}
#[allow(non_snake_case)]
fn TRADE_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.tradeMaxDistance
}
#[allow(non_snake_case)]
fn SPECTATE_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.battleSpectateMaxDistance
}
const ALLOW_SPECTATING: bool = true;
/// ChallengeManager.MAX_BATTLE_RADIUS and TeamManager.MAX_TEAM_MEMBER_COUNT.
const MAX_BATTLE_RADIUS: f64 = 15.0;
const MAX_TEAM_MEMBER_COUNT: usize = 2;
/// Request lifetimes in seconds (BattleChallenge.expiryTime, TeamRequest.expiryTime).
const CHALLENGE_SECONDS: u32 = 20;
const TEAM_SECONDS: u32 = 60;

#[derive(Clone, Copy, PartialEq)]
enum ReqKind {
    /// SinglesBattleChallenge (also doubles and triples).
    Challenge(Format),
    /// MultiBattleChallenge: team to team.
    Multi(Format),
    Team,
}

#[derive(Clone)]
struct Request {
    id: u64,
    kind: ReqKind,
    sender: u128,
    receiver: u128,
    /// The team ids for multi challenges (ServerTeamActionRequest), else the players.
    sender_id: u128,
    receiver_id: u128,
    ticks_left: u32,
}

impl Request {
    /// ServerPlayerActionRequest.key: the lang prefix.
    fn key(&self) -> &'static str {
        match self.kind {
            ReqKind::Challenge(_) => "challenge",
            ReqKind::Multi(_) => "challenge.multi",
            ReqKind::Team => "team",
        }
    }

    fn is_challenge(&self) -> bool {
        !matches!(self.kind, ReqKind::Team)
    }

    fn format(&self) -> Option<Format> {
        match self.kind {
            ReqKind::Challenge(f) | ReqKind::Multi(f) => Some(f),
            ReqKind::Team => None,
        }
    }
}

struct Team {
    id: u128,
    players: Vec<u128>,
}

#[derive(Default)]
struct State {
    /// Both managers' requests; `is_challenge` tells them apart.
    requests: Vec<Request>,
    teams: Vec<Team>,
    /// ChallengeManager.selectedLead.
    leads: HashMap<u128, String>,
    next: u64,
}

static S: Mutex<Option<State>> = Mutex::new(None);
static JOBS: Mutex<Vec<(u128, String)>> = Mutex::new(vec![]);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

pub struct RequestHandler;

impl IPayloadHandler for RequestHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text: String = String::from_utf8_lossy(&payload.0).chars().take(160).collect();
        JOBS.lock().unwrap().push((player.uuid(), text));
        Ok(())
    }
}

// ---- helpers ---------------------------------------------------------------------------------------------------

fn name(host: &dyn ServerHost, player: u128) -> String {
    host.player(player).and_then(|p| p.name(host)).unwrap_or_default()
}

fn aqua(s: String) -> Text {
    Text::literal(s).with_style(super::ui::style(false, false, Some("aqua")))
}

fn type_name(f: Format) -> Text {
    Text::translate(format!("cobblemon.battle.types.{}", f.kind.name()), vec![])
}

/// ServerPlayerActionRequest.notify: red for errors, yellow otherwise.
fn notify(host: &mut dyn ServerHost, player: u128, error: bool, key: &str, args: Vec<Text>) {
    let t = Text::translate(format!("cobblemon.{key}"), args).with_style(super::ui::style(false, false, Some(if error { "red" } else { "yellow" })));
    super::wild::tell(host, player, t);
}

fn team_of(st: &State, player: u128) -> Option<&Team> {
    st.teams.iter().find(|t| t.players.contains(&player))
}

/// The players a request's sender/receiver id stands for (the team's members for multi challenges).
fn members(id: u128, player: u128, multi: bool) -> Vec<u128> {
    if !multi {
        return vec![player];
    }
    with(|st| st.teams.iter().find(|t| t.id == id).map_or(vec![player], |t| t.players.clone()))
}

fn notify_sender(host: &mut dyn ServerHost, r: &Request, error: bool, key: &str, args: Vec<Text>) {
    for p in members(r.sender_id, r.sender, matches!(r.kind, ReqKind::Multi(_))) {
        notify(host, p, error, &format!("{}.{key}", r.key()), args.clone());
    }
}

fn notify_receiver(host: &mut dyn ServerHost, r: &Request, error: bool, key: &str, args: Vec<Text>) {
    for p in members(r.receiver_id, r.receiver, matches!(r.kind, ReqKind::Multi(_))) {
        notify(host, p, error, &format!("{}.{key}", r.key()), args.clone());
    }
}

fn send(host: &mut dyn ServerHost, player: u128, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(NOTIFY.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

fn hex(u: u128) -> String {
    format!("{u:032x}")
}

/// Player.canInteractWith: another player, neither spectating, first along `player`'s view within `max`.
fn can_interact(host: &dyn ServerHost, player: u128, target: u128, max: f64) -> bool {
    let (Some(p), Some(t)) = (host.player(player), host.player(target)) else { return false };
    if player == target || p.is_spectator(host) == Some(true) || t.is_spectator(host) == Some(true) {
        return false;
    }
    let (Some(a), Some(b)) = (p.entity().position(host), t.entity().position(host)) else { return false };
    dist(a, b) <= max && traced(host, p.entity()) == Some(t.entity().id())
}

/// RequestManager.isBusy, shared by challenges, team requests and trades.
/// Only sent-out entities have busy locks. A flying send-out ball is not one.
pub(crate) fn busy(player: u128) -> bool {
    if super::wild::in_battle(player) || crate::trade::is_trading(player) {
        return true;
    }
    let out = party::sendout::out_uuids(player);
    let entities = out.iter().map(|uuid| (uuid.as_str(), party::sendout::entity_of(player, uuid)));
    party_busy(entities, |uuid, entity| {
        crate::evolution::animating(uuid)
            || crate::shoulder::mounting(player, entity, uuid)
            || crate::capture::busy(entity)
            || super::entity_battling(entity)
    })
}

fn party_busy<'a>(mut party: impl Iterator<Item = (&'a str, Option<u32>)>, locked: impl Fn(&str, u32) -> bool) -> bool {
    party.any(|(uuid, entity)| entity.is_some_and(|id| locked(uuid, id)))
}

fn healthy(host: &mut dyn ServerHost, player: u128) -> usize {
    party::load(host, player).iter().filter(|m| m.hp > 0).count()
}

// ---- RequestInteractionsHandler --------------------------------------------------------------------------------

/// The send key hit `entity` (wild.rs). True when it is a player: the interaction wheel's options go back to the
/// client (nothing when there is nothing to offer).
pub fn player_target(host: &mut dyn ServerHost, player: u128, slot: usize, entity: u32) -> bool {
    let Some(e) = host.entity(entity) else { return false };
    let Some(target) = e.uuid(host) else { return false };
    if host.player(target).is_none() {
        return false;
    }
    // PartySendBinding acts only with a selected party Pokémon; its uuid rides along as the lead.
    let Some(lead) = party::load(host, player).get(slot).map(|m| m.uuid.clone()) else { return true };
    let (Some(p), Some(t)) = (host.player(player), host.player(target)) else { return true };
    let (Some(a), Some(b)) = (p.entity().position(&*host), t.entity().position(&*host)) else { return true };
    if traced(&*host, p.entity()) != Some(entity) {
        return true;
    }
    let d = dist(a, b);
    let mut options: Vec<(&str, &str)> = vec![];
    // RequestInteractionsHandler: any battle the target fights (wild, trainer or PvP) can be watched.
    if super::wild::in_battle(target) && ALLOW_SPECTATING && d <= SPECTATE_DISTANCE() {
        options.push(("SPECTATE_BATTLE", "AVAILABLE"));
    } else if d <= PVP_DISTANCE() {
        let (mine, theirs) = (healthy(host, player), healthy(host, target));
        if mine >= 1 && theirs >= 1 {
            options.push(("SINGLE_BATTLE", "AVAILABLE"));
            let (my_team, their_team) = with(|st| (team_of(st, player).map(|t| t.id), team_of(st, target).map(|t| t.id)));
            match (my_team, their_team) {
                (Some(x), Some(y)) if x != y => options.push(("MULTI_BATTLE", "AVAILABLE")),
                (Some(_), Some(_)) => options.push(("TEAM_LEAVE", "AVAILABLE")),
                (None, None) => options.push(("TEAM_REQUEST", "AVAILABLE")),
                _ => {}
            }
            if mine >= 2 && theirs >= 2 {
                options.push(("DOUBLE_BATTLE", "AVAILABLE"));
                if mine >= 3 && theirs >= 3 {
                    options.push(("TRIPLE_BATTLE", "AVAILABLE"));
                }
            }
        } else {
            options.push(("SINGLE_BATTLE", "INSUFFICIENT_POKEMON"));
        }
    } else {
        options.push(("SINGLE_BATTLE", "TOO_FAR"));
    }
    let (trade, trade_request) = crate::trade::wheel_status(&*host, player, target);
    options.push(("TRADE", trade));
    let options: serde_json::Map<String, Value> = options.into_iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
    let target_name = name(&*host, target);
    send(host, player, json!({ "t": "options", "target": hex(target), "name": target_name, "lead": lead, "options": options, "entity": entity, "trade_request": trade_request }));
    true
}

// ---- RequestManager --------------------------------------------------------------------------------------------

fn find(f: impl Fn(&Request) -> bool) -> Option<Request> {
    with(|st| st.requests.iter().find(|r| f(r)).cloned())
}

/// RequestManager.addRequest: stored, and the receivers told (the notification packet).
fn add(host: &mut dyn ServerHost, r: Request) {
    with(|st| st.requests.push(r.clone()));
    let note = match r.kind {
        ReqKind::Team => json!({ "t": "team", "id": r.id.to_string(), "sender": hex(r.sender) }),
        ReqKind::Challenge(f) | ReqKind::Multi(f) => {
            let challengers = members(r.sender_id, r.sender, matches!(r.kind, ReqKind::Multi(_)));
            json!({
                "t": "challenge", "id": r.id.to_string(), "sender": hex(r.sender), "challengers": challengers.iter().map(|c| hex(*c)).collect::<Vec<_>>(),
                "kind": f.kind.name(), "level": f.adjust_level,
            })
        }
    };
    for p in members(r.receiver_id, r.receiver, matches!(r.kind, ReqKind::Multi(_))) {
        send(host, p, note.clone());
    }
}

/// RequestManager.removeRequest: true when it was there; the receivers' copies expire.
fn remove(host: &mut dyn ServerHost, r: &Request) -> bool {
    let removed = with(|st| {
        let n = st.requests.len();
        st.requests.retain(|x| x.id != r.id);
        st.requests.len() != n
    });
    if removed {
        let t = if r.is_challenge() { "challenge_expired" } else { "team_expired" };
        for p in members(r.receiver_id, r.receiver, matches!(r.kind, ReqKind::Multi(_))) {
            send(host, p, json!({ "t": t, "id": r.id.to_string() }));
        }
    }
    removed
}

/// RequestManager.cancelRequest.
fn cancel(host: &mut dyn ServerHost, r: &Request, expired: bool) {
    if !remove(host, r) {
        return;
    }
    let (rn, sn) = (aqua(name(&*host, r.receiver)), aqua(name(&*host, r.sender)));
    let (s, v) = if expired { ("expired.sender", "expired.receiver") } else { ("canceled.sender", "canceled.receiver") };
    notify_sender(host, r, true, s, vec![rn]);
    notify_receiver(host, r, true, v, vec![sn]);
}

/// RequestManager.sendRequest.
fn send_request(host: &mut dyn ServerHost, r: Request) -> bool {
    let challenge = r.is_challenge();
    let existing = find(|x| x.is_challenge() == challenge && x.sender_id == r.sender_id);
    let pending = find(|x| x.is_challenge() == challenge && x.receiver_id == r.sender_id && x.sender_id == r.receiver_id);
    if let Some(e) = existing.as_ref().filter(|e| e.receiver_id != r.receiver_id) {
        cancel(host, e, false);
    }
    let rn = aqua(name(&*host, r.receiver));
    if existing.is_some_and(|e| e.receiver_id == r.receiver_id) {
        notify(host, r.sender, true, &format!("{}.error.duplicate", r.key()), vec![rn]);
    } else if pending.is_some() {
        notify(host, r.sender, true, &format!("{}.error.pending", r.key()), vec![rn]);
    } else if !can_interact(&*host, r.sender, r.receiver, if challenge { PVP_DISTANCE() } else { TRADE_DISTANCE() }) {
        notify(host, r.sender, true, "ui.interact.failed", vec![]);
    } else if busy(r.receiver) {
        notify(host, r.sender, true, "ui.interact.unavailable", vec![]);
    } else {
        let sn = aqua(name(&*host, r.sender));
        add(host, r.clone());
        // onSend
        match r.format() {
            Some(f) => {
                notify_sender(host, &r, false, "sent", vec![rn, type_name(f)]);
                notify_receiver(host, &r, false, "received", vec![sn, type_name(f)]);
            }
            None => {
                notify_sender(host, &r, false, "sent", vec![rn]);
                notify_receiver(host, &r, false, "received", vec![sn]);
            }
        }
        return true;
    }
    false
}

/// RequestManager.getInboundRequest(receiver, id): the player's team's requests first.
fn inbound(player: u128, id: u64, challenge: bool) -> Option<Request> {
    let team = with(|st| team_of(st, player).map(|t| t.id));
    find(|r| r.is_challenge() == challenge && r.id == id && (Some(r.receiver_id) == team || r.receiver_id == player))
}

/// RequestManager.acceptRequest.
fn accept(host: &mut dyn ServerHost, player: u128, id: u64, target: Option<u128>, challenge: bool) {
    let Some(r) = inbound(player, id, challenge) else {
        let t = Text::translate("cobblemon.ui.interact.request_already_expired", vec![]).with_style(super::ui::style(false, false, Some("red")));
        return super::wild::tell(host, player, t);
    };
    let max = if challenge { PVP_DISTANCE() } else { TRADE_DISTANCE() };
    let mut accepted = false;
    if !can_interact(&*host, player, target.unwrap_or(r.sender), max) {
        notify(host, player, true, "ui.interact.failed", vec![]);
    } else if busy(r.sender) || busy(r.receiver) {
        notify(host, player, true, "ui.interact.unavailable", vec![]);
    } else if can_accept(host, &r) {
        accepted = true;
    }
    remove(host, &r);
    if accepted {
        on_accept(host, &r);
    }
}

/// RequestManager.declineRequest.
fn decline(host: &mut dyn ServerHost, r: &Request) {
    remove(host, r);
    let (rn, sn) = (aqua(name(&*host, r.receiver)), aqua(name(&*host, r.sender)));
    match r.format() {
        // ChallengeManager.onDecline
        Some(f) => {
            notify_sender(host, r, true, "decline.sender", vec![rn, type_name(f)]);
            notify_receiver(host, r, false, "decline.receiver", vec![sn, type_name(f)]);
        }
        None => {
            notify_sender(host, r, true, "decline.sender", vec![rn]);
            notify_receiver(host, r, false, "decline.receiver", vec![sn]);
        }
    }
}

/// ChallengeManager.canAccept / TeamManager.canAccept: false (both sides told why) when it can't start.
fn can_accept(host: &mut dyn ServerHost, r: &Request) -> bool {
    let has_party = |host: &mut dyn ServerHost, p: u128| !party::load(host, p).is_empty();
    match r.kind {
        ReqKind::Challenge(_) => {
            if !has_party(host, r.receiver) {
                let n = aqua(name(&*host, r.receiver));
                notify_sender(host, r, true, "error.insufficient_pokemon.other", vec![n]);
                notify_receiver(host, r, true, "error.insufficient_pokemon.self", vec![]);
            } else if !has_party(host, r.sender) {
                let n = aqua(name(&*host, r.sender));
                notify_sender(host, r, true, "error.insufficient_pokemon.self", vec![]);
                notify_receiver(host, r, true, "error.insufficient_pokemon.other", vec![n]);
            } else {
                return true;
            }
            false
        }
        ReqKind::Multi(_) => {
            let teams = with(|st| {
                let get = |id: u128| st.teams.iter().find(|t| t.id == id).map(|t| t.players.clone());
                get(r.receiver_id).zip(get(r.sender_id))
            });
            let both = |host: &mut dyn ServerHost, key: &str, args: Vec<Text>| {
                notify_sender(host, r, true, key, args.clone());
                notify_receiver(host, r, true, key, args);
            };
            let Some((receivers, senders)) = teams else {
                both(host, "error.missing_team", vec![]);
                return false;
            };
            let players: Vec<u128> = receivers.into_iter().chain(senders).collect();
            let with_party = players.iter().filter(|&&p| has_party(host, p)).count();
            let dims: Vec<_> = players.iter().map(|&p| host.player(p).and_then(|p| p.dimension(&*host))).collect();
            let pos: Vec<[f64; 3]> = players.iter().map(|&p| host.player(p).and_then(|p| p.entity().position(&*host)).unwrap_or([0.0; 3])).collect();
            let far = far_away(&pos).map(|i| players[i]);
            if players.len() != MAX_TEAM_MEMBER_COUNT * 2 {
                both(host, "error.invalid_team_size", vec![Text::literal(MAX_TEAM_MEMBER_COUNT.to_string())]);
            } else if with_party != players.len() {
                both(host, "error.insufficient_pokemon", vec![]);
            } else if dims.iter().any(|d| *d != dims[0]) {
                both(host, "error.player_different_dimension", vec![]);
            } else if let Some(p) = far {
                let n = aqua(name(&*host, p));
                both(host, "error.player_distance", vec![n]);
            } else {
                return true;
            }
            false
        }
        ReqKind::Team => {
            let (receiver_team, sender_team) = with(|st| (team_of(st, r.receiver).is_some(), team_of(st, r.sender).map(|t| t.players.len())));
            if !has_party(host, r.sender) {
                notify_sender(host, r, true, "error.no_pokemon", vec![]);
                notify_receiver(host, r, true, "error.no_pokemon", vec![]);
            } else if receiver_team {
                let n = aqua(name(&*host, r.receiver));
                notify_sender(host, r, true, "error.existing_team.other", vec![n]);
                notify_receiver(host, r, true, "error.existing_team.self", vec![]);
            } else if sender_team.is_some_and(|n| n >= MAX_TEAM_MEMBER_COUNT) {
                let n = aqua(name(&*host, r.receiver));
                notify_sender(host, r, true, "error.max_team_size.other", vec![n]);
                notify_receiver(host, r, true, "error.max_team_size.self", vec![]);
            } else {
                return true;
            }
            false
        }
    }
}

/// ChallengeManager.validateProximity: the first player further than MAX_BATTLE_RADIUS (horizontally) from the
/// group's middle.
fn far_away(pos: &[[f64; 3]]) -> Option<usize> {
    let n = pos.len().max(1) as f64;
    let (cx, cz) = pos.iter().fold((0.0, 0.0), |(x, z), p| (x + p[0] / n, z + p[2] / n));
    pos.iter().position(|p| (p[0] - cx).powi(2) + (p[2] - cz).powi(2) > MAX_BATTLE_RADIUS * MAX_BATTLE_RADIUS)
}

/// ChallengeManager.onAccept (BattleBuilder) and TeamManager.onAccept.
fn on_accept(host: &mut dyn ServerHost, r: &Request) {
    let format = match r.kind {
        ReqKind::Team => {
            let (rn, sn) = (aqua(name(&*host, r.receiver)), aqua(name(&*host, r.sender)));
            notify_sender(host, r, false, "accept.sender", vec![rn]);
            notify_receiver(host, r, false, "accept.receiver", vec![sn]);
            return join_team(host, r.sender, r.receiver);
        }
        ReqKind::Challenge(f) | ReqKind::Multi(f) => f,
    };
    let result = if let ReqKind::Multi(_) = r.kind {
        // pvp2v2: everyone leads with their first party Pokémon.
        let players: Vec<u128> = members(r.receiver_id, r.receiver, true).into_iter().chain(members(r.sender_id, r.sender, true)).collect();
        let spec: Vec<(u128, Option<String>)> = players.iter().map(|&p| (p, party::load(host, p).first().map(|m| m.uuid.clone()))).collect();
        let (a, b) = spec.split_at(spec.len().min(2));
        pvp::start(host, format, [a.to_vec(), b.to_vec()])
    } else {
        let lead = |p: u128| with(|st| st.leads.get(&p).cloned());
        pvp::start(host, format, [vec![(r.receiver, lead(r.receiver))], vec![(r.sender, lead(r.sender))]])
    };
    if let Err(errors) = result {
        let everyone: Vec<u128> = members(r.receiver_id, r.receiver, true).into_iter().chain(members(r.sender_id, r.sender, true)).collect();
        for (who, t) in errors {
            let t = t.with_style(super::ui::style(false, false, Some("red")));
            for p in everyone.iter().filter(|&&p| who.is_none_or(|w| w == p)) {
                super::wild::tell(host, *p, t.clone());
            }
        }
    }
}

// ---- TeamManager -----------------------------------------------------------------------------------------------

/// TeamManager.createTeam / joinTeam: `receiver` joins `sender`'s team, or both found one.
fn join_team(host: &mut dyn ServerHost, sender: u128, receiver: u128) {
    // Other invites to the joiners are canceled.
    let stale: Vec<Request> = with(|st| st.requests.iter().filter(|r| r.kind == ReqKind::Team && (r.receiver == receiver || r.receiver == sender)).cloned().collect());
    for r in stale {
        cancel(host, &r, false);
    }
    let old: Vec<u128> = with(|st| match st.teams.iter_mut().find(|t| t.players.contains(&sender)) {
        Some(t) => {
            let old = t.players.clone();
            t.players.push(receiver);
            old
        }
        None => {
            st.next += 1;
            let id = (1u128 << 127) | st.next as u128;
            st.teams.push(Team { id, players: vec![sender, receiver] });
            vec![]
        }
    });
    // TeamMemberAddNotificationHandler: the members already there hear of the new one.
    let n = aqua(name(&*host, receiver));
    let green = super::ui::style(false, false, Some("green"));
    for p in old {
        super::wild::tell(host, p, Text::translate("cobblemon.team.join.other", vec![n.clone()]).with_style(green.clone()));
    }
}

/// TeamManager.removeTeamMember: `player` leaves; a team of one is disbanded.
pub(crate) fn leave_team(host: &mut dyn ServerHost, player: u128) {
    let Some((id, rest)) = with(|st| {
        let t = st.teams.iter_mut().find(|t| t.players.contains(&player))?;
        t.players.retain(|p| *p != player);
        Some((t.id, t.players.clone()))
    }) else {
        return;
    };
    let red = super::ui::style(false, false, Some("red"));
    // TeamMemberRemoveNotificationHandler, for the leaver and the others.
    let own = if rest.len() + 1 > 1 { "cobblemon.team.left.self" } else { "cobblemon.team.disband" };
    super::wild::tell(host, player, Text::translate(own, vec![]).with_style(red.clone()));
    let n = aqua(name(&*host, player));
    for p in &rest {
        super::wild::tell(host, *p, Text::translate("cobblemon.team.left.other", vec![n.clone()]).with_style(red.clone()));
    }
    if rest.len() == 1 {
        disband(host, id);
    }
}

/// TeamManager.disbandTeam: its pending requests go, and the last member is told.
fn disband(host: &mut dyn ServerHost, id: u128) {
    let players = with(|st| st.teams.iter().find(|t| t.id == id).map(|t| t.players.clone())).unwrap_or_default();
    let team_reqs: Vec<Request> = with(|st| st.requests.iter().filter(|r| r.kind == ReqKind::Team && players.contains(&r.sender)).cloned().collect());
    for r in team_reqs {
        cancel(host, &r, false);
    }
    if let Some(r) = find(|r| r.receiver_id == id) {
        decline(host, &r);
    }
    if let Some(r) = find(|r| r.sender_id == id) {
        cancel(host, &r, false);
    }
    let red = super::ui::style(false, false, Some("red"));
    for p in &players {
        super::wild::tell(host, *p, Text::translate("cobblemon.team.disband", vec![]).with_style(red.clone()));
    }
    with(|st| st.teams.retain(|t| t.id != id));
}

// ---- payload commands and ticking ------------------------------------------------------------------------------

fn parse_player(s: Option<&str>) -> Option<u128> {
    u128::from_str_radix(s?, 16).ok()
}

/// ChallengeHandler: a challenge from BattleConfigureGUI.
fn challenge(host: &mut dyn ServerHost, player: u128, target: u128, lead: &str, kind: Kind, level: i32) {
    if host.player(target).is_none() || !party::load(host, player).iter().any(|m| m.uuid == lead) {
        return;
    }
    with(|st| st.leads.insert(player, lead.to_owned()));
    let format = Format::new(kind, if pvp::LEVEL_RULES.contains(&level) { level } else { -1 });
    let id = with(|st| {
        st.next += 1;
        st.next
    });
    let ticks_left = CHALLENGE_SECONDS * 20;
    let r = if kind == Kind::Multi {
        // MultiBattleChallenge needs both players in teams.
        let Some((s, t)) = with(|st| team_of(st, player).map(|t| t.id).zip(team_of(st, target).map(|t| t.id))) else { return };
        Request { id, kind: ReqKind::Multi(format), sender: player, receiver: target, sender_id: s, receiver_id: t, ticks_left }
    } else {
        Request { id, kind: ReqKind::Challenge(format), sender: player, receiver: target, sender_id: player, receiver_id: target, ticks_left }
    };
    send_request(host, r);
}

fn run(host: &mut dyn ServerHost, player: u128, text: &str) {
    let mut w = text.split(' ');
    match w.next() {
        Some("challenge") => {
            let (Some(target), Some(lead), Some(kind), Some(level)) = (parse_player(w.next()), w.next(), w.next().and_then(Kind::parse), w.next().and_then(|l| l.parse().ok())) else { return };
            challenge(host, player, target, lead, kind, level);
        }
        // ChallengeResponseHandler
        Some("respond") => {
            let (Some(target), Some(id), Some(lead), Some(yes)) = (parse_player(w.next()), w.next().and_then(|i| i.parse().ok()), w.next(), w.next()) else { return };
            if host.player(target).is_none() || !party::load(host, player).iter().any(|m| m.uuid == lead) {
                return;
            }
            with(|st| st.leads.insert(player, lead.to_owned()));
            if yes == "1" {
                accept(host, player, id, Some(target), true);
            } else if let Some(r) = inbound(player, id, true) {
                decline(host, &r);
            }
        }
        // TeamRequestHandler
        Some("team") => {
            let Some(target) = parse_player(w.next()).filter(|t| host.player(*t).is_some()) else { return };
            let id = with(|st| {
                st.next += 1;
                st.next
            });
            let r = Request { id, kind: ReqKind::Team, sender: player, receiver: target, sender_id: player, receiver_id: target, ticks_left: TEAM_SECONDS * 20 };
            send_request(host, r);
        }
        // TeamRequestResponseHandler
        Some("team_respond") => {
            let (Some(_target), Some(id), Some(yes)) = (parse_player(w.next()), w.next().and_then(|i| i.parse().ok()), w.next()) else { return };
            if yes == "1" {
                accept(host, player, id, None, false);
            } else if let Some(r) = inbound(player, id, false) {
                decline(host, &r);
            }
        }
        Some("team_leave") => leave_team(host, player),
        // SpectateBattleHandler
        Some("spectate") => {
            let Some(target) = parse_player(w.next()) else { return };
            if !super::wild::in_battle(target) || !ALLOW_SPECTATING {
                return eprintln!("[cobblemon] battle of player {target:x} not found ({player:x} tried spectating)");
            }
            let entity = host.player(target).map(|t| t.entity().id());
            let looking = host.player(player).is_some_and(|p| traced(&*host, p.entity()) == entity && entity.is_some());
            if !looking {
                let t = Text::translate("cobblemon.ui.interact.failed", vec![]).with_style(super::ui::style(false, false, Some("yellow")));
                return super::wild::tell(host, player, t);
            }
            spectate(host, player, target);
        }
        _ => {}
    }
}

/// `/spectateBattle <player>` (SpectateBattleCommand, permission level 4 as CobblemonPermissions.SPECTATE_BATTLE);
/// the literal keeps its case as in Kotlin.
pub const SPECTATE: &str = "spectateBattle";

pub fn run_command(host: &mut dyn ServerHost, source: &mod_api::CommandSource, command: &mod_api::CommandInvocation) -> Option<Text> {
    let mod_api::CommandSource::Player { player, .. } = source else { return Some(Text::literal("A player must run this.")) };
    let Some(mod_api::CommandArgumentValue::Player(target)) = command.argument("player").cloned() else { return None };
    spectate(host, player.uuid(), target.uuid());
    None
}

/// SpectateBattleHandler.spectateBattle (also `/spectateBattle <player>`): refusals in red.
pub fn spectate(host: &mut dyn ServerHost, player: u128, target: u128) {
    if let Err(key) = pvp::spectate(host, player, target) {
        let t = Text::translate(format!("cobblemon.{key}"), vec![]).with_style(super::ui::style(false, false, Some("red")));
        super::wild::tell(host, player, t);
    }
}

/// Every server tick: queued payload commands, then request expiry (afterOnServer(expiryTime)).
pub fn tick(host: &mut dyn ServerHost) {
    for (player, text) in std::mem::take(&mut *JOBS.lock().unwrap()) {
        run(host, player, &text);
    }
    let expired: Vec<Request> = with(|st| {
        for r in &mut st.requests {
            r.ticks_left = r.ticks_left.saturating_sub(1);
        }
        st.requests.iter().filter(|r| r.ticks_left == 0).cloned().collect()
    });
    for r in expired {
        cancel(host, &r, true);
    }
}

/// RequestManager.onLogoff (both managers), TeamManager's team leave and BattleRegistry.onPlayerDisconnect.
pub fn logged_out(host: &mut dyn ServerHost, player: u128) {
    pvp::logged_out(player);
    for challenge in [true, false] {
        if let Some(r) = find(|r| r.is_challenge() == challenge && r.sender_id == player) {
            cancel(host, &r, false);
        }
        let inbound: Vec<Request> = with(|st| st.requests.iter().filter(|r| r.is_challenge() == challenge && r.receiver_id == player).cloned().collect());
        for r in inbound {
            decline(host, &r);
        }
    }
    with(|st| st.leads.remove(&player));
    leave_team(host, player);
}

#[cfg(test)]
mod tests {
    #[test]
    fn request_checks_every_sent_out_member_and_ignores_unspawned_ones() {
        let party = [("lead", Some(10)), ("ball", None), ("second", Some(12))];
        let busy = |lock: &str| super::party_busy(party.into_iter(), |uuid, _| uuid == lock);
        assert!(!busy("ball"));
        assert!(!busy("in_pc"));
        assert!(busy("second"));
        assert!(!busy(""));
        assert!(busy("lead"));
        assert!(!super::party_busy(std::iter::empty(), |_, _| true));
    }

    #[test]
    fn proximity() {
        let near = [[0.0, 64.0, 0.0], [3.0, 70.0, 0.0], [0.0, 64.0, 3.0], [3.0, 0.0, 3.0]];
        assert_eq!(super::far_away(&near), None);
        let far = [[0.0, 64.0, 0.0], [1.0, 64.0, 0.0], [0.0, 64.0, 1.0], [80.0, 64.0, 0.0]];
        // the middle is dragged to x = 20.25, so (like validateProximity's firstOrNull) the first player is already out
        assert_eq!(super::far_away(&far), Some(0));
        let far = [[0.0, 64.0, 0.0], [1.0, 64.0, 0.0], [0.0, 64.0, 1.0], [1.0, 64.0, 1.0], [2.0, 64.0, 0.0], [70.0, 64.0, 0.0]];
        assert_eq!(super::far_away(&far), Some(5));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::challenge::JOBS", JOBS.lock().map_or(0, |g| g.len())));
}
