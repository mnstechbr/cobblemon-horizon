//! Trading (TradeManager, RequestManager's trade requests, ActiveTrade): the send key at another player opens the
//! interact wheel; its trade button sends a request (or accepts theirs), both pick a party Pokémon, both accept,
//! the initiator's animation asks for the swap, and trade evolutions are offered. `/testtrade <properties>` starts a
//! trade with a stand-in partner, since a second player can't be tested here.
pub mod client;

use std::sync::Mutex;

use mod_api::{IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Text};
use serde_json::{json, Value};

use crate::battle::challenge::busy;
use crate::party::{self, uuid_string, Pokemon};

/// Sâ†’C, JSON with `t`: wheel, started, offer, accepted, process, completed, cancelled.
pub const SYNC: &str = "cobblemon:trade";
/// Câ†’S: `trade <entity>` (the wheel's button), `update <uuid|->`, `accept <true|false>`, `perform`, `cancel`.
pub const ACTION: &str = "cobblemon:trade_action";
pub const COMMAND: &str = "testtrade";
/// TradeRequest.expiryTime, 20 s.
const EXPIRY: u32 = 20 * 20;
/// Cobblemon config tradeMaxDistance.
#[allow(non_snake_case)]
fn MAX_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.tradeMaxDistance
}
/// The stand-in partner of `/testtrade`.
const DUMMY: u128 = 1;

#[derive(Clone, Debug, PartialEq)]
struct Request {
    id: u32,
    sender: u128,
    receiver: u128,
    ticks: u32,
}

struct Trade {
    /// ActiveTrade(player1 = receiver, player2 = sender).
    p: [u128; 2],
    names: [String; 2],
    offer: [Option<String>; 2],
    /// accepted[i]: player i accepted the other's offer.
    accepted: [bool; 2],
    /// `/testtrade`'s partner party (player 2); thrown away afterwards.
    dummy: Option<Vec<Pokemon>>,
}

impl Trade {
    fn side(&self, player: u128) -> usize {
        (self.p[1] == player) as usize
    }
}

static REQUESTS: Mutex<Vec<Request>> = Mutex::new(vec![]);
static TRADES: Mutex<Vec<Trade>> = Mutex::new(vec![]);
static ACTIONS: Mutex<Vec<(u128, String)>> = Mutex::new(vec![]);
static NEXT_ID: Mutex<u32> = Mutex::new(1);

pub fn is_trading(player: u128) -> bool {
    TRADES.lock().unwrap().iter().any(|t| t.p.contains(&player))
}

// ---- pure logic (selftested) -----------------------------------------------------------------------------------

/// RequestManager.sendRequest's checks, in its order. Returns an older request of the sender's to another player
/// (cancelled first, as Cobblemon does) and either the new request or the lang key refusing it.
fn send_request(reqs: &mut Vec<Request>, id: u32, sender: u128, receiver: u128, valid: bool, busy: bool) -> (Option<Request>, Result<Request, &'static str>) {
    if sender == receiver {
        return (None, Err("cobblemon.ui.interact.failed"));
    }
    let mut old = None;
    if let Some(i) = reqs.iter().position(|r| r.sender == sender && r.receiver != receiver) {
        old = Some(reqs.remove(i));
    }
    let r = if reqs.iter().any(|r| r.sender == sender && r.receiver == receiver) {
        Err("cobblemon.trade.error.duplicate")
    } else if reqs.iter().any(|r| r.sender == receiver && r.receiver == sender) {
        Err("cobblemon.trade.error.pending")
    } else if !valid {
        Err("cobblemon.ui.interact.failed")
    } else if busy {
        Err("cobblemon.ui.interact.unavailable")
    } else {
        let r = Request { id, sender, receiver, ticks: 0 };
        reqs.push(r.clone());
        Ok(r)
    };
    (old, r)
}

/// Pokemon.cacheFriendship: the friendship it had with its OT, kept when it leaves them.
fn cache_friendship(p: &mut Pokemon, owner: &str) {
    if p.ot == owner {
        p.ot_friendship = Some(p.friendship);
    }
}

