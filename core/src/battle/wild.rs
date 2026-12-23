//! Wild battles (BattleBuilder.pve + PokemonBattle): the player's healthy party Pokémon (the sent-out one, else the
//! selected one, leading) against the wild Pokémon they pressed the send key at. The wild side picks random moves
//! (RandomBattleAI). The wild mob's AI is frozen for the fight; HP, PP and experience go back to the party at the
//! end. The client learns the state through `STATE` (JSON, with the battle log for BattleMessagePane) and answers
//! through `ACTION` ("start <slot> [entity id]", "move <n>", "switch <n>", "run", "capture"). A Poké Ball thrown at
//! the wild Pokémon mid-battle goes through `capture_hit`/`capture_done`.
use std::sync::Mutex;

use mod_api::{IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Text};
use serde_json::{json, Value};

use super::debug::AutoPlayer;
use super::protocol::{parse_chunk, Hp, Msg};
use super::BattleId;
use crate::party::{self, sendout, Pokemon};

pub const ACTION: &str = "cobblemon:battle_action";
pub const STATE: &str = "cobblemon:battle_state";
/// PokemonBattle.checkFlee's defaultFleeDistance.
#[allow(non_snake_case)]
fn FLEE_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.defaultFleeDistance
}
/// How far the targeted wild Pokémon may be when the battle starts.
#[allow(non_snake_case)]
fn START_DISTANCE() -> f64 {
    let c = crate::config::get();
    c.battleWildMaxDistance
}
/// Cobblemon config battleSpectateMaxDistance: how far the send-out key looks for a target.
const TRACE_DISTANCE: f64 = 64.0;
/// BattleEndPacket closes BattleGUI at once (CobblemonClient.endBattle); a tick lets the last state reach it.
const CLOSE_TICKS: u32 = 1;
/// BattleMessagePane keeps this many lines.
const LOG_SIZE: usize = 100;

struct Battle {
    id: BattleId,
    player: u128,
    name: String,
    entity: u32,
    was_no_ai: bool,
    /// The initial positions of the player and of the wild Pokémon (EntityBackedBattleActor.initialPos).
    start: [f64; 3],
    wild_start: [f64; 3],
    /// The player's fighters, HP and PP kept current.
    team: Vec<Pokemon>,
    wild: Pokemon,
    /// The uuid of the player's Pokémon on the field.
    active: String,
    /// Team uuids that were on the field with the wild Pokémon alive at a turn (facedOpponents).
    faced: Vec<String>,
    ai: AutoPlayer,
    request: Value,
    must_choose: bool,
    force_switch: bool,
    wild_fainted: bool,
    /// The weather's id, for WeatherInstruction's end line.
    weather: String,
    timeline: crate::battle::extras::Timeline,
    /// A Poké Ball hit the wild Pokémon and is shaking (BattleCaptureAction): the player's choice waits for it.
    capturing: bool,
    /// The wild Pokémon was caught: the battle ends without win messages and the entity is capture.rs's.
    captured: bool,
    /// Only set after storage accepted the captured Pokémon.
    capture_xp: bool,
    /// PokemonBattle.turn, from Showdown's `|turn|` (the Timer and Quick Balls read it).
    turn: u32,
    /// Some(true) the player won, Some(false) lost or fled.
    over: Option<bool>,
    /// BattleMessagePane lines: {k: lang key, a: [{k}|{l}], c: color}.
    log: Vec<Value>,
    /// PokemonBattle.spectators (SpectateBattleHandler): players watching, sent the same state without choices.
    spectators: Vec<u128>,
}

enum Job {
    /// The selected party slot and the entity the client's crosshair picked (None: trace from the player's eyes).
    Start(u128, usize, Option<u32>),
    Action(u128, String),
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);
static BATTLES: Mutex<Vec<Battle>> = Mutex::new(vec![]);
/// Ended battles still showing: (player, ticks left).
static CLOSING: Mutex<Vec<(u128, u32)>> = Mutex::new(vec![]);

/// In a wild or a PvP battle (BattleRegistry.getBattleByParticipatingPlayer).
pub fn in_battle(player: u128) -> bool {
    BATTLES.lock().unwrap().iter().any(|b| b.player == player) || super::pvp::in_battle(player) || crate::npc::battle::in_battle(player)
}

/// PokemonBattle.stop (/stopbattle): ends the player's battle as a tie at the next tick. False when not battling.
pub fn stop(player: u128) -> bool {
    if crate::npc::battle::stop(player) { return true; }
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.player == player) else {
        drop(battles);
        return super::pvp::stop(player);
    };
    b.over = Some(false);
    true
}

/// The wild Pokémon entities in a battle now (PokemonEntity.isBattling, synced by render::server_tick).
pub fn battle_entities() -> Vec<u32> { BATTLES.lock().unwrap().iter().map(|b| b.entity).collect() }

/// Each battle's two sides as entities: the player's Pokémon out, and the wild one.
pub(crate) fn sides() -> Vec<(Vec<u32>, Vec<u32>)> {
    BATTLES.lock().unwrap().iter().map(|b| (out_entities(b.player), vec![b.entity])).collect()
}

pub(crate) fn out_entities(player: u128) -> Vec<u32> {
    crate::party::sendout::out_uuids(player).iter().filter_map(|u| crate::party::sendout::entity_of(player, u)).collect()
}

pub fn entity_in_battle(entity: u32) -> bool {
    BATTLES.lock().unwrap().iter().any(|b| b.entity == entity)
}

/// EmptyPokeBallEntity.onHitEntity on a battling Pokémon: None when `entity` is in no battle, else the refusal key
/// or the battle's copy of the wild Pokémon to roll on. The thrower's choice this turn becomes the capture (a forced
/// pass held back until the shakes end), announced in the battle log.
pub fn capture_hit(host: &mut dyn ServerHost, player: u128, entity: u32, ball: &str) -> Option<Result<Pokemon, &'static str>> {
    let mut battles = BATTLES.lock().unwrap();
    let b = battles.iter_mut().find(|b| b.entity == entity)?;
    if b.player != player {
        return Some(Err("capture.in_battle"));
    }
    if !b.must_choose || b.force_switch || b.capturing || b.over.is_some() {
        return Some(Err("capture.not_your_turn"));
    }
    b.must_choose = false;
    b.capturing = true;
    let args = vec![json!({ "l": b.name }), json!({ "k": format!("item.{}", ball.replace(':', ".")) }), mon_name(&b.wild)];
    log(b, line("capture.attempted_capture", args, Some("yellow")));
    send_state(host, b);
    Some(Ok(b.wild.clone()))
}

/// The shakes ended: a catch ends the battle (Showdown's `>capture`) and returns the wild Pokémon as it is in the
/// battle, for the party; a break-out sends the pass the throw stood for.
pub fn capture_done(host: &mut dyn ServerHost, entity: u32, caught: bool) -> Option<Pokemon> {
    let mut battles = BATTLES.lock().unwrap();
    let b = battles.iter_mut().find(|b| b.entity == entity && b.capturing)?;
    b.capturing = false;
    let n = mon_name(&b.wild);
    if caught {
        b.captured = true;
        super::protocol::skip_win_wait(b.id);
        super::send(b.id, vec![">capture p2a".into()]);
        log(b, line("capture.succeeded", vec![n], Some("green")));
    } else {
        super::send(b.id, vec![">p1 pass".into()]);
        log(b, line("capture.broke_free", vec![n], Some("red")));
    }
    send_state(host, b);
    caught.then(|| b.wild.clone())
}

/// For the Poké Ball catch modifiers (BattleModifier): the turn of the player's battle and their Pokémon on the field.
pub fn capture_info(player: u128) -> Option<(u32, Vec<Pokemon>)> {
    let battles = BATTLES.lock().unwrap();
    let b = battles.iter().find(|b| b.player == player)?;
    Some((b.turn, b.team.iter().filter(|m| m.uuid == b.active).cloned().collect()))
}

/// The battle's copies of this player's fighters (battle HP), for the bag's PartySelectGUI: the player's battle team in a wild or trainer battle (the bag's PartySelectGUI picks).
pub fn team(player: u128) -> Option<Vec<Pokemon>> {
    let wild = BATTLES.lock().unwrap().iter().find(|b| b.player == player).map(|b| b.team.clone());
    wild.or_else(|| crate::npc::battle::team(player))
}

/// PokemonSelectingItem.applyToBattlePokemon: the bag item (`input`, None when it would not work) on party Pokémon
/// `uuid` becomes this turn's choice (BagItemActionResponse). False, told in red, when it can't be used now.
pub fn use_item(host: &mut dyn ServerHost, player: u128, uuid: &str, item: &str, input: Option<String>) -> bool {
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.player == player) else {
        drop(battles);
        return crate::npc::battle::use_item(host, player, uuid, item, input);
    };
    let refusal = match &input {
        _ if !b.must_choose || b.force_switch || b.capturing || b.over.is_some() => "battle.bagitem.cannot",
        None => "battle.bagitem.invalid",
        Some(input) => {
            b.must_choose = false;
            bag_friendship(&mut b.team, uuid, item);
            super::send(b.id, vec![format!(">p1 useitem {uuid} item.{} {input}", item.replace(':', "."))]);
            send_state(host, b);
            return true;
        }
    };
    drop(battles);
    tell(host, player, tr(refusal, vec![]).with_style(super::ui::style(false, false, Some("red"))));
    false
}

/// getShowdownInput's incrementFriendship(1) for the X items, Dire Hit and Guard Spec, on the battle copy (whose
/// friendship goes back to the party at the end).
pub(crate) fn bag_friendship(team: &mut [Pokemon], uuid: &str, item: &str) {
    if crate::items::bag_raises_friendship(item) {
        if let Some(m) = team.iter_mut().find(|m| m.uuid == uuid) {
            m.friendship = (m.friendship + 1).min(255);
        }
    }
}

pub struct ActionHandler;

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text: String = String::from_utf8_lossy(&payload.0).chars().take(64).collect();
        let job = match text.strip_prefix("start ") {
            Some(rest) => {
                let mut w = rest.split(' ');
                let Some(Ok(slot)) = w.next().map(str::parse) else { return Ok(()) };
                let entity = match w.next().map(str::parse) {
                    Some(Ok(e)) => Some(e),
                    Some(Err(_)) => return Ok(()),
                    None => None,
                };
                Job::Start(player.uuid(), slot, entity)
            }
            None => Job::Action(player.uuid(), text),
        };
        JOBS.lock().unwrap().push(job);
        Ok(())
    }
}

pub(super) fn tell(host: &mut dyn ServerHost, player: u128, t: Text) {
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t);
    }
}

pub(super) fn tr(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.{key}"), args)
}

/// A BattleMessagePane line: `cobblemon.<key>` with arguments made by `lang`/`lit`.
pub(super) fn line(key: &str, args: Vec<Value>, color: Option<&str>) -> Value {
    json!({ "k": format!("cobblemon.{key}"), "a": args, "c": color })
}

pub(super) fn lang(key: &str) -> Value {
    json!({ "k": format!("cobblemon.{key}") })
}

pub(super) fn mon_name(p: &Pokemon) -> Value {
    lang(&format!("species.{}.name", p.species))
}

/// Add only a public actor slot, never the UUID or a stable player identifier.
/// A text argument keeps its side even after switches and with duplicate species.
pub(crate) fn log_actor(mut arg: Value, ident: &str) -> Value {
    if matches!(ident.get(..2), Some("p1" | "p2" | "p3" | "p4")) && crate::config::get().battleExtras {
        arg["actorSlot"] = json!(&ident[..2]);
    }
    arg
}

fn log(b: &mut Battle, v: Value) {
    b.log.push(v);
    let extra = b.log.len().saturating_sub(LOG_SIZE);
    b.log.drain(..extra);
}

/// SpectateBattleHandler.spectateBattle on a wild battle: `player` watches the one `target` fights. False when
/// `target` fights no wild battle.
pub(crate) fn spectate(host: &mut dyn ServerHost, player: u128, target: u128) -> bool {
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.player == target) else { return false };
    b.spectators.push(player);
    cancel_close(player);
    // BattleInitializePacket(battle, null) and BattleMessagePacket(chatLog): the whole state with the log so far.
    send_state(host, b);
    true
}

/// RemoveSpectatorHandler (and a spectator leaving): `player` stops watching any wild battle.
pub(crate) fn unspectate(player: u128) {
    for b in BATTLES.lock().unwrap().iter_mut() {
        b.spectators.retain(|s| *s != player);
    }
}

/// An ended battle's screen closes for `player` (a fighter or a spectator) after CLOSE_TICKS.
pub(crate) fn close_later(player: u128) {
    let mut closing = CLOSING.lock().unwrap();
    closing.retain(|c| c.0 != player);
    closing.push((player, CLOSE_TICKS));
}

/// A new battle screen opens for `player`: an older one still closing stays open.
pub(crate) fn cancel_close(player: u128) {
    CLOSING.lock().unwrap().retain(|c| c.0 != player);
}

/// Every server tick, with that tick's `super::poll()`.
pub fn tick(host: &mut dyn ServerHost, chunks: &[(BattleId, String)]) {
    super::effects::tick(host);
    crate::npc::battle::on_chunks(host, chunks);
    for job in std::mem::take(&mut *JOBS.lock().unwrap()) {
        match job {
            Job::Start(player, slot, entity) => start(host, player, slot, entity, false),
            Job::Action(player, text) if text.starts_with("odds ") => {
                let raw=&text[5..];
                let (id,compare)=raw.strip_suffix(" compare").map_or((raw,false),|id|(id,true));
                if let Ok(id) = id.parse() { field_preview(host, player, id,compare); }
            }
            Job::Action(player, text) => action(host, player, &text),
        }
    }
    let mut battles = std::mem::take(&mut *BATTLES.lock().unwrap());
    for (id, chunk) in chunks {
        if let Some(b) = battles.iter_mut().find(|b| b.id == *id) {
            for m in parse_chunk(chunk) {
                on_msg(host, b, m);
            }
        }
    }
    for b in &mut battles {
        b.spectators.retain(|s| host.player(*s).is_some());
        if b.over.is_none() && !b.captured && !still_on(host, b) {
            // PokemonBattle.checkFlee: the wild Pokémon is healed and the player told.
            flee(host, b);
        }
        let entities = vec![crate::party::sendout::entity_of(b.player, &b.active), Some(b.entity)];
        if b.over.is_none() && b.timeline.moved(entities) { send_state(host, b); }
    }
    let (done, mut running): (Vec<_>, Vec<_>) = battles.into_iter().partition(|b| b.over.is_some());
    BATTLES.lock().unwrap().append(&mut running);
    for b in done {
        finish(host, b);
    }
    let mut closing = std::mem::take(&mut *CLOSING.lock().unwrap());
    closing.retain_mut(|(player, t)| {
        *t = t.saturating_sub(1);
        if *t == 0 && !in_battle(*player) {
            send_to(host, *player, json!({ "active": false }));
        }
        *t > 0
    });
    CLOSING.lock().unwrap().append(&mut closing);
}

fn flee(host: &mut dyn ServerHost, b: &mut Battle) {
    b.over = Some(false);
    b.wild.heal();
    let text = tr("battle.flee", vec![]).with_style(super::ui::style(false, false, Some("yellow")));
    tell(host, b.player, text);
}

/// PokemonBattle.checkFlee: the player is online and within the flee distance of a wild Pokémon that still exists.
fn still_on(host: &mut dyn ServerHost, b: &Battle) -> bool {
    let Some(p) = host.player(b.player) else { return false };
    if b.wild_fainted {
        return true; // the fainting entity goes away on its own
    }
    let (Some(a), Some(c)) = (p.entity().position(&*host), host.entity(b.entity).and_then(|e| e.position(&*host))) else { return false };
    dist(a, c) <= FLEE_DISTANCE()
}

pub(super) fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// PartySendBinding's traceFirstEntityCollision: the first entity along the player's view, stopped by blocks.
pub(crate) fn traced(host: &dyn ServerHost, p: mod_api::EntityRef) -> Option<u32> {
    let (eye, dir, level) = (p.eye_position(host)?, p.view_vector(host)?, p.level(host)?);
    let block = p.pick(host, TRACE_DISTANCE)?;
    let to = if block.miss { std::array::from_fn(|i| eye[i] + dir[i] * TRACE_DISTANCE) } else { block.location };
    level.ray_trace_entities(host, eye, to, 0.0, Some(p))?.first().map(|h| h.entity.id())
}

/// The send key (PartySendBinding): at nothing it sends the selected slot out or back, at one's own sent-out
/// Pokémon it recalls it, at a wild Pokémon it starts a battle.
/// PokemonEntity.forceBattle (a fished Pokémon): a wild battle at any distance, led by the sent-out Pokémon or
/// the first healthy one.
pub(crate) fn force_battle(host: &mut dyn ServerHost, player: u128, entity: u32) {
    start(host, player, usize::MAX, Some(entity), true);
}

// Inventory is authoritative on the server. Only transmit unique ball identifiers to their owner.
fn available_balls(host:&dyn ServerHost,player:u128)->Value{
    let slots=host.player(player).and_then(|p|p.inventory_slots(host)).unwrap_or_default();
    let mut ids=Vec::new();
    for (i,stack) in slots{
        if !(i<36 || i==40) || stack.count()==0 {continue;}
        let name=stack.item().id(host);
        if let Some(ball)=name.strip_prefix("cobblemon:").filter(|id|crate::ball::BALLS.contains(id)){
            if !ids.iter().any(|b|b==ball){ids.push(ball.to_owned());}
        }
    }
    json!(ids)
}

fn field_preview(host: &mut dyn ServerHost, player: u128, id: u32, compare:bool) {
    use std::time::{Duration, Instant};
    static LAST: Mutex<Vec<(u128, Instant)>> = Mutex::new(Vec::new());
    if !crate::config::get().catchRateDisplay { return; }
    {
        let mut recent = LAST.lock().unwrap();
        recent.retain(|(_, t)| t.elapsed() < Duration::from_millis(400));
        if recent.iter().any(|(p, _)| *p == player) { return; }
        recent.push((player, Instant::now()));
    }
    let Some(p) = host.player(player) else { return };
    let Some(living) = host.living(p.entity()) else { return };
    let Some(stack) = living.hand_item(&*host, mod_api::Hand::Main) else { return };
    let key = stack.item().id(&*host);
    let Some(ball) = key.strip_prefix("cobblemon:").filter(|b| crate::ball::BALLS.contains(b)) else { return };
    if traced(host, p.entity()) != Some(id) || in_battle(player) || entity_in_battle(id) || crate::pasture::tethered(id) { return; }
    let Some(e) = host.entity(id) else { return };
    if e.tags(&*host).is_none_or(|tags| tags.iter().any(|t| t == sendout::OUT_TAG)) { return; }
    if let Some((prob,bonus,odds)) = crate::capture::field_estimate(host, player, id, ball,compare) {
        let stock=if compare {available_balls(&*host,player)}else{Value::Null};
        send_to(host, player, json!({"stock":stock,"fieldTarget": id, "ball":ball, "chance":prob,"bonus":bonus,"odds":odds}));
    }
}