/// Pokemon.restoreFriendship: back with its OT, the cached friendship returns.
fn restore_friendship(p: &mut Pokemon, owner: &str) -> bool {
    if p.ot != owner {
        return false;
    }
    if let Some(f) = p.ot_friendship.take() {
        p.friendship = f;
    }
    true
}

/// TradeManager.performTrade's friendship handling: `a` goes from `a_owner` to `b_owner` and `b` the other way;
/// a Pokémon not returning to its OT starts again at its base friendship. The OT itself never changes.
fn swap_friendship(a: &mut Pokemon, a_owner: &str, b: &mut Pokemon, b_owner: &str) {
    cache_friendship(a, a_owner);
    cache_friendship(b, b_owner);
    if !restore_friendship(b, a_owner) {
        b.friendship = crate::evolution::base_friendship(&b.form_key());
    }
    if !restore_friendship(a, b_owner) {
        a.friendship = crate::evolution::base_friendship(&a.form_key());
    }
}

// ---- server ----------------------------------------------------------------------------------------------------

fn name(host: &dyn ServerHost, player: u128) -> String {
    if player == DUMMY {
        return "Trade Partner".into();
    }
    host.player(player).and_then(|p| p.name(host)).unwrap_or_default()
}

fn aqua(s: &str) -> Text {
    Text::literal(s).with_style(crate::battle::ui::style(false, false, Some("#55FFFF")))
}

/// PlayerActionRequest.notify: yellow, or red for an error.
fn notify(host: &mut dyn ServerHost, player: u128, error: bool, key: &str, args: Vec<Text>) {
    let t = Text::translate(key, args).with_style(crate::battle::ui::style(false, false, Some(if error { "#FF5555" } else { "#FFFF55" })));
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t);
    }
}