fn start(host: &mut dyn ServerHost, player: u128, slot: usize, entity: Option<u32>, force: bool) {
    let Some(p) = host.player(player) else { return };
    let Some(entity) = entity.or_else(|| traced(&*host, p.entity())) else {
        return sendout::toggle(host, player, slot);
    };
    if let Some(uuid) = sendout::owner_of(player, entity) {
        return sendout::recall(host, player, &uuid);
    }
    // At a player: RequestPlayerInteractionsPacket (the player interaction wheel).
    if super::challenge::player_target(host, player, slot, entity) {
        return;
    }
    let name = p.name(&*host).unwrap_or_default();
    if in_battle(player) {
        return tell(host, player, tr("battle.error.in_battle", vec![Text::literal(name)]));
    }
    let Some(e) = host.entity(entity) else { return };
    if e.tags(&*host).is_some_and(|t| t.iter().any(|t| t == sendout::OUT_TAG)) {
        return; // someone's sent-out Pokémon: PvP is not here
    }
    let (Some(a), Some(c)) = (p.entity().position(&*host), e.position(&*host)) else { return };
    if (!force && dist(a, c) > START_DISTANCE()) || BATTLES.lock().unwrap().iter().any(|b| b.entity == entity) {
        return;
    }
    let Some(wild) = party::entity_pokemon(host, entity) else { return };
    // The lead: the sent-out Pokémon, else the selected slot, else the first healthy one.
    let mine = party::load(host, player);
    let out = sendout::out_uuids(player);
    let lead = mine
        .iter()
        .position(|m| m.hp > 0 && out.contains(&m.uuid))
        .or(Some(slot).filter(|&s| mine.get(s).is_some_and(|m| m.hp > 0)))
        .or_else(|| mine.iter().position(|m| m.hp > 0));
    let Some(lead) = lead else {
        return tell(host, player, tr("battle.error.no_pokemon", vec![]));
    };
    // BattleBuilder.pve / SwitchInstruction: a lead not out yet lands at getSendOutPosition, facing the wild one.
    if !out.contains(&mine[lead].uuid) {
        let at = send_out_spot(&*host, player, &mine[lead], a, c, Some(&wild), true);
        sendout::send_out_at(host, player, &mine[lead].uuid, at, Some(c));
    }
    let mut team = vec![mine[lead].clone()];
    team.extend(mine.iter().enumerate().filter(|&(i, m)| i != lead && m.hp > 0).map(|(_, m)| m.clone()));
    let Some(mob) = host.mob(e) else { return };
    let was_no_ai = mob.no_ai(&*host).unwrap_or(false);
    // NoAI is saved with the mob; after a server stop mid-battle ai::set_up clears it when the brain is rebuilt.
    mob.set_no_ai(host, true);
    let battlers: Vec<_> = team.iter().map(Pokemon::to_battle).collect();
    let id = super::start_battle(&name, &battlers, "wild", &[wild.to_battle()]);
    crate::pokedex::encounter(host, player, &wild);
    let b = Battle {
        id,
        player,
        name,
        entity,
        was_no_ai,
        start: a,
        wild_start: c,
        active: team[0].uuid.clone(),
        team,
        wild,
        faced: vec![],
        ai: AutoPlayer::default(),
        request: Value::Null,
        must_choose: false,
        force_switch: false,
        wild_fainted: false,
        weather: String::new(), timeline: Default::default(),
        capturing: false,
        captured: false,
        capture_xp: false,
        turn: 0,
        over: None,
        log: vec![],
        spectators: vec![],
    };
    CLOSING.lock().unwrap().retain(|c| c.0 != player);
    send_state(host, &b);
    BATTLES.lock().unwrap().push(b);
    // InitializeInstruction: the wild Pokémon's form battleTheme (no species data sets one: Species' default PVW).
    super::music::start(host, player, super::music::PVW);
}

/// The wild battles for MoLang (battle/script.rs).
pub(crate) fn views() -> Vec<super::script::View> {
    use super::script::{format_string, ActorView, Kind, View, Who, DEFAULT_RULES};
    BATTLES.lock().unwrap().iter().map(|b| View {
        id: b.id,
        kind: Kind::Pvw,
        format: format_string(super::pvp::Kind::Singles, &DEFAULT_RULES, -1),
        actors: vec![
            ActorView { who: Who::Player(b.player), team: b.team.clone(), faced: b.faced.clone() },
            // The wild Pokémon faced whoever stood in front of it.
            ActorView { who: Who::Wild(b.entity), team: vec![b.wild.clone()], faced: if b.faced.is_empty() { vec![] } else { vec![b.wild.uuid.clone()] } },
        ],
    }).collect()
}

/// A script changed a battle copy.
pub(crate) fn set_mon(id: BattleId, m: &Pokemon) -> bool {
    let mut all = BATTLES.lock().unwrap();
    let Some(b) = all.iter_mut().find(|b| b.id == id) else { return false };
    if b.wild.uuid == m.uuid {
        b.wild = m.clone();
    } else if let Some(t) = b.team.iter_mut().find(|t| t.uuid == m.uuid) {
        *t = m.clone();
    }
    true
}

/// PokemonBattle.stop from a script.
pub(crate) fn stop_id(id: BattleId) -> bool {
    BATTLES.lock().unwrap().iter_mut().find(|b| b.id == id).map(|b| b.over = Some(false)).is_some()
}

fn action(host: &mut dyn ServerHost, player: u128, text: &str) {
    if crate::npc::battle::action(host, player, text) { return; }
    if !BATTLES.lock().unwrap().iter().any(|b| b.player == player) {
        return super::pvp::action(host, player, text);
    }
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.player == player) else { return };
    // BattleGeneralActionSelection: Capture and Run minimise the GUI; PokemonBattle.checkFleeAttempt only explains.
    let cfg = crate::config::get();
    if text == "run" && cfg.battleExtras && cfg.battleInstantRun {
        // The same end as walking out of the flee distance, on the player's own turn.
        if b.must_choose && !b.capturing && b.over.is_none() && !b.wild_fainted {
            flee(host, b);
        }
        return;
    }
    if text == "run" || text == "capture" {
        drop(battles);
        let key = if text == "run" { "battle.run_prompt" } else { "battle.throw_pokeball_prompt" };
        return tell(host, player, tr(key, vec![]));
    }
    let Some((verb, n, gimmick)) = crate::battle::gimmick::parse(text) else { return };
    if !b.must_choose || n == 0 {
        return;
    }
    match verb {
        "move" if !b.force_switch => {
            let moves = &b.request["active"][0]["moves"];
            if n > moves.as_array().map_or(0, Vec::len) || moves[n - 1]["disabled"] == true {
                return;
            }
        }
        // Showdown's switch index is the 1-based place in the request's side.pokemon.
        "switch" => {
            let mon = &b.request["side"]["pokemon"][n - 1];
            if !mon.is_object() || mon["active"] == true || mon["condition"].as_str().is_some_and(|c| c.ends_with("fnt")) {
                return;
            }
        }
        _ => return,
    }
    b.must_choose = false;
    super::send(b.id, vec![format!(">p1 {verb} {n}{gimmick}")]);
    send_state(host, b);
}

/// The Pokémon a protocol ident (`p1a: <uuid>`, `p1: <uuid>`) names.
fn mon<'a>(b: &'a mut Battle, ident: &str) -> Option<&'a mut Pokemon> {
    let uuid = ident.split_once(": ").map_or("", |(_, u)| u);
    if b.wild.uuid == uuid {
        return Some(&mut b.wild);
    }
    b.team.iter_mut().find(|m| m.uuid == uuid)
}

fn name_of(b: &mut Battle, ident: &str) -> Value {
    mon(b, ident).map_or(json!({ "l": ident }), |m| log_actor(mon_name(m), ident))
}

fn on_msg(host: &mut dyn ServerHost, b: &mut Battle, m: Msg) {
    if let Some(choice) = b.ai.on_msg(&m).filter(|c| c.starts_with(">p2")) {
        super::send(b.id, vec![choice]);
    }
    match m {
        Msg::Switch { ident, hp, .. } => {
            b.timeline.arrive(&ident);
            if ident.starts_with("p1") {
                let uuid = ident.split_once(": ").map_or("", |(_, u)| u).to_owned();
                let old = b.team.iter().find(|m| m.uuid == b.active && m.hp > 0 && m.uuid != uuid).map(|m| log_actor(mon_name(m), &ident));
                if let Some(old) = old {
                    log(b, line("battle.withdraw.self", vec![old], None));
                }
                if b.active != uuid {
                    let face = host.entity(b.entity).and_then(|e| e.position(&*host)).unwrap_or(b.wild_start);
                    let at = b.team.iter().find(|m| m.uuid == uuid).map(|m| (send_out_spot(&*host, b.player, m, b.start, b.wild_start, Some(&b.wild), true), face));
                    swap_out(host, b.player, &b.active, &uuid, at, None);
                }
                b.active = uuid;
                let n = name_of(b, &ident);
                log(b, line("battle.switch.self", vec![n], None));
            }
            if let (Some(m), Some(hp)) = (mon(b, &ident), hp) {
                m.set_hp(&hp);
            }
            send_state(host, b);
        }
        // DamageInstruction / HealInstruction: the HP, and the line its source says.
        Msg::Damage { ident, hp, from } => {
            let at = entity_at(b, &ident);
            damage_effects(host, at, hp.as_ref(), from.as_deref());
            hp_change(host, b, false, &ident, hp, from)
        }
        Msg::Heal { ident, hp, from } => hp_change(host, b, true, &ident, hp, from),
        Msg::Move { user, mv, target, from } => {
            b.timeline.reveal_move(&user, &mv);
            let id: String = mv.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
            if user.starts_with("p1") { if let Some(m) = mon(b, &user) { crate::evolution::on_use_move(m, &id); } }
            let sp = mon(b, &user).map(|m| m.species.clone()).unwrap_or_default();
            let spread = super::protocol::spread_idents(from.as_deref(), |sid, slot| match (sid, slot) {
                ("p1", 0) => Some(b.active.as_str()),
                ("p2", 0) => Some(b.wild.uuid.as_str()),
                _ => None,
            });
            super::effects::on_move(host, b.id, &id, &sp, &user, &target, spread, |ident| entity_at(b, ident));
            let alive = mon(b, &target).is_some_and(|m| m.hp > 0);
            let lines = move_lines(&user, &mv, &target, alive, from.as_deref(), &mut |i| name_of(b, i));
            for v in lines {
                log(b, v);
            }
            send_state(host, b);
        }
        Msg::Faint(ident) => {
            b.timeline.depart(&ident);
            if ident.starts_with("p2") {
                b.wild_fainted = true;
                // FaintInstruction: the wild entity's health goes to 0, so it plays its faint pose and is gone.
                let living = host.entity(b.entity).and_then(|e| host.living(e));
                if let Some(l) = living {
                    l.set_health(host, 0.0);
                }
            } else {
                let uuid = ident.split_once(": ").map_or("", |(_, u)| u).to_owned();
                faint_entity(host, b.player, &uuid);
            }
            if let Some(m) = mon(b, &ident) {
                m.hp = 0;
                super::rewards::on_faint(m);
            }
            let n = name_of(b, &ident);
            log(b, line("battle.fainted", vec![n], Some("red")));
            send_state(host, b);
        }
        // PokemonBattle.turn: each active Pokémon faces the opposing active ones.
        Msg::Turn(t) => {
            b.timeline.turn = t;
            b.turn = t.clone();
            let alive = b.team.iter().any(|m| m.uuid == b.active && m.hp > 0);
            if alive && b.wild.hp > 0 && !b.faced.contains(&b.active) {
                b.faced.push(b.active.clone());
            }
            log(b, line("battle.turn", vec![json!({ "l": t.to_string() })], Some("aqua")));
            send_state(host, b);
        }
        Msg::Win(w) => b.over = Some(w == b.name),
        Msg::Tie => b.over = Some(false),
        Msg::Request { side, json } if side == "p1" => {
            b.force_switch = json["forceSwitch"].is_array();
            b.must_choose = json["wait"] != true && (json["active"].is_array() || b.force_switch);
            b.request = json;
            send_state(host, b);
        }
        Msg::Error { side: Some(s), text } if s == "p1" => {
            eprintln!("[cobblemon] battle {}: {text}", b.id);
            b.must_choose = text.starts_with("[Invalid choice]") || b.must_choose;
            send_state(host, b);
        }
        Msg::Other(l) => {
            other(host, b, &l);
            send_state(host, b);
        }
        _ => {}
    }
}

/// The entity of the Pokémon `ident` names: the player's sent-out one, else the wild one.
fn entity_at(b: &Battle, ident: &str) -> Option<u32> {
    if ident.starts_with("p1") { crate::party::sendout::entity_of(b.player, uuid_part(ident)) } else { Some(b.entity) }
}

pub(crate) fn hp_delta(mon:&Pokemon,now:u32,ident:&str)->Option<Value>{
    if !crate::config::get().battleExtras || now==mon.hp {return None;}
    let change=(now as f64-mon.hp as f64)*100./mon.max_hp().max(1) as f64;
    let sign=if change>0.{"+"}else{"−"};
    let pct=if change.abs()<1. {"<1".to_owned()}else{format!("{:.0}",change.abs().min(100.))};
    Some(line("extra.hpchange",vec![log_actor(mon_name(mon),ident),json!({"l":format!("{sign}{pct}%")})],Some(if change>0.{"green"}else{"red"})))
}

fn hp_change(host: &mut dyn ServerHost, b: &mut Battle, heal: bool, ident: &str, hp: Option<Hp>, from: Option<String>) {
    if let (Some(x), Some(hp)) = (mon(b, ident), hp) {
        let change=hp_delta(x,hp.cur,ident);
        x.set_hp(&hp);
        if let Some(entry)=change {log(b,entry);}
    }
    b.timeline.hp_event(heal, ident, from.as_deref());
    let v = hp_line(heal, ident, from.as_deref(), &mut |i| name_of(b, i));
    for v in v {
        log(b, v);
    }
    send_state(host, b);
}

/// The minor `-` lines Cobblemon's interpreter writes to the battle log, and `pp_update`.
fn other(host: &mut dyn ServerHost, b: &mut Battle, l: &str) {
    let f: Vec<&str> = l.split('|').collect();
    b.timeline.event(&f);
    let arg = |i: usize| f.get(i).copied().unwrap_or("");
    match f[0] {
        // `|pp_update|p1: <uuid>|tackle: 34, growl: 40`
        "pp_update" if arg(1).starts_with("p1") => {
            if let Some(m) = mon(b, arg(1)) {
                for (id, pp) in arg(2).split(", ").filter_map(|s| s.split_once(": ")) {
                    if let (Some(slot), Ok(pp)) = (m.moves.iter_mut().find(|m| m.id.replace('_', "") == id), pp.parse()) {
                        slot.pp = pp;
                    }
                }
            }
            return;
        }
        // StatusInstruction / CureStatusInstruction: persistent statuses stay on the Pokémon after the battle.
        "-status" | "-curestatus" => {
            if let Some(m) = mon(b, arg(1)) {
                m.status = if f[0] == "-status" { arg(2).into() } else { String::new() };
            }
            line_effects(host, &f, entity_at(b, arg(1)));
            let mut weather = std::mem::take(&mut b.weather);
            let v = minor_lines(&f, &mut |i| name_of(b, i), &mut weather);
            b.weather = weather;
            for v in v {
                log(b, v);
            }
        }
        // BagItemInstruction: `|bagitem|<uuid>|item.cobblemon.potion|potion`
        "bagitem" => {
            let n = name_of(b, &format!("p1: {}", arg(1)));
            let owner = json!({ "l": b.name });
            return log(b, line("battle.bagitem.use", vec![owner, json!({ "k": arg(2) }), n], None));
        }
        _ => {
            if f[0] == "-activate" && arg(1).starts_with("p1") {
                if let Some(m) = mon(b, arg(1)) {
                    sketch(&f, m);
                }
            }
            if let Some(m) = mon(b, arg(1)) {
                take_item(&*host, &f, m, "wild");
            }
            let at = entity_at(b, arg(1));
            eat_sound(host, &f, at);
            line_effects(host, &f, at);
            let mut weather = std::mem::take(&mut b.weather);
            let v = minor_lines(&f, &mut |i| name_of(b, i), &mut weather);
            b.weather = weather;
            for v in v {
                log(b, v);
            }
        }
    }
}

/// What a minor line does to the Pokémon it names: SetHpInstruction sets its HP; HeldItemManager.handleEndInstruction
/// and a silent handleStartInstruction take the held item when this kind of battle (`kind` wild, npc or pvp) consumes it.
pub(crate) fn take_item(host: &dyn ServerHost, f: &[&str], m: &mut Pokemon, kind: &str) {
    if f[0] == "-sethp" {
        if let Some(hp) = crate::battle::protocol::parse_hp(f.get(2).copied().unwrap_or("")) {
            m.set_hp(&hp);
        }
        return;
    }
    let take = f[0] == "-enditem" || (f[0] == "-item" && opt(f, "silent").is_some());
    if take && !m.held_item.is_empty() && crate::items::consumed_in_battle(host, &m.held_item, kind) {
        m.held_item.clear();
        m.held_item_nbt.clear();
    }
}

/// DamageInstruction: a status's damage plays its action effect; a Pokémon left standing plays `recoil`.
pub(crate) fn damage_effects(host: &mut dyn ServerHost, entity: Option<u32>, hp: Option<&Hp>, from: Option<&str>) {
    let Some(id) = entity else { return };
    // DamageInstruction: damage with an effect plays the status's effect, else damage_<effect>, else generic_damage.
    if let Some(code) = from.and_then(|f| f.strip_prefix("[from] ")).map(|f| f.split('|').next().unwrap_or("")) {
        let e = effect_id(code);
        // PoisonStatus: Showdown says psn for toxic damage too, so the Pokémon's own status decides.
        let st = if e == "psn" && hp.is_some_and(|h| h.status == "tox") { Some("poisonbadly") } else { status_effect(&e) };
        let _ = st.is_some_and(|s| super::effects::play_effect(host, s, id))
            || super::effects::play_effect(host, &format!("damage_{e}"), id)
            || super::effects::play_effect(host, "generic_damage", id);
    }
    if hp.is_some_and(|h| h.cur > 0) {
        crate::render::play_animation(host, id, &["recoil"]);
    }
}

/// The action effects of CantInstruction (the status's), ActivateInstruction (the status's, else activate_<id>),
/// StartInstruction (start_<id>) and BoostInstruction (misc/boost.json or unboost.json), at the Pokémon's entity.
pub(crate) fn line_effects(host: &mut dyn ServerHost, f: &[&str], entity: Option<u32>) {
    let Some(id) = entity else { return };
    let e = effect_id(f.get(2).copied().unwrap_or(""));
    let mut play = |name: &str| super::effects::play_effect(host, name, id);
    let _ = match f[0] {
        "cant" => status_effect(&e).is_some_and(&mut play),
        "-activate" => status_effect(&e).is_some_and(&mut play) || play(&format!("activate_{e}")),
        "-start" => play(&format!("start_{e}")),
        "-boost" => play("boost"),
        "-unboost" => play("unboost"),
        _ => false,
    };
}

/// A Showdown effect's id: `item: Life Orb` â†’ lifeorb, `move: Protect` â†’ protect, `psn` â†’ psn.
fn effect_id(s: &str) -> String {
    let s = s.split_once(": ").map_or(s, |(_, n)| n);
    s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase()
}

/// Statuses.getStatus(showdownName)'s action effect: the persistent ones, confusion and attract.
fn status_effect(id: &str) -> Option<&'static str> {
    status_name(id).or(match id {
        "confusion" => Some("confused"),
        "attract" => Some("attract"),
        _ => None,
    })
}