fn send(host: &mut dyn ServerHost, player: u128, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

fn distance(host: &dyn ServerHost, a: u128, b: u128) -> Option<f64> {
    let pa = host.player(a)?.entity();
    let pb = host.player(b)?.entity();
    (pa.level(host)? == pb.level(host)?).then_some(())?;
    let (x, y) = (pa.position(host)?, pb.position(host)?);
    Some(((x[0] - y[0]).powi(2) + (x[1] - y[1]).powi(2) + (x[2] - y[2]).powi(2)).sqrt())
}

/// PlayerInteractOptionsPacket's TRADE status, and whether that player asked us first (the wheel's exclamation).
pub fn wheel_status(host: &dyn ServerHost, player: u128, target: u128) -> (&'static str, bool) {
    let status = if distance(host, player, target).is_none_or(|d| d > MAX_DISTANCE()) {
        "TOO_FAR"
    } else if busy(target) {
        "UNAVAILABLE"
    } else {
        "AVAILABLE"
    };
    (status, REQUESTS.lock().unwrap().iter().any(|r| r.sender == target && r.receiver == player))
}

/// The wheel's trade button: accept their request when there is one, else send ours (OfferTradePacket).
fn wheel_trade(host: &mut dyn ServerHost, player: u128, entity: u32) {
    let Some(target) = host.entity(entity).and_then(|e| e.uuid(host)) else { return };
    let inbound = REQUESTS.lock().unwrap().iter().find(|r| r.sender == target && r.receiver == player).map(|r| r.id);
    match inbound {
        Some(id) => accept_request(host, player, id),
        None => {
            let valid = distance(&*host, player, target).is_some_and(|d| d <= MAX_DISTANCE());
            let id = { let mut n = NEXT_ID.lock().unwrap(); *n += 1; *n };
            let unavailable = busy(target);
            let (old, r) = send_request(&mut REQUESTS.lock().unwrap(), id, player, target, valid, unavailable);
            if let Some(old) = old {
                cancelled(host, &old, false);
            }
            let (sn, rn) = (name(&*host, player), name(&*host, target));
            match r {
                Err(key) => notify(host, player, true, key, vec![aqua(&rn)]),
                Ok(_) => {
                    notify(host, player, false, "cobblemon.trade.sent", vec![aqua(&rn)]);
                    notify(host, target, false, "cobblemon.trade.received", vec![aqua(&sn)]);
                }
            }
        }
    }
}

/// RequestManager.cancelRequest's messages: by the sender, or expired.
fn cancelled(host: &mut dyn ServerHost, r: &Request, expired: bool) {
    let k = if expired { "expired" } else { "canceled" };
    let (sn, rn) = (name(&*host, r.sender), name(&*host, r.receiver));
    notify(host, r.sender, true, &format!("cobblemon.trade.{k}.sender"), vec![aqua(&rn)]);
    notify(host, r.receiver, true, &format!("cobblemon.trade.{k}.receiver"), vec![aqua(&sn)]);
}

/// RequestManager.acceptRequest + TradeManager.canAccept/onAccept.
fn accept_request(host: &mut dyn ServerHost, player: u128, id: u32) {
    let r = {
        let mut reqs = REQUESTS.lock().unwrap();
        let Some(i) = reqs.iter().position(|r| r.id == id && r.receiver == player) else {
            drop(reqs);
            return notify(host, player, true, "cobblemon.ui.interact.request_already_expired", vec![]);
        };
        reqs.remove(i)
    };
    let (sn, rn) = (name(&*host, r.sender), name(&*host, r.receiver));
    if distance(&*host, player, r.sender).is_none_or(|d| d > MAX_DISTANCE()) {
        return notify(host, player, true, "cobblemon.ui.interact.failed", vec![]);
    }
    if busy(r.sender) || busy(r.receiver) {
        return notify(host, player, true, "cobblemon.ui.interact.unavailable", vec![]);
    }
    if party::load(host, r.sender).is_empty() {
        notify(host, r.sender, true, "cobblemon.trade.error.insufficient_pokemon.self", vec![]);
        return notify(host, r.receiver, true, "cobblemon.trade.error.insufficient_pokemon.other", vec![aqua(&sn)]);
    }
    if party::load(host, r.receiver).is_empty() {
        // Cobblemon names the sender here too.
        notify(host, r.sender, true, "cobblemon.trade.error.insufficient_pokemon.other", vec![aqua(&sn)]);
        return notify(host, r.receiver, true, "cobblemon.trade.error.insufficient_pokemon.self", vec![]);
    }
    notify(host, r.sender, false, "cobblemon.trade.accept.sender", vec![aqua(&rn)]);
    notify(host, r.receiver, false, "cobblemon.trade.accept.receiver", vec![aqua(&sn)]);
    start(host, Trade { p: [r.receiver, r.sender], names: [rn, sn], offer: [None, None], accepted: [false; 2], dummy: None });
}

/// TradeStartedPacket's party: mapNullPreserving over the slots, so an empty slot is null.
fn party_views(host: &mut dyn ServerHost, t: &Trade, i: usize) -> Vec<Value> {
    match (&t.dummy, i) {
        (Some(d), 1) => d.iter().map(Pokemon::client_view).collect(),
        _ => party::load_slots(host, t.p[i]).iter().map(|p| p.as_ref().map_or(Value::Null, Pokemon::client_view)).collect(),
    }
}

/// TradeStartedPacket to both.
fn start(host: &mut dyn ServerHost, t: Trade) {
    let parties = [party_views(host, &t, 0), party_views(host, &t, 1)];
    for i in 0..2 {
        send(host, t.p[i], json!({"t": "started", "me": t.names[i], "name": t.names[1 - i], "mine": parties[i], "theirs": parties[1 - i]}));
    }
    let dummy_offer = t.dummy.as_ref().and_then(|d| d.first()).map(|p| p.uuid.clone());
    TRADES.lock().unwrap().push(t);
    if let Some(u) = dummy_offer {
        update_offer(host, DUMMY, Some(u));
    }
}

fn with_trade<R>(player: u128, f: impl FnOnce(&mut Trade) -> R) -> Option<R> {
    TRADES.lock().unwrap().iter_mut().find(|t| t.p.contains(&player)).map(f)
}

fn send_both(host: &mut dyn ServerHost, p: [u128; 2], f: impl Fn(usize) -> Value) {
    for (i, id) in p.into_iter().enumerate() {
        send(host, id, f(i));
    }
}

/// ActiveTrade.updateOffer (UpdateTradeOfferHandler checks it is in the party and tradeable).
fn update_offer(host: &mut dyn ServerHost, player: u128, uuid: Option<String>) {
    let Some((p, side, dummy)) = with_trade(player, |t| (t.p, t.side(player), t.dummy.clone())) else {
        return send(host, player, json!({"t": "cancelled"}));
    };
    let mon = match &uuid {
        None => None,
        Some(u) => {
            let party = if side == 1 && dummy.is_some() { dummy.unwrap() } else { party::load(host, player) };
            match party.into_iter().find(|m| &m.uuid == u) {
                Some(m) if m.tradeable => Some(m),
                _ => return,
            }
        }
    };
    with_trade(player, |t| {
        t.offer[side] = uuid.clone();
        // Cobblemon clears one flag here and lets the client drop the other; both go, so nobody stays accepted on
        // an offer that changed.
        t.accepted = [false; 2];
    });
    let view = mon.as_ref().map(Pokemon::client_view);
    send_both(host, p, |i| json!({"t": "offer", "mine": i == side, "pokemon": view}));
    send_both(host, p, |_| json!({"t": "accepted", "mine": false, "theirs": false}));
    // The stand-in accepts whatever is offered to it.
    if dummy_side(player).is_some() && side == 0 && uuid.is_some() {
        update_acceptance(host, DUMMY, true);
    }
}

fn dummy_side(player: u128) -> Option<()> {
    with_trade(player, |t| t.dummy.is_some()).filter(|d| *d).map(|_| ())
}

/// ActiveTrade.updateAcceptance: both accepted starts the process; the one who accepted last is the initiator.
fn update_acceptance(host: &mut dyn ServerHost, player: u128, accepted: bool) {
    let Some((p, side, both)) = with_trade(player, |t| {
        let side = t.side(player);
        if t.offer[1 - side].is_none() || t.offer[side].is_none() {
            return None;
        }
        t.accepted[side] = accepted;
        Some((t.p, side, t.accepted))
    }).flatten() else { return };
    send_both(host, p, |i| json!({"t": "accepted", "mine": both[i], "theirs": both[1 - i]}));
    if both == [true, true] {
        send_both(host, p, |i| json!({"t": "process", "initiator": i == side}));
    }
}

// The host only writes one player's attachment at a time. Do not announce a
// completed trade on failure. Restore the first slot layout if the second write fails.
fn write_pair(dummy: bool, mut write: impl FnMut(usize, bool) -> bool) -> bool {
    if !write(0, false) { return false }
    if dummy || write(1, false) { return true }
    if !write(0, true) {
        eprintln!("[cobblemon] trade rollback failed; check both parties before retrying");
    }
    false
}

#[test]
fn trade_write_failures() {
    for (dummy, fail, expected) in [
        (false, 0, vec![(0, false)]),
        (false, 1, vec![(0, false), (1, false), (0, true)]),
        (false, 2, vec![(0, false), (1, false)]),
        (true, 1, vec![(0, false)]),
    ] {
        let mut calls = vec![];
        let ok = write_pair(dummy, |side, restore| {
            calls.push((side, restore));
            restore || side != fail
        });
        assert_eq!(calls, expected);
        assert_eq!(ok, dummy || fail == 2);
    }
}

/// PerformTradeHandler â†’ ActiveTrade.performTrade â†’ TradeManager.performTrade.
fn perform(host: &mut dyn ServerHost, player: u128) {
    let Some((p, offer, dummy)) = with_trade(player, |t| (t.accepted == [true, true]).then(|| (t.p, t.offer.clone(), t.dummy.clone()))).flatten() else { return };
    let [Some(u0), Some(u1)] = offer else { return };
    // Recheck at commit time. Either player may have left during the animation.
    if p[0] == p[1] || u0 == u1 || host.player(p[0]).is_none()
        || (dummy.is_none() && host.player(p[1]).is_none()) {
        return cancel(host, player);
    }
    let originals = [
        party::load_slots(host, p[0]),
        dummy.as_ref().map(|v| v.iter().cloned().map(Some).collect()).unwrap_or_else(|| party::load_slots(host, p[1])),
    ];
    let mut parties = originals.each_ref().map(|slots| slots.iter().flatten().cloned().collect::<Vec<_>>());
    let (Some(i0), Some(i1)) = (parties[0].iter().position(|m| m.uuid == u0), parties[1].iter().position(|m| m.uuid == u1)) else {
        eprintln!("[cobblemon] trade with Pokémon no longer in the party; cancelled");
        return cancel(host, player);
    };
    if !parties[0][i0].tradeable || !parties[1][i1].tradeable {
        return cancel(host, player);
    }
    for (i, u) in [(0, &u0), (1, &u1)] {
        if party::sendout::out_uuids(p[i]).contains(u) {
            party::sendout::recall(host, p[i], u);
        }
    }
    let mut a = parties[0].remove(i0);
    let mut b = parties[1].remove(i1);
    swap_friendship(&mut a, &uuid_string(p[0]), &mut b, &uuid_string(p[1]));
    // PlayerPartyStore.add fills the first hole, which is where the traded one left.
    parties[0].insert(i0, b.clone());
    parties[1].insert(i1, a.clone());
    let mut swapped = originals.clone();
    for (side, uuid, received) in [(0, &u0, &b), (1, &u1, &a)] {
        let Some(slot) = swapped[side].iter_mut().find(|slot| slot.as_ref().is_some_and(|m| &m.uuid == uuid)) else {
            return cancel(host, player);
        };
        *slot = Some(received.clone());
    }
    if !write_pair(dummy.is_some(), |side, restore| {
        let slots = if restore { &originals[side] } else { &swapped[side] };
        party::try_store_slots(host, p[side], slots)
    }) {
        return cancel(host, player);
    }
    crate::advancements::on_trade(host, p[0], &a, &b);
    if dummy.is_none() { crate::advancements::on_trade(host, p[1], &b, &a); }
    // TradeEvolution.attemptEvolution, each with what it was traded for.
    if let Some(e) = crate::evolution::trade_evolution(Some(&*host), p[0], &b, &a) {
        crate::evolution::start(host, p[0], &mut parties[0], i0, e);
    }
    if dummy.is_none() {
        if let Some(e) = crate::evolution::trade_evolution(Some(&*host), p[1], &a, &b) {
            crate::evolution::start(host, p[1], &mut parties[1], i1, e);
        }
    }
    for side in 0..if dummy.is_some() { 1 } else { 2 } {
        if swapped[side].iter().flatten().eq(parties[side].iter()) {
            party::notify_slots_saved(host, p[side], &swapped[side]);
        } else {
            // Evolution changed the already traded party.
            party::save(host, p[side], &parties[side]);
        }
    }
    with_trade(player, |t| {
        if t.dummy.is_some() {
            t.dummy = Some(parties[1].clone());
        }
        t.offer = [None, None];
        t.accepted = [false; 2];
    });
    let ids = [u0, u1];
    send_both(host, p, |i| json!({"t": "completed", "mine": ids[i], "theirs": ids[1 - i]}));
    // Each client offers what it just received (TradeGUI's completed handler); the stand-in does the same.
    if dummy.is_some() {
        update_offer(host, DUMMY, Some(a.uuid.clone()));
    }
}

/// CancelTradeHandler / ActiveTrade.cancelTrade.
fn cancel(host: &mut dyn ServerHost, player: u128) {
    let gone = {
        let mut trades = TRADES.lock().unwrap();
        trades.iter().position(|t| t.p.contains(&player)).map(|i| trades.remove(i))
    };
    if let Some(t) = gone {
        send_both(host, t.p, |_| json!({"t": "cancelled"}));
    }
}

pub struct ActionHandler;

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, cx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = cx.player() else { return Ok(()) };
        let msg: String = String::from_utf8_lossy(&payload.0).chars().take(60).collect();
        ACTIONS.lock().unwrap().push((player.uuid(), msg));
        Ok(())
    }
}