/// EndItemInstruction: an `[eat]` end plays the berry eat sound at the Pokémon's entity.
pub(crate) fn eat_sound(host: &mut dyn ServerHost, f: &[&str], entity: Option<u32>) {
    if f[0] == "-enditem" && opt(f, "eat").is_some() {
        if let Some(e) = entity.and_then(|id| host.entity(id)) {
            e.play_sound(host, "cobblemon:item.berry.eat", 1.0, 1.0);
        }
    }
}

/// `p1a: <uuid>` â†’ `<uuid>`.
pub(crate) fn uuid_part(ident: &str) -> &str {
    ident.split_once(": ").map_or("", |(_, u)| u.trim())
}

/// A Showdown effect (`move: Stealth Rock`, `item: Leftovers`, `brn`): (kind, id, typeless data). The id is the
/// lowercase letters and digits after a move:/ability:/item: prefix; other prefixes (bagitem:) stay in the id.
pub fn effect(raw: &str) -> (&str, String, String) {
    let raw = raw.trim();
    let (kind, data) = ["move", "ability", "item"]
        .iter()
        .find_map(|k| raw.strip_prefix(k).and_then(|r| r.strip_prefix(':')).map(|d| (*k, d.trim())))
        .unwrap_or(("", raw));
    (kind, data.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase(), data.to_owned())
}

/// `[name] value` among a line's optional arguments (`[from] item: Leftovers`, `[of] p2a: <uuid>`, `[silent]`).
pub(crate) fn opt<'a>(f: &[&'a str], name: &str) -> Option<&'a str> {
    let tag = format!("[{name}]");
    f.iter().find_map(|x| x.trim().strip_prefix(tag.as_str())).map(str::trim)
}

/// Statuses' name for a Showdown status (its lang keys: status.<name>.apply / .cure / .is / .hurt).
fn status_name(s: &str) -> Option<&'static str> {
    Some(match s {
        "psn" => "poison",
        "tox" => "poisonbadly",
        "par" => "paralysis",
        "slp" => "sleep",
        "frz" => "frozen",
        "brn" => "burn",
        _ => return None,
    })
}

fn red(v: Value) -> Value {
    let mut v = v;
    v["c"] = json!("red");
    v
}

/// ShowdownInterpreter.broadcastOptionalAbility / broadcastAbility: the yellow "<Pokémon>'s <Ability> activated!"
/// pop-up line said before an instruction's own line when its effect is an ability. `f` is the line split on '|'
/// (`move`, `-damage` and `-heal` included); which Pokémon is named follows each Kotlin instruction.
pub(crate) fn ability_popup(f: &[&str], name: &mut dyn FnMut(&str) -> Value) -> Option<Value> {
    let arg = |i: usize| f.get(i).copied().unwrap_or("");
    let from = opt(f, "from");
    let (raw, who) = match *f.first()? {
        // AbilityInstruction.broadcastAbility: the optional effect, else the ability, whatever its kind.
        "-ability" => (from.unwrap_or(arg(2)), Some(arg(1))),
        "-activate" | "-prepare" => (arg(2), Some(arg(1))),
        "-weather" | "-item" | "-fieldstart" | "-damage" => (from?, opt(f, "of")),
        "-status" => (from?, opt(f, "of").or(Some(arg(1)))),
        "move" | "-transform" | "-formechange" | "detailschange" | "-heal" | "-curestatus" => (from?, Some(arg(1))),
        _ => return None,
    };
    let (kind, _, data) = effect(raw);
    let who = who.filter(|w| w.len() >= 2)?;
    if raw.trim().is_empty() || (kind != "ability" && f[0] != "-ability") {
        return None;
    }
    Some(line("battle.ability.generic", vec![name(who), json!({ "l": data })], Some("yellow")))
}

/// ActivateInstruction's Sketch: a Pokémon that knows Sketch keeps the sketched move in its place for good
/// (Pokemon.exchangeMove: PP ratio kept, Sketch goes to the bench). `f` is the `-activate` line split on '|'.
pub(crate) fn sketch(f: &[&str], m: &mut Pokemon) {
    let a: Vec<&str> = f.iter().copied().filter(|x| !x.trim_start().starts_with('[')).collect();
    if a.first() != Some(&"-activate") || a.get(2).map(|e| effect(e).1).as_deref() != Some("sketch") {
        return;
    }
    let new: String = a.get(3).copied().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let (Some(d), Some(i)) = (party::move_data(&new), m.moves.iter().position(|x| x.id == "sketch")) else { return };
    let ratio = m.moves[i].pp as f32 / m.moves[i].max_pp.max(1) as f32;
    let slot = crate::battle::team::MoveSlot { id: new.clone(), pp: (ratio * d.pp as f32) as u32, max_pp: d.pp };
    let gone = std::mem::replace(&mut m.moves[i], slot);
    m.benched.retain(|b| *b != new);
    if !m.benched.contains(&gone.id) {
        m.benched.push(gone.id);
    }
}

/// `minor_line` after its ability pop-up (broadcastOptionalAbility runs before the instruction's own line).
pub(crate) fn minor_lines(f: &[&str], name: &mut dyn FnMut(&str) -> Value, weather: &mut String) -> Vec<Value> {
    let mut out: Vec<Value> = ability_popup(f, name).into_iter().collect();
    out.extend(minor_line(f, name, weather));
    out
}

/// MoveInstruction's lines: the ability pop-up of a `[from] ability:` move, then Magic Bounce's line or "used".
/// `rest` holds the fields after the target (`[from] ability: Magic Bounce`).
/// MoveInstruction's line. `target` is the targeted ident; `target_alive` whether it still has HP.
pub(crate) fn move_lines(user: &str, mv: &str, target: &str, target_alive: bool, rest: Option<&str>, name: &mut dyn FnMut(&str) -> Value) -> Vec<Value> {
    let mut f = vec!["move", user, mv, target];
    f.extend(rest.map(|r| r.split('|').collect::<Vec<_>>()).unwrap_or_default());
    let mut out: Vec<Value> = ability_popup(&f, name).into_iter().collect();
    let id: String = mv.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let n = name(user);
    let uuid = |i: &str| i.split_once(": ").map_or(i, |(_, u)| u).to_owned();
    let on = id != "struggle" && opt(&f, "spread").is_none() && target.contains(": ") && uuid(target) != uuid(user) && target_alive;
    if opt(&f, "from").is_some_and(|e| effect(e).1 == "magicbounce") {
        out.push(line("battle.ability.magicbounce", vec![n, lang(&format!("move.{id}"))], None));
    } else if on {
        let t = name(target);
        out.push(line("battle.used_move_on", vec![n, lang(&format!("move.{id}")), t], None));
    } else {
        out.push(line("battle.used_move", vec![n, lang(&format!("move.{id}"))], None));
    }
    out
}

/// The battle lines Cobblemon's interpreter writes for minor `-` messages (Status, CureStatus, Weather, SideStart,
/// FieldStart, Start, End, Cant, Fail, Boost, SetBoost, ClearBoost, Prepare, SingleTurn, SingleMove, HitCount...).
/// `f` is the line split on '|', `name` turns an ident into a Pokémon name, `weather` keeps the battle's weather
/// (WeatherInstruction's end message names the old one). The side lines are written for side 1's view (pvp
/// rewrites them per viewer). The dispatch waits are kept by `protocol::pace`.
fn minor_line(f: &[&str], name: &mut dyn FnMut(&str) -> Value, weather: &mut String) -> Option<Value> {
    let arg = |i: usize| f.get(i).copied().unwrap_or("");
    let silent = opt(f, "silent").is_some();
    let from = opt(f, "from").map(effect);
    let of = opt(f, "of");
    let move_name = |m: &str| lang(&format!("move.{}", effect(m).1));
    let key = match *f.first()? {
        "-supereffective" => "battle.superEffective",
        "-resisted" => "battle.resisted",
        "-crit" => return Some(line("battle.crit", vec![], Some("yellow"))),
        "-miss" => return Some(line("battle.missed", vec![], Some("red"))),
        "-immune" => return Some(line("battle.immune", vec![name(arg(1))], Some("red"))),
        "-nothing" => "battle.nothing",
        "-clearallboost" => "battle.clearallboost",
        "-hitcount" => {
            let n: u32 = arg(2).parse().unwrap_or(1);
            return Some(if n == 1 { line("battle.hit_count_singular", vec![], None) } else { line("battle.hit_count", vec![json!({ "l": n.to_string() })], None) });
        }
        "-boost" | "-unboost" => {
            let stat = stat_name(arg(2));
            let size = match arg(3).parse().unwrap_or(1) {
                0 | 1 => "slight",
                2 => "sharp",
                _ => "severe",
            };
            let key = format!("battle.{}.{size}", &f[0][1..]);
            return Some(line(&key, vec![name(arg(1)), lang(&format!("stat.{stat}.name"))], None));
        }
        "-status" => {
            let s = status_name(arg(2))?;
            return Some(line(&format!("status.{s}.apply"), vec![name(arg(1))], None));
        }
        "-curestatus" => {
            let n = name(arg(1));
            return match from {
                Some(("ability", id, _)) => Some(line(&format!("battle.curestatus.{id}"), vec![n], None)),
                _ => {
                    // PoisonBadlyStatus's remove message is poison's.
                    let s = match status_name(arg(2))? {
                        "poisonbadly" => "poison",
                        s => s,
                    };
                    Some(line(&format!("status.{s}.cure"), vec![n], None))
                }
            };
        }
        "-weather" => {
            let id = effect(arg(1)).1;
            let key = if opt(f, "upkeep").is_some() {
                format!("battle.weather.{id}.upkeep")
            } else if id != "none" {
                *weather = id.clone();
                format!("battle.weather.{id}.start")
            } else if weather.is_empty() {
                return None;
            } else {
                format!("battle.weather.{}.end", std::mem::take(weather))
            };
            return Some(line(&key, vec![], None));
        }
        "-sidestart" | "-sideend" => {
            let who = if arg(1).as_bytes().get(1) == Some(&b'1') { "ally" } else { "opponent" };
            return Some(line(&format!("battle.{}.{who}.{}", &f[0][1..], effect(arg(2)).1), vec![], None));
        }
        "-fieldstart" => {
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKNOWN" }));
            return Some(line(&format!("battle.fieldstart.{}", effect(arg(1)).1), vec![src], None));
        }
        "-fieldend" => return Some(line(&format!("battle.fieldend.{}", effect(arg(1)).1), vec![], None)),
        "-start" if !silent => {
            let id = effect(arg(2)).1;
            let n = name(arg(1));
            if from.as_ref().is_some_and(|e| e.1 == "reflecttype") {
                if let Some(o) = of {
                    return Some(line("battle.start.reflecttype", vec![n, name(o)], None));
                }
            }
            let extra = json!({ "l": if arg(3).is_empty() { "UNKOWN".to_owned() } else { effect(arg(3)).2 } });
            return match id.as_str() {
                "perish3" => None,
                "perish2" | "perish1" | "perish0" | "stockpile1" | "stockpile2" | "stockpile3" => {
                    let (base, digit) = id.split_at(id.len() - 1);
                    Some(line(&format!("battle.start.{base}"), vec![n, json!({ "l": digit })], None))
                }
                "curse" => {
                    let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKNOWN" }));
                    Some(line("battle.start.curse", vec![src, n], None))
                }
                _ => Some(line(&format!("battle.start.{id}"), vec![n, extra], None)),
            };
        }
        "-end" if !silent => {
            let id = effect(arg(2)).1;
            let n = name(arg(1));
            return Some(if id == "yawn" { line("status.sleep.apply", vec![n], None) } else { line(&format!("battle.end.{id}"), vec![n], None) });
        }
        "cant" | "-cant" => {
            let id = effect(arg(2)).1;
            let n = name(arg(1));
            let mv = if arg(3).is_empty() { json!({ "l": format!("(Unrecognized: {})", arg(3)) }) } else { move_name(arg(3)) };
            return Some(match id.as_str() {
                "armortail" | "damp" | "dazzling" | "queenlymajesty" => line("battle.cant.generic", vec![n, mv], Some("red")),
                s @ ("par" | "slp" | "frz") => line(&format!("status.{}.is", status_name(s)?), vec![n], Some("red")),
                _ => line(&format!("battle.cant.{id}"), vec![n, mv], Some("red")),
            });
        }
        "-fail" => {
            let id = (!arg(2).is_empty() && !arg(2).starts_with('[')).then(|| effect(arg(2)).1);
            let n = name(arg(1));
            return Some(red(match id.as_deref() {
                None | Some("burnup" | "doubleshock" | "allyswitch") => line("battle.fail", vec![], None),
                Some("shedtail") => line("battle.fail.substitute", vec![n], None),
                Some("hyperspacefury" | "aurawheel") => line("battle.fail.darkvoid", vec![n], None),
                Some("corrosivegas") => line("battle.fail.healblock", vec![n], None),
                Some("dynamax") => line("battle.fail.grassknot", vec![n], None),
                Some("unboost") if !arg(3).is_empty() && !arg(3).starts_with('[') => {
                    let stat = lang(&format!("stat.{}.name", stat_name(arg(3))));
                    line("battle.fail.unboost.single", vec![n, stat], None)
                }
                Some(id) => line(&format!("battle.fail.{id}"), vec![n], None),
            }));
        }
        "-setboost" => return Some(line(&format!("battle.setboost.{}", from.map_or_else(|| effect(arg(3)).1, |e| e.1)), vec![name(arg(1))], None)),
        "-clearboost" => return Some(line("battle.clearboost", vec![name(arg(1))], None)),
        "-clearnegativeboost" => {
            let key = if opt(f, "zeffect").is_some() { "battle.clearallnegativeboost.zeffect" } else { "battle.clearallnegativeboost" };
            return Some(line(key, vec![name(arg(1))], None));
        }
        "-mustrecharge" => return Some(line("battle.recharge", vec![name(arg(1))], None)),
        "-prepare" => {
            let id = match effect(arg(2)).1.as_str() {
                "shadowforce" => "phantomforce".to_owned(),
                "solarblade" => "solarbeam".to_owned(),
                id => id.to_owned(),
            };
            return Some(line(&format!("battle.prepare.{id}"), vec![name(arg(1))], None));
        }
        "-singleturn" => {
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKOWN" }));
            return Some(line(&format!("battle.singleturn.{}", effect(arg(2)).1), vec![name(arg(1)), src], None));
        }
        "-singlemove" => return Some(line(&format!("battle.singlemove.{}", effect(arg(2)).1), vec![name(arg(1))], None)),
        "-transform" => return Some(line("battle.transform", vec![name(arg(1)), name(arg(2))], None)),
        "-block" => return Some(line(&format!("battle.block.{}", effect(arg(2)).1), vec![name(arg(1))], None)),
        "-center" => "battle.center",
        "-combine" => return Some(line("battle.combine", vec![], Some("yellow"))),
        "-copyboost" => return Some(line("battle.copyboost.generic", vec![name(arg(1)), name(arg(2))], None)),
        "-endability" => return Some(line("battle.endability", vec![name(arg(1))], None)),
        "-fieldactivate" => return Some(line(&format!("battle.fieldactivate.{}", effect(arg(1)).1), vec![], Some("red"))),
        "-invertboost" => return Some(line("battle.invertboost", vec![name(arg(1))], None)),
        "-mega" => return Some(line("battle.mega", vec![name(arg(1))], Some("yellow"))),
        "-swapboost" => {
            let n = name(arg(1));
            return Some(match from?.1.as_str() {
                id @ ("guardswap" | "powerswap" | "heartswap") => line(&format!("battle.swapboost.{id}"), vec![n], None),
                _ => line("battle.swapboost.generic", vec![n, name(arg(2))], None),
            });
        }
        "-terastallize" => {
            let ty = lang(&format!("type.{}", effect(arg(2)).1));
            return Some(line("battle.terastallize", vec![name(arg(1)), ty], Some("yellow")));
        }
        "-waiting" => return Some(line("battle.waiting", vec![name(arg(1)), name(arg(2))], Some("yellow"))),
        "-zbroken" => return Some(line("battle.zbroken", vec![name(arg(1))], Some("red"))),
        "-zpower" => return Some(line("battle.zpower", vec![name(arg(1))], Some("yellow"))),
        "-sethp" if !silent => return Some(line(&format!("battle.sethp.{}", from?.1), vec![], None)),
        // FormeChangeInstruction: details `Species-Form, L50...`.
        "-formechange" | "detailschange" => {
            let details = arg(2).split(',').next().unwrap_or("").to_lowercase();
            let species = details.split('-').next().unwrap_or("").to_owned();
            let form = details.rsplit('-').next().filter(|f| !f.trim().is_empty()).unwrap_or(&species).to_owned();
            let n = name(arg(1));
            let kind = if f[0] == "detailschange" { "permanent" } else { "temporary" };
            return match form.as_str() {
                "busted" | "hero" | "complete" => None,
                "school" | "wishiwashi" | "meteor" | "minior" => Some(line(&format!("battle.formechange.{form}"), vec![n], None)),
                _ if form == species => Some(line("battle.formechange.default.temporary.end", vec![n], None)),
                _ => Some(line(&format!("battle.formechange.default.{kind}"), vec![n, json!({ "l": form })], None)),
            };
        }
        // CobblemonHeldItemManager.handleStartInstruction's line. Item names are Showdown's (as in the heal lines).
        "-item" if !silent => {
            let (id, item) = (effect(arg(2)).1, json!({ "l": effect(arg(2)).2 }));
            let n = name(arg(1));
            let Some(e) = from else { return Some(line(&format!("battle.item.{id}"), vec![n, item], None)) };
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKNOWN" }));
            return Some(match e.1.as_str() {
                "magician" | "pickpocket" | "covet" | "thief" => line("battle.item.thief", vec![n, item, src], None),
                "pickup" | "recycle" => line("battle.item.recycle", vec![n, item], None),
                "switcheroo" | "trick" => line("battle.item.trick", vec![n, item], None),
                eid => line(&format!("battle.item.{eid}"), vec![n, item, src], None),
            });
        }
        // handleEndInstruction's line.
        "-enditem" if !silent => {
            let (id, item) = (effect(arg(2)).1, json!({ "l": effect(arg(2)).2 }));
            let n = name(arg(1));
            if opt(f, "eat").is_some() {
                return Some(line("battle.item.eat", vec![n, item], None));
            }
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKNOWN" }));
            return Some(match (from, id.as_str()) {
                (Some(e), _) => line(&format!("battle.enditem.{}", e.1), vec![n, item, src], None),
                (None, "boosterenergy" | "electricseed" | "grassyseed" | "mistyseed" | "psychicseed" | "roomservice" | "blunderpolicy" | "weaknesspolicy" | "absorbbulb") => {
                    line("battle.enditem.generic", vec![n, item], None)
                }
                (None, _) => line(&format!("battle.enditem.{id}"), vec![n], None),
            });
        }
        // AbilityInstruction: the lines said here; other abilities are told by the instruction that follows.
        "-ability" => {
            if arg(1).len() < 2 || arg(2).trim().is_empty() {
                return None;
            }
            let data = json!({ "l": effect(arg(2)).2 });
            let n = name(arg(1));
            let mut other = || of.map(&mut *name);
            return match from.as_ref().map(|e| e.1.as_str()) {
                Some("trace") => Some(line("battle.ability.trace", vec![n, other()?, data], None)),
                Some("receiver" | "powerofalchemy") => Some(line("battle.ability.receiver", vec![other()?, data], None)),
                Some("worryseed" | "entrainment" | "simplebeam" | "roleplay" | "doodle") => Some(line("battle.ability.replace", vec![n, data], None)),
                _ => match effect(arg(2)).1.as_str() {
                    id @ ("sturdy" | "unnerve" | "anticipation") => Some(line(&format!("battle.ability.{id}"), vec![n], None)),
                    "airlock" | "cloudnine" => Some(line("battle.ability.airlock", vec![], None)),
                    _ => None,
                },
            };
        }
        // ActivateInstruction.postActionEffect. Positions count arguments only (optional `[..]` ones skipped).
        "-activate" => {
            let a: Vec<&str> = f.iter().copied().filter(|x| !x.trim_start().starts_with('[')).collect();
            let pos = |i: usize| a.get(i).copied().unwrap_or("");
            if pos(1).len() < 2 || pos(2).trim().is_empty() {
                return None;
            }
            let id = effect(pos(2)).1;
            let n = name(pos(1));
            let extra = json!({ "l": if pos(3).trim().is_empty() { "UNKNOWN".to_owned() } else { effect(pos(3)).2 } });
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKNOWN" }));
            return match id.as_str() {
                "magnitude" => Some(line("battle.activate.magnitude", vec![json!({ "l": pos(3).trim().parse::<i32>().unwrap_or(1).to_string() })], None)),
                "spite" | "eeriespell" => Some(line("battle.activate.spite", vec![n, extra, json!({ "l": pos(4) })], None)),
                "toxicdebris" | "shedskin" | "iceface" | "owntempo" | "vitalspirit" => None,
                "destinybond" => Some(line("battle.activate.destinybond", vec![n], None)),
                "maxguard" | "protect" => Some(line("battle.activate.protect", vec![n], None)),
                "shadowforce" | "hyperspacefury" | "hyperspacehole" => Some(line("battle.activate.phantomforce", vec![n], None)),
                _ => {
                    let key = match opt(f, "msg") {
                        Some(v) => format!("battle.activate.{id}.{v}"),
                        None => format!("battle.activate.{id}"),
                    };
                    Some(line(&key, vec![n, src, extra], None))
                }
            };
        }
        _ => return None,
    };
    Some(line(key, vec![], None))
}