fn action(host: &mut dyn ServerHost, player: u128, msg: &str) {
    match msg.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["trade", e] => {
            if let Ok(e) = e.parse() {
                wheel_trade(host, player, e);
            }
        }
        ["update", "-"] => update_offer(host, player, None),
        ["update", u] => update_offer(host, player, Some((*u).into())),
        ["accept", a] => update_acceptance(host, player, *a == "true"),
        ["perform"] => perform(host, player),
        ["cancel"] => cancel(host, player),
        _ => {}
    }
}

/// Every tick: client actions, then requests past their 20 s expire.
pub fn tick(host: &mut dyn ServerHost) {
    for (player, msg) in std::mem::take(&mut *ACTIONS.lock().unwrap()) {
        action(host, player, &msg);
    }
    let expired: Vec<Request> = {
        let mut reqs = REQUESTS.lock().unwrap();
        reqs.iter_mut().for_each(|r| r.ticks += 1);
        let (gone, keep) = std::mem::take(&mut *reqs).into_iter().partition(|r| r.ticks >= EXPIRY);
        *reqs = keep;
        gone
    };
    for r in expired {
        cancelled(host, &r, true);
    }
}

fn forget_player(player: u128, actions: &mut Vec<(u128, String)>, requests: &mut Vec<Request>) -> Vec<Request> {
    actions.retain(|(id, _)| *id != player);
    let (gone, keep) = std::mem::take(requests).into_iter().partition(|r| r.sender == player || r.receiver == player);
    *requests = keep;
    gone
}