/// Stats.getStat's lang name for a Showdown stat id or the full name some abilities state ("Attack" from Hyper Cutter).
fn stat_name(s: &str) -> &'static str {
    match s.to_lowercase().as_str() {
        "hp" => "hp",
        "atk" | "attack" => "attack",
        "def" | "defense" | "defence" => "defence",
        "spa" | "special_attack" => "special_attack",
        "spd" | "special_defence" | "special_defense" => "special_defence",
        "spe" | "speed" => "speed",
        "evasion" => "evasion",
        _ => "accuracy",
    }
}

/// DamageInstruction / HealInstruction's line for `-damage` / `-heal` with its optional arguments (`rest`: the
/// fields after the HP, joined by '|'). None when nothing is said.
/// Preceded by the ability pop-up (DamageInstruction names the `[of]` Pokémon, HealInstruction the healed one).
pub(crate) fn hp_line(heal: bool, ident: &str, rest: Option<&str>, name: &mut dyn FnMut(&str) -> Value) -> Vec<Value> {
    let mut f = vec![if heal { "-heal" } else { "-damage" }, ident, ""];
    f.extend(rest.map(|r| r.split('|').collect::<Vec<_>>()).unwrap_or_default());
    let mut out: Vec<Value> = ability_popup(&f, name).into_iter().collect();
    out.extend(hp_line_one(heal, ident, rest, name));
    out
}

fn hp_line_one(heal: bool, ident: &str, rest: Option<&str>, name: &mut dyn FnMut(&str) -> Value) -> Option<Value> {
    let f: Vec<&str> = rest.map(|r| r.split('|').collect()).unwrap_or_default();
    let from = opt(&f, "from").map(effect);
    let of = opt(&f, "of");
    let n = name(ident);
    if heal {
        if opt(&f, "silent").is_some() {
            return None;
        }
        if opt(&f, "zeffect").is_some() {
            return Some(line("battle.heal.zeffect", vec![n], None));
        }
        if let Some(w) = opt(&f, "wisher") {
            return Some(line("battle.heal.wish", vec![json!({ "l": w })], None));
        }
        return Some(match from {
            Some(("item", id, data)) if matches!(id.as_str(), "leftovers" | "shellbell" | "blacksludge") => {
                line("battle.heal.leftovers", vec![n, json!({ "l": data })], None)
            }
            Some(("item", _, data)) => line("battle.heal.item", vec![n, json!({ "l": data })], None),
            Some((_, id, _)) if id == "drain" => line("battle.heal.drain", vec![name(of?)], None),
            Some((_, id, _)) => line(&format!("battle.heal.{id}"), vec![n], None),
            None => line("battle.heal.generic", vec![n], None),
        });
    }
    let (_, id, data) = from?;
    let v = match id.as_str() {
        "blacksludge" | "stickybarb" | "jabocaberry" | "rowapberry" => line("battle.damage.item", vec![n, json!({ "l": data })], None),
        "brn" | "psn" | "tox" => line(&format!("status.{}.hurt", status_name(&id)?), vec![n], None),
        "aftermath" | "innardsout" => line("battle.damage.generic", vec![n], None),
        "chloroblast" | "steelbeam" => line("battle.damage.mindblown", vec![n], None),
        "jumpkick" => line("battle.damage.highjumpkick", vec![n], None),
        _ => {
            let src = of.map(&mut *name).unwrap_or(json!({ "l": "UNKOWN" }));
            line(&format!("battle.damage.{id}"), vec![n, src], None)
        }
    };
    Some(red(v))
}

/// Finish restores HP, moves and friendship from the simulator. Apply level-ups
/// after that restore, never while those fields can still be overwritten.
pub(crate) fn defer_capture_xp(player: u128, entity: u32) -> bool {
    let mut battles = BATTLES.lock().unwrap();
    let Some(b) = battles.iter_mut().find(|b| b.captured && b.player == player && b.entity == entity) else {
        return false;
    };
    b.capture_xp = true;
    true
}

fn finish(host: &mut dyn ServerHost, mut b: Battle) {
    super::end_battle(b.id);
    let won = b.over == Some(true) && b.wild_fainted;
    let mut party = party::load(host, b.player);
    for m in &b.team {
        let Some(p) = party.iter_mut().find(|p| p.uuid == m.uuid) else { continue };
        p.hp = m.hp;
        p.status = m.status.clone();
        p.moves = m.moves.clone();
        p.benched = m.benched.clone();
        p.friendship = m.friendship;
        p.evolution_progress = m.evolution_progress.clone();
        if m.held_item.is_empty() {
            (p.held_item, p.held_item_nbt) = (String::new(), String::new());
        }
        if b.wild_fainted && m.hp > 0 && b.faced.contains(&m.uuid) { crate::evolution::on_defeat(p, &b.wild); }
    }
    let before = party.clone();
    // A catch and a faint may never both pay XP.
    if b.capture_xp {
        super::rewards::capture_xp(Some(&*host), b.player, &mut party, &b.wild, Some(&b.faced), &crate::config::get());
    } else if b.wild_fainted {
        let faced = |mine: &str, _: &str| b.faced.iter().any(|f| f == mine);
        super::rewards::award(Some(&*host), b.player, &mut party, &b.team, &[&b.wild], &faced, true, true);
    }
    b.timeline.earned(b.player, &before, &party);
    party::save(host, b.player, &party);
    crate::spawn::callbacks::battle_ended(host, b.player, &b.faced);
    if won || b.captured { crate::advancements::on_battle_won(host, b.player, &b.wild, b.captured); }
    if b.captured {
        // capture.rs takes the entity away.
    } else if let Some(e) = host.entity(b.entity) {
        if b.wild_fainted {
            party::drops::drop_for(host, b.entity, &b.wild);
            crate::spawn::callbacks::wild_fainted(host, b.entity, &b.wild);
            // Its health went to 0 at the faint (faint pose); a mob that could not take that is removed.
            let dying = host.living(e).and_then(|l| l.health(&*host)).is_some_and(|h| h <= 0.0);
            if !dying {
                e.discard(host);
            }
        } else if let Some(mob) = host.mob(e) {
            mob.set_no_ai(host, b.was_no_ai);
            party::entity_save(host, b.entity, &b.wild);
        }
    }
    let name = json!({ "l": b.name });
    match b.over {
        _ if b.captured => {}
        Some(true) => log(&mut b, line("battle.win", vec![name], None)),
        Some(false) if b.team.iter().all(|m| m.hp == 0) => log(&mut b, line("battle.lose", vec![name], None)),
        _ => {}
    }
    b.must_choose = false;
    send_state(host, &b);
    CLOSING.lock().unwrap().push((b.player, CLOSE_TICKS));
    for s in &b.spectators {
        close_later(*s);
    }
}

/// FaintInstruction on a player's Pokémon: Pokemon.currentHealth = 0 puts its entity's health to 0, so it plays
/// its faint pose and is gone (the 2.5 s faint wait is protocol::pace's); sendout drops it once it is removed.
pub(crate) fn faint_entity(host: &mut dyn ServerHost, player: u128, uuid: &str) {
    let living = sendout::entity_of(player, uuid).and_then(|id| host.entity(id)).and_then(|e| host.living(e));
    match living {
        Some(l) => { l.set_health(host, 0.0); }
        None => sendout::recall(host, player, uuid),
    }
}

/// SwitchInstruction for the player's side: the old Pokémon is recalled (with its beam) and the new one sent out
/// at `at` (its getSendOutPosition and the point it faces); with no spot it is thrown as the send key does.
/// `copy`: the level-adjusted battle copy to show instead of the party Pokémon.
pub(crate) fn swap_out(host: &mut dyn ServerHost, player: u128, old: &str, new: &str, at: Option<([f64; 3], [f64; 3])>, copy: Option<&Pokemon>) {
    let out = sendout::out_uuids(player);
    if out.iter().any(|u| u == old) {
        sendout::recall(host, player, old);
    }
    if !out.iter().any(|u| u == new) {
        match at {
            Some((pos, face)) => match copy {
                Some(c) => sendout::send_out_copy(host, player, c, pos, Some(face)),
                None => sendout::send_out_at(host, player, new, pos, Some(face)),
            },
            None => {
                if let Some(slot) = party::load(host, player).iter().position(|p| p.uuid == new) {
                    sendout::toggle(host, player, slot);
                }
            }
        }
    }
}

/// ActiveBattlePokemon.getSendOutPosition for the player's Pokémon `mine` in a singles battle: the player started at
/// `me`, the opposing actor at `foe`, whose active Pokémon is `foe_mon`.
pub(crate) fn send_out_spot(host: &dyn ServerHost, player: u128, mine: &Pokemon, me: [f64; 3], foe: [f64; 3], foe_mon: Option<&Pokemon>, pvw: bool) -> [f64; 3] {
    let spot = sendout::SendOutSpot { actor: me, foe, width: sendout::width(mine), foe_width: foe_mon.map(sendout::width), per_side: 1, letter: 'a', pvw };
    match host.player(player) {
        Some(p) => sendout::send_out_position(host, p.entity(), &spot),
        None => sendout::send_out_math(&spot).0,
    }
}

fn send_state(host: &mut dyn ServerHost, b: &Battle) {
    use super::pvp::{mon_view, requests_view, team_view, SIDE_1, SIDE_2};
    let active = b.team.iter().find(|m| m.uuid == b.active).unwrap_or(&b.team[0]);
    // The wild side shows a percentage (not isHpFlat) and no actor name (isPvW).
    let mut sides = json!([[mon_view(active, "p1a", &b.name, SIDE_1, true)], [mon_view(&b.wild, "p2a", "", SIDE_2, false)]]);
    if crate::config::get().battleExtras {
        sides[0][0]["entity"] = json!(crate::party::sendout::entity_of(b.player, &active.uuid));
        sides[1][0]["entity"] = json!(b.entity);
    }
    let requests = if b.must_choose { requests_view(&b.request, "p1") } else { vec![] };
    let mut state = json!({
        "active": true, "pvw": true, "teams": super::pvp::team_counts(&[("p1", &b.team)]), "spectating": false, "mustChoose": b.must_choose, "slots": 1, "actorsPerSide": 1,
        "sides": sides, "requests": requests, "team": team_view(&b.team, &b.request, &[b.active.clone()]), "extras": b.timeline.view(), "xp": b.timeline.xp(b.player), "log": b.log,
    });
    if b.must_choose && !b.force_switch && !b.capturing && b.over.is_none() && crate::config::get().catchRateDisplay {
        let (odds,bonus)=crate::capture::comparison(host,b.player,b.entity,&b.wild,b.turn,active);
        state["stock"]=available_balls(&*host,b.player);
        state["odds"]=json!(odds);
        state["bonus"]=bonus;
    }
    if b.spectators.is_empty() {
        send_to(host, b.player, state);
    } else {
        send_to(host, b.player, state.clone());
        send_spectators(host, &b.spectators, state);
    }
}

/// A fighter's state as their spectators see it (`spectating`, no choices, no team): BattleGUI's spectator view.
pub(crate) fn send_spectators(host: &mut dyn ServerHost, spectators: &[u128], mut state: Value) {
    if spectators.is_empty() {
        return;
    }
    sanitize_spectator(&mut state);
    for s in spectators {
        send_to(host, *s, state.clone());
    }
}

fn sanitize_spectator(state: &mut Value) {
    if let Some(data) = state.as_object_mut() {
        data.remove("odds");
        data.remove("bonus");
        data.remove("stock");
        data.remove("forcedPasses");
        data.remove("xp");
    }
    state["spectating"] = json!(true);
    state["mustChoose"] = json!(false);
    state["requests"] = json!([]);
    state["team"] = json!([]);
    // Only a Pokémon's own trainer sees its HP as numbers (isHpFlat); spectators read a ratio.
    for m in state["sides"].as_array_mut().into_iter().flatten().filter_map(Value::as_array_mut).flatten() {
        if m["flat"] == true {
            let ratio = m["hp"].as_f64().unwrap_or(0.0) / m["maxhp"].as_f64().unwrap_or(1.0).max(1.0);
            m["hp"] = json!(ratio);
            m["maxhp"] = json!(1);
            m["flat"] = json!(false);
        }
    }
}

#[test]
fn spectator_has_no_trainer_details() {
    let mut view = json!({
        "mustChoose":true, "requests":[{"moves":["growl"]}], "team":[{"preview":{"ability":"overgrow"}}],
        "odds":[0.5],"bonus":[1],"stock":["master_ball"], "forcedPasses":1, "extras":{"turn":3},
        "sides":[[{"flat":true,"hp":22,"maxhp":88}],[]]
    });
    sanitize_spectator(&mut view);
    assert_eq!(view["spectating"],true);
    assert_eq!(view["mustChoose"],false);
    assert_eq!(view["team"],json!([]));
    assert_eq!(view["requests"],json!([]));
    assert!(view.get("stock").is_none() && view.get("bonus").is_none() && view.get("odds").is_none() && view.get("forcedPasses").is_none());
    assert_eq!(view["sides"][0][0],json!({"flat":false,"hp":0.25,"maxhp":1}));
    assert_eq!(view["extras"]["turn"],3);
}

fn send_to(host: &mut dyn ServerHost, player: u128, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(STATE.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

#[cfg(test)]
#[test]
fn ability_and_activate_lines() {
    // Stats.getStat: ids and the full names Hyper Cutter / Big Pecks state
    assert_eq!((stat_name("atk"), stat_name("Attack"), stat_name("Defense"), stat_name("spe")), ("attack", "attack", "defence", "speed"));
    let mut name = |i: &str| json!({ "l": i });
    let mut w = String::new();
    let split = |l: &'static str| l.split('|').collect::<Vec<_>>();
    // Intimidate: the pop-up only (the boost line follows from its own message).
    let v = minor_lines(&split("-ability|p2a: x|Intimidate|boost"), &mut name, &mut w);
    assert_eq!(v, vec![line("battle.ability.generic", vec![json!({ "l": "p2a: x" }), json!({ "l": "Intimidate" })], Some("yellow"))]);
    // Sturdy: pop-up, then its own line.
    let v = minor_lines(&split("-ability|p1a: y|Sturdy"), &mut name, &mut w);
    assert_eq!(v[1]["k"], "cobblemon.battle.ability.sturdy");
    // A move's Protect: no pop-up, the protect line.
    let v = minor_lines(&split("-activate|p1a: y|move: Protect"), &mut name, &mut w);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0]["k"], "cobblemon.battle.activate.protect");
    // An ability activating: pop-up then its activate line with the [of] Pokémon as source.
    let v = minor_lines(&split("-activate|p2a: x|ability: Forewarn|Thunderbolt|[of] p1a: y"), &mut name, &mut w);
    assert_eq!(v[0]["k"], "cobblemon.battle.ability.generic");
    assert_eq!(v[1]["a"], json!([{ "l": "p2a: x" }, { "l": "p1a: y" }, { "l": "Thunderbolt" }]));
    // Drought's weather: the pop-up names the [of] Pokémon.
    let v = minor_lines(&split("-weather|SunnyDay|[from] ability: Drought|[of] p1a: y"), &mut name, &mut w);
    assert_eq!(v[0]["a"][1], json!({ "l": "Drought" }));
    assert_eq!(v[1]["k"], "cobblemon.battle.weather.sunnyday.start");
    // Rough Skin damage: pop-up for the [of] Pokémon before the damage line.
    let v = hp_line(false, "p1a: y", Some("[from] ability: Rough Skin|[of] p2a: x"), &mut name);
    assert_eq!(v[0]["a"][0], json!({ "l": "p2a: x" }));
    assert_eq!(v[1]["k"], "cobblemon.battle.damage.roughskin");
    // Sketch replaces itself for good.
    let mut m = Pokemon::new("smeargle", 5).unwrap();
    m.benched = vec![];
    m.moves = vec![crate::battle::team::MoveSlot { id: "sketch".into(), pp: 1, max_pp: 1 }];
    sketch(&split("-activate|p1a: y|move: Sketch|Tackle"), &mut m);
    assert_eq!(m.moves[0].id, "tackle");
    assert_eq!(m.benched, vec!["sketch".to_string()]);
}

#[cfg(test)]
#[test]
fn non_move_effects_resolve() {
    assert_eq!(effect_id("item: Life Orb"), "lifeorb");
    assert_eq!(effect_id("move: Protect"), "protect");
    assert_eq!(status_effect(&effect_id("slp")), Some("sleep"));
    assert_eq!(status_effect("confusion"), Some("confused"));
    let all = super::effects::names();
    for n in ["boost", "unboost", "sleep", "poisonbadly", "confused", "damage_leechseed", "activate_protect", "start_alphaboost", "generic_damage"] {
        assert!(all.contains(&n), "{n}");
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::wild::JOBS", JOBS.lock().map_or(0, |g| g.len())));
    out.push(("battle::wild::BATTLES", BATTLES.lock().map_or(0, |g| g.len())));
    out.push(("battle::wild::CLOSING", CLOSING.lock().map_or(0, |g| g.len())));
}