#[test]
fn logout_clears_pending_trade_actions_and_both_request_directions() {
    let mut requests = vec![];
    for (id, a, b) in [(1, 31, 32), (2, 33, 31), (3, 34, 35)] {
        assert!(send_request(&mut requests, id, a, b, true, false).1.is_ok());
    }
    assert!(send_request(&mut requests, 4, 31, 31, true, false).1.is_err());
    let mut actions = vec![(31, "perform".into()), (34, "cancel".into()), (31, "accept true".into())];
    let removed = forget_player(31, &mut actions, &mut requests);
    assert_eq!(removed.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(actions, [(34, "cancel".into())]);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].id, 3);
}

/// TradeManager.onLogoff: their requests go (sent ones cancelled, received ones declined) and a trade is cancelled.
pub fn logged_out(host: &mut dyn ServerHost, player: u128) {
    let gone = forget_player(player, &mut ACTIONS.lock().unwrap(), &mut REQUESTS.lock().unwrap());
    for r in gone {
        if r.sender == player {
            cancelled(host, &r, false);
        } else {
            let rn = name(&*host, r.receiver);
            notify(host, r.sender, true, "cobblemon.trade.decline.sender", vec![aqua(&rn)]);
        }
    }
    cancel(host, player);
}

/// `/testtrade [properties]`: a trade with a stand-in who offers a Pokémon made from `properties` (default a
/// level 30 Shelmet) and accepts whatever is offered.
pub fn run_command(host: &mut dyn ServerHost, source: &mod_api::CommandSource, props: Option<&str>) -> Text {
    if props == Some("selftest") {
        return Text::literal(match selftest().and_then(|()| crate::pasture::selftest()) { Ok(()) => "trade and pasture selftest passed".into(), Err(e) => format!("selftest FAILED: {e}") });
    }
    let mod_api::CommandSource::Player { player, .. } = source else { return Text::literal("A player must run this.") };
    let me = player.uuid();
    if busy(me) {
        return Text::translate("cobblemon.ui.interact.unavailable", vec![]);
    }
    if party::load(host, me).is_empty() {
        return Text::translate("cobblemon.trade.error.insufficient_pokemon.self", vec![]);
    }
    let Some(mut p) = party::parse_properties(props.unwrap_or("shelmet level=30")) else { return Text::literal("Unknown Pokémon.") };
    p.ot = uuid_string(DUMMY);
    p.ot_name = name(&*host, DUMMY);
    let names = [name(&*host, me), name(&*host, DUMMY)];
    start(host, Trade { p: [me, DUMMY], names, offer: [None, None], accepted: [false; 2], dummy: Some(vec![p]) });
    Text::literal("Trade started with a stand-in partner.")
}

/// The request rules, friendship/OT handling and trade evolutions; `/testtrade selftest` runs it in game.
pub fn selftest() -> Result<(), String> {
    macro_rules! check {
        ($c:expr) => { if !$c { return Err(format!("failed: {}", stringify!($c))); } };
    }
    macro_rules! check_eq {
        ($a:expr, $b:expr) => {{ let (a, b) = ($a, $b); if a != b { return Err(format!("{} = {a:?}, not {b:?}", stringify!($a))); } }};
    }

    let mon = |s: &str, ot: &str| -> Pokemon {
        let mut p = party::parse_properties(s).unwrap();
        p.ot = ot.into();
        p
    };

    {
        let mut r = vec![];
        let (old, ok) = send_request(&mut r, 1, 10, 20, true, false);
        check!(old.is_none() && ok.is_ok());
        check_eq!(send_request(&mut r, 2, 10, 20, true, false).1, Err("cobblemon.trade.error.duplicate"));
        check_eq!(send_request(&mut r, 3, 20, 10, true, false).1, Err("cobblemon.trade.error.pending"));
        check_eq!(send_request(&mut r, 4, 30, 10, false, false).1, Err("cobblemon.ui.interact.failed"));
        check_eq!(send_request(&mut r, 5, 30, 10, true, true).1, Err("cobblemon.ui.interact.unavailable"));
        // A new request to someone else replaces the old one.
        let (old, ok) = send_request(&mut r, 6, 10, 30, true, false);
        check_eq!(old.map(|o| o.id), Some(1));
        check_eq!(ok.map(|o| o.id), Ok(6));
        check_eq!(r.len(), 1);
    }

    {
        let (alice, bob) = ("a", "b");
        let mut a = mon("onix level=30", alice);
        let mut b = mon("karrablast level=30", bob);
        a.friendship = 200;
        b.friendship = 180;
        swap_friendship(&mut a, alice, &mut b, bob);
        // Away from their OTs: base friendship, the old value cached, OT unchanged.
        check_eq!((a.friendship, a.ot_friendship, a.ot.as_str()), (crate::evolution::base_friendship("onix"), Some(200), alice));
        check_eq!((b.friendship, b.ot_friendship), (crate::evolution::base_friendship("karrablast"), Some(180)));
        // Traded back: the cached friendship returns and the cache clears.
        a.friendship = 90;
        swap_friendship(&mut b, alice, &mut a, bob);
        check_eq!((a.friendship, a.ot_friendship), (200, None));
        check_eq!((b.friendship, b.ot_friendship), (180, None));
        // A Pokémon nobody here trained: always base.
        let mut c = mon("pidgey", "z");
        let mut d = mon("rattata", "y");
        c.friendship = 255;
        swap_friendship(&mut c, alice, &mut d, bob);
        check_eq!((c.friendship, c.ot_friendship), (crate::evolution::base_friendship("pidgey"), None));
    }

    {
        let karrablast = mon("karrablast level=30", "a");
        let shelmet = mon("shelmet level=30", "b");
        let Some(e) = crate::evolution::trade_evolution(None, 0, &karrablast, &shelmet) else { return Err("no karrablast trade evolution".into()) };
        check_eq!(crate::evolution::result(e), Some("escavalier"));
        check!(crate::evolution::trade_evolution(None, 0, &karrablast, &mon("pidgey", "b")).is_none());
        let mut onix = mon("onix level=30", "a");
        check!(crate::evolution::trade_evolution(None, 0, &onix, &shelmet).is_none());
        onix.held_item = "cobblemon:metal_coat".into();
        check!(crate::evolution::trade_evolution(None, 0, &onix, &shelmet).is_some());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn selftest_passes() {
    selftest().unwrap();
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("trade::REQUESTS", REQUESTS.lock().map_or(0, |g| g.len())));
    out.push(("trade::TRADES", TRADES.lock().map_or(0, |g| g.len())));
    out.push(("trade::ACTIONS", ACTIONS.lock().map_or(0, |g| g.len())));
}
