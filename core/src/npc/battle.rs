//! NPC trainer battles (BattleBuilder.pvn, NPCBattleActor): the player's healthy party against the NPC's party,
//! on the same Showdown engine and BattleGUI as wild battles (battle/wild.rs's `STATE` and `ACTION` payloads).
//! The NPC decides with StrongBattleAI (battle/strong_ai.rs) at its class's skill.
//! The skill is the entity's (NPCEntity.skill) when set, else its class's. Singles, doubles or triples, as
//! start_battle's format asks (BattleFormat.fromFormatIdentifier).
use std::sync::Mutex;

use mod_api::{Compound, ServerHost, SpawnReason, Tag, Text};
use serde_json::{json, Value};

use super::molang::{self, new_struct, Obj, Val};
use crate::battle::pvp::{mon_view, requests_view, team_view, valid_choice, Kind, SIDE_1, SIDE_2};
use crate::battle::strong_ai::StrongAi;
use crate::battle::protocol::{parse_chunk, Msg};
use crate::battle::{self, BattleId};
use crate::party::{self, Pokemon};

/// How long the ended battle stays on screen before BattleGUI closes (wild.rs's CLOSE_TICKS).
const CLOSE_TICKS: u32 = 50;
/// NPCEntity.battleIds keeps an ended battle for three seconds.
const LINGER_TICKS: u32 = 60;
const LOG_SIZE: usize = 100;

struct Fight {
    id: BattleId,
    player: u128,
    name: String,
    npc: u32,
    npc_name: String,
    /// The player's and the NPC's initial positions (EntityBackedBattleActor.initialPos), for getSendOutPosition.
    start: [f64; 3],
    npc_start: [f64; 3],
    kind: Kind,
    /// BattleFormat.toString, for the battle struct's battle_type.
    format: String,
    team: Vec<Pokemon>,
    foe: Vec<Pokemon>,
    /// The uuid in each active slot ("" while empty), per side.
    active: Vec<String>,
    foe_active: Vec<String>,
    /// The NPC's sent-out Pokémon entity per slot (NPCBattleActor's sendOutWithAnimation).
    foe_entity: Vec<Option<u32>>,
    /// The NPC's balls in flight: (slot, ball, ticks flown, uuid, landing spot).
    throws: Vec<(usize, Option<u32>, u32, String, [f64; 3])>,
    /// The parties are battle copies (clone or a set level): nothing goes back to them after.
    cloned: bool,
    /// (player's Pokémon, NPC Pokémon) pairs that were on the field together (facedOpponents).
    faced: Vec<(String, String)>,
    ai: StrongAi,
    /// The NPC's last request, answered once this tick's lines are in (the interpreter runs before the AI decides).
    ai_request: Option<Value>,
    request: Value,
    must_choose: bool,
    /// BattleActor.expectingPassActions: bag items waiting to take the slots the client answers with "forcepass".
    expecting: Vec<String>,
    medicine: Option<(String,u32)>,
    player_items: Option<u32>,
    force_switch: bool,
    over: Option<bool>,
    /// The weather's id, for WeatherInstruction's end line.
    weather: String,
    timeline: crate::battle::extras::Timeline,
    log: Vec<Value>,
    /// PokemonBattle.spectators: players watching (wild::send_spectators).
    spectators: Vec<u128>,
}

static FIGHTS: Mutex<Vec<Fight>> = Mutex::new(vec![]);
/// Ended battles: (npc, player, ticks left) for NPCEntity.battleIds, (player, ticks) for the closing GUI.
static LINGER: Mutex<Vec<(u32, u128, u32)>> = Mutex::new(vec![]);
static CLOSING: Mutex<Vec<(u128, u32)>> = Mutex::new(vec![]);

pub fn in_battle(player: u128) -> bool {
    FIGHTS.lock().unwrap().iter().any(|f| f.player == player)
}

pub fn npc_in_battle(npc: u32) -> bool {
    FIGHTS.lock().unwrap().iter().any(|f| f.npc == npc) || LINGER.lock().unwrap().iter().any(|l| l.0 == npc)
}

pub fn in_battle_with(npc: u32, player: u128) -> bool {
    FIGHTS.lock().unwrap().iter().any(|f| f.npc == npc && f.player == player)
}

/// q.npc.stop_battles.
pub fn stop_npc(npc: u32) {
    FIGHTS.lock().unwrap().iter_mut().filter(|f| f.npc == npc).for_each(|f| f.over = Some(false));
}

/// /stopbattle on a player in a trainer battle.
pub fn stop(player: u128) -> bool {
    let mut fights = FIGHTS.lock().unwrap();
    let Some(f) = fights.iter_mut().find(|f| f.player == player) else { return false };
    f.over = Some(false);
    true
}

fn tr(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.{key}"), args)
}

fn tell(host: &mut dyn ServerHost, player: u128, t: Text) {
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t.with_style(battle::ui::style(false, false, Some("red"))));
    }
}

fn line(key: &str, args: Vec<Value>, color: Option<&str>) -> Value {
    json!({ "k": format!("cobblemon.{key}"), "a": args, "c": color })
}

fn lang(key: &str) -> Value {
    json!({ "k": format!("cobblemon.{key}") })
}

fn mon_name(p: &Pokemon) -> Value {
    lang(&format!("species.{}.name", p.species))
}

fn log(f: &mut Fight, v: Value) {
    f.log.push(v);
    let extra = f.log.len().saturating_sub(LOG_SIZE);
    f.log.drain(..extra);
}

/// q.npc.start_battle(player, format, level, clone, heal, rules): BattleBuilder.pvn's checks, then the battle. 1 when it
/// started. A set level (adjustLevel) plays healed copies at that level, which also makes the parties clones.
pub fn start(host: &mut dyn ServerHost, player: u128, npc: u32, format: &str, level: i64, clone: bool, heal: bool, rules: &str) -> Val {
    let Some(p) = host.player(player) else { return molang::ZERO };
    let name = p.name(&*host).unwrap_or_default();
    let npc_name = super::with(host, npc, |n| n.name.clone()).unwrap_or_default();
    let cloned = level != -1 || clone;
    let prepare = |mut team: Vec<Pokemon>| -> Vec<Pokemon> {
        for m in &mut team {
            if heal || level > 0 {
                m.heal();
            }
            if level > 0 {
                m.level = level as u32;
            }
        }
        team.into_iter().filter(|m| m.hp > 0).collect()
    };
    let kind = match format {
        "double_battle" | "double" | "doubles" => Kind::Doubles,
        "triple_battle" | "triple" | "triples" => Kind::Triples,
        _ => Kind::Singles,
    };
    let slots = kind.slots_per_actor();
    let req = Text::literal(slots.to_string());
    let mine = prepare(party::load(host, player));
    if mine.len() < slots {
        // InsufficientPokemonError as the player reads it.
        let key = if mine.is_empty() { "battle.error.no_pokemon" } else { "battle.error.insufficient_pokemon.personal" };
        tell(host, player, tr(key, vec![Text::literal(mine.len().to_string()), req]));
        return molang::ZERO;
    }
    if battle::wild::in_battle(player) {
        tell(host, player, tr("battle.error.in_battle.personal", vec![]));
        return molang::ZERO;
    }
    let Some(mut foe) = super::party_for_challenge(host, npc, player) else {
        tell(host, player, tr("battle.error.no_party", vec![Text::translate(npc_name, vec![])]));
        return molang::ZERO;
    };
    let class = super::with(host, npc, |n| n.class().clone()).unwrap_or_default();
    // BattleBuilder.pvn: npcEntity.skill ?: npcEntity.npc.skill.
    let league_team = super::provider().and_then(|api| {
        let (class, marker) = crate::league_api::identity(host, npc)?;
        (api.options)(&class, marker.as_ref())
    });
    let skill = league_team.as_ref().and_then(|team|team.skill)
        .or_else(||super::with(host,npc,|n|n.skill).flatten())
        .unwrap_or_else(||class["skill"].as_i64().unwrap_or(0));
    let player_items = league_team.as_ref().and_then(|t|t.max_items);
    let medicine = league_team.and_then(|team|team.bag).map(|(item,count)|(item,count.min(player_items.unwrap_or(u32::MAX))));
    if class["randomizePartyOrder"] == true {
        for i in (1..foe.len()).rev() {
            foe.swap(i, party::rand(i as u32 + 1) as usize);
        }
    }
    // Only the healthy ones go in (the NPC's fainted ones stay out, as Showdown would skip them anyway).
    let had = foe.len();
    let foe = prepare(foe);
    if foe.len() < slots {
        // pvn counts the NPC's healthy Pokémon but reports its whole party.
        let who = Text::translate(npc_name, vec![]);
        tell(host, player, tr("battle.error.insufficient_pokemon", vec![who, Text::literal(had.to_string()), req]));
        return molang::ZERO;
    }
    // NPCServerDelegate passes no leadingPokemon: the lead is the party's first healthy Pokémon (toBattleTeam). It lands at getSendOutPosition when it isn't out, facing the NPC.
    let start = host.player(player).and_then(|p| p.entity().position(&*host)).unwrap_or_default();
    let npc_start = host.entity(npc).and_then(|e| e.position(&*host)).unwrap_or(start);
    // BattleFormat.setBattleRules with start_battle's rules (none when not given); toFormatJSON drops the bag clause.
    let ruleset: Vec<&str> = rules.split(',').filter(|r| !r.trim().is_empty() && *r != "Bag Clause").collect();
    let format_json = json!({ "mod": "cobblemon", "gameType": kind.name(), "gen": 9, "ruleset": ruleset, "effectType": "Format" }).to_string();
    let (t1, t2) = (mine.iter().map(Pokemon::to_battle).collect::<Vec<_>>(), foe.iter().map(Pokemon::to_battle).collect::<Vec<_>>());
    let id = battle::start_format(&format_json, &[("p1", &name, &t1), ("p2", &npc_name, &t2)]);
    for m in &foe {
        crate::pokedex::encounter(host, player, m);
    }
    let f = Fight {
        id,
        player,
        name,
        npc,
        npc_name,
        start,
        npc_start,
        kind,
        format: crate::battle::script::format_string(kind, &rules.split(',').filter(|r| !r.trim().is_empty()).collect::<Vec<_>>(), level as i32),
        active: vec![String::new(); slots],
        foe_active: vec![String::new(); slots],
        foe_entity: vec![None; slots],
        throws: vec![],
        cloned,
        team: mine,
        foe,
        faced: vec![],
        ai: StrongAi::new(skill, "p2"),
        ai_request: None,
        request: Value::Null,
        must_choose: false,
        expecting: vec![],
        medicine, player_items,
        force_switch: false,
        over: None,
        weather: String::new(), timeline: Default::default(),
        log: vec![],
        spectators: vec![],
    };
    let mut f = f;
    if !party::sendout::out_uuids(player).contains(&f.team[0].uuid) {
        let lead = f.team[0].clone();
        let at = player_spot(&*host, &f, &lead, 0);
        if cloned {
            party::sendout::send_out_copy(host, player, &lead, at, Some(npc_start));
        } else {
            party::sendout::send_out_at(host, player, &lead.uuid, at, Some(npc_start));
        }
    }
    f.active[0] = f.team[0].uuid.clone();
    CLOSING.lock().unwrap().retain(|c| c.0 != player);
    LINGER.lock().unwrap().retain(|l| l.0 != npc);
    super::render::set_battle(host, npc, true);
    send_state(host, &f);
    FIGHTS.lock().unwrap().push(f);
    // NPCEntity.getBattleTheme: the class's theme (set_battle_theme or its data), else PVN.
    let theme = theme(&class);
    crate::battle::music::start(host, player, &theme);
    crate::battle::script::started(player)
}

/// NPCClass.battleTheme as q.npc.set_battle_theme left it, per class id (NPC classes are shared, as upstream).
static THEMES: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);

pub fn set_theme(class: &Value, id: &str) {
    let key = class["resourceIdentifier"].as_str().unwrap_or_default().to_owned();
    let mut t = THEMES.lock().unwrap();
    t.retain(|x| x.0 != key);
    t.push((key, id.into()));
}

fn theme(class: &Value) -> String {
    let key = class["resourceIdentifier"].as_str().unwrap_or_default();
    let set = THEMES.lock().unwrap().iter().find(|x| x.0 == key).map(|x| x.1.clone());
    set.or_else(|| class["battleTheme"].as_str().map(str::to_owned)).unwrap_or_else(|| crate::battle::music::PVN.into())
}

/// The trainer battles for MoLang (battle/script.rs).
/// The NPCs' Pokémon out in battles.
pub(crate) fn foe_entities() -> Vec<u32> {
    FIGHTS.lock().unwrap().iter().flat_map(|f| f.foe_entity.iter().flatten().copied()).collect()
}

/// Each fight's two sides: the player's Pokémon out, and the NPC's.
pub(crate) fn sides() -> Vec<(Vec<u32>, Vec<u32>)> {
    FIGHTS.lock().unwrap().iter().map(|f| (crate::battle::wild::out_entities(f.player), f.foe_entity.iter().flatten().copied().collect())).collect()
}

pub(crate) fn views() -> Vec<crate::battle::script::View> {
    use crate::battle::script::{ActorView, View, Who};
    FIGHTS.lock().unwrap().iter().map(|f| View {
        id: f.id,
        kind: crate::battle::script::Kind::Pvn,
        format: f.format.clone(),
        actors: vec![
            ActorView { who: Who::Player(f.player), team: f.team.clone(), faced: f.faced.iter().map(|x| x.0.clone()).collect() },
            ActorView { who: Who::Npc(f.npc), team: f.foe.clone(), faced: f.faced.iter().map(|x| x.1.clone()).collect() },
        ],
    }).collect()
}

/// A script changed a battle copy.
pub(crate) fn set_mon(id: BattleId, m: &Pokemon) -> bool {
    let mut all = FIGHTS.lock().unwrap();
    let Some(f) = all.iter_mut().find(|f| f.id == id) else { return false };
    if let Some(t) = f.team.iter_mut().chain(f.foe.iter_mut()).find(|t| t.uuid == m.uuid) {
        *t = m.clone();
    }
    true
}

/// PokemonBattle.stop from a script.
pub(crate) fn stop_id(id: BattleId) -> bool {
    FIGHTS.lock().unwrap().iter_mut().find(|f| f.id == id).map(|f| f.over = Some(false)).is_some()
}

/// wild::action's hook: the player's BattleGUI choice when they are in a trainer battle. False when not.
pub fn action(host: &mut dyn ServerHost, player: u128, text: &str) -> bool {
    let mut fights = FIGHTS.lock().unwrap();
    let Some(f) = fights.iter_mut().find(|f| f.player == player) else { return false };
    if text == "run" || text == "forfeit" {
        // PokemonBattle.checkForfeit: BattleGUI shows Forfeit in a trainer battle.
        if f.must_choose && f.over.is_none() {
            f.must_choose = false;
            let name = json!({ "l": f.name });
            log(f, line("battle.forfeit", vec![name], Some("red")));
            battle::send(f.id, vec![">forcelose p1".into()]);
            send_state(host, f);
        }
        return true;
    }
    if text == "capture" {
        let species = f.foe.iter().find(|m| f.foe_active.contains(&m.uuid)).map(|m| m.species.clone()).unwrap_or_default();
        drop(fights);
        tell(host, player, tr("capture.not_wild", vec![Text::translate(format!("cobblemon.species.{species}.name"), vec![])]));
        return true;
    }
    // One answer per slot ("move 1", "choose move 1 +2, switch 3"), as pvp.rs reads them; Showdown has the last word.
    let picks: Vec<String> = text.strip_prefix("choose ").unwrap_or(text).split(',').map(|s| s.trim().to_owned()).collect();
    // BattleActor.setActionResponses: each ForcePassActionResponse takes the next expected bag item
    let forced = picks.iter().filter(|p| *p == "forcepass").count();
    let plain: Vec<String> = picks.iter().map(|p| if p == "forcepass" { "pass".into() } else { p.clone() }).collect();
    if f.must_choose && forced == f.expecting.len() && valid_choice(&f.request, &plain) {
        f.must_choose = false;
        let mut items = f.expecting.iter();
        let picks: Vec<String> = picks.iter().map(|p| if p == "forcepass" { items.next().cloned().unwrap_or_default() } else { p.clone() }).collect();
        battle::send(f.id, vec![format!(">p1 {}", picks.join(", "))]);
        send_state(host, f);
    }
    true
}

/// Every server tick (from npc::tick): this tick's chunks come from wild.rs, which hands them over.
pub fn tick(host: &mut dyn ServerHost) {
    for id in std::mem::take(&mut *STRAYS.lock().unwrap()) {
        if let Some(e) = host.entity(id).filter(|e| e.tags(&*host).unwrap_or_default().iter().any(|t| t == NPC_OUT_TAG)) {
            e.discard(host);
        }
    }
    let mut fights = std::mem::take(&mut *FIGHTS.lock().unwrap());
    for f in &mut fights {
        land(host, f);
        f.spectators.retain(|s| host.player(*s).is_some());
        if f.over.is_none() && (host.player(f.player).is_none() || host.entity(f.npc).is_none()) {
            f.over = Some(false);
        }
        let entities = f.active.iter().map(|u| crate::party::sendout::entity_of(f.player, u)).chain(f.foe_entity.iter().copied()).collect();
        if f.over.is_none() && f.timeline.moved(entities) { send_state(host, f); }
    }
    let (done, mut running): (Vec<_>, Vec<_>) = fights.into_iter().partition(|f| f.over.is_some());
    FIGHTS.lock().unwrap().append(&mut running);
    for f in done {
        finish(host, f);
    }
    // NPCEntity.battleIds forgets an ended battle after three seconds; then the NPC leaves its battle pose.
    let mut out = vec![];
    LINGER.lock().unwrap().retain_mut(|l| {
        l.2 = l.2.saturating_sub(1);
        if l.2 == 0 {
            out.push(l.0);
        }
        l.2 > 0
    });
    for npc in out.into_iter().filter(|n| !npc_in_battle(*n)) {
        super::render::set_battle(host, npc, false);
    }
    let mut closing = std::mem::take(&mut *CLOSING.lock().unwrap());
    closing.retain_mut(|(player, t)| {
        *t = t.saturating_sub(1);
        if *t == 0 && !battle::wild::in_battle(*player) {
            send_to(host, *player, json!({ "active": false }));
        }
        *t > 0
    });
    CLOSING.lock().unwrap().append(&mut closing);
}

/// wild::tick's hook, with that tick's battle chunks: the messages of trainer battles.
pub fn on_chunks(host: &mut dyn ServerHost, chunks: &[(BattleId, String)]) {
    let mut fights = std::mem::take(&mut *FIGHTS.lock().unwrap());
    for (id, chunk) in chunks {
        if let Some(f) = fights.iter_mut().find(|f| f.id == *id) {
            for m in parse_chunk(chunk) {
                on_msg(host, f, m);
            }
        }
    }
    // StrongBattleAI answers the NPC's request with this tick's lines interpreted.
    for f in &mut fights {
        if let Some(req) = f.ai_request.take() {
            if let Some(choice) = f.ai.choose(&req, &f.foe, &f.team) {
                let choice = match super::provider() {
                    Some(api) => (api.medicine)(&mut f.medicine, &f.foe_active, &f.foe, choice),
                    None => choice,
                };
                battle::send(f.id, vec![format!(">p2 {choice}")]);
            }
        }
    }
    let mut lock = FIGHTS.lock().unwrap();
    fights.append(&mut lock);
    *lock = fights;
}

fn uuid_of(ident: &str) -> &str {
    ident.split_once(": ").map_or("", |(_, u)| u)
}

/// `p2b: <uuid>` â†’ slot 1.
/// The entity of the Pokémon `ident` names: the player's sent-out one, else the NPC's in that slot.
fn entity_at(f: &Fight, ident: &str) -> Option<u32> {
    if ident.starts_with("p1") { crate::party::sendout::entity_of(f.player, uuid_of(ident)) } else { f.foe_entity.get(slot_of(ident)).copied().flatten() }
}

fn slot_of(ident: &str) -> usize {
    ident.as_bytes().get(2).filter(|c| c.is_ascii_lowercase()).map_or(0, |c| (c - b'a') as usize)
}

fn mon<'a>(f: &'a mut Fight, ident: &str) -> Option<&'a mut Pokemon> {
    let uuid = uuid_of(ident).to_string();
    f.team.iter_mut().chain(f.foe.iter_mut()).find(|m| m.uuid == uuid)
}

// The bag event identifies its recipient by UUID, without a side prefix.
fn bag_actor<'a>(id: &str, mut opponents: impl Iterator<Item = &'a str>, player: &str, trainer: &str) -> (String, Value) {
    let (side, name) = if opponents.any(|uuid| uuid == id) { ("p2", trainer) } else { ("p1", player) };
    (format!("{side}: {id}"), json!({"l": name, "actorSlot": side}))
}

#[test]
fn bag_item_identifies_the_trainer_who_used_it() {
    let actor = |id| bag_actor(id, ["a", "b"].into_iter(), "Player", "Bento");
    assert_eq!(actor("b"), ("p2: b".into(), json!({"l":"Bento","actorSlot":"p2"})));
    assert_eq!(actor("c"), ("p1: c".into(), json!({"l":"Player","actorSlot":"p1"})));
}

fn name_of(f: &mut Fight, ident: &str) -> Value {
    mon(f, ident).map_or(json!({ "l": ident }), |m| battle::wild::log_actor(mon_name(m), ident))
}

fn alive(list: &[Pokemon], uuid: &str) -> bool {
    list.iter().any(|m| m.uuid == uuid && m.hp > 0)
}

fn on_msg(host: &mut dyn ServerHost, f: &mut Fight, m: Msg) {
    f.ai.observe(&m);
    let heal = matches!(m, Msg::Heal { .. });
    match m {
        Msg::Switch { ident, hp, .. } => {
            f.timeline.arrive(&ident);
            let uuid = uuid_of(&ident).to_string();
            let slot = slot_of(&ident).min(f.active.len() - 1);
            if ident.starts_with("p1") {
                let old = f.active[slot].clone();
                let gone = f.team.iter().find(|m| m.uuid == old && m.hp > 0 && m.uuid != uuid).map(|m| battle::wild::log_actor(mon_name(m), &ident));
                if let Some(gone) = gone {
                    log(f, line("battle.withdraw.self", vec![gone], None));
                }
                if old != uuid {
                    let at = f.team.iter().find(|m| m.uuid == uuid).map(|m| (player_spot(&*host, f, m, slot), f.npc_start));
                    let copy = if f.cloned { f.team.iter().find(|m| m.uuid == uuid).cloned() } else { None };
                    battle::wild::swap_out(host, f.player, &old, &uuid, at, copy.as_ref());
                }
                f.active[slot] = uuid;
                let n = name_of(f, &ident);
                log(f, line("battle.switch.self", vec![n], None));
            } else {
                f.foe_active[slot] = uuid;
                let n = name_of(f, &ident);
                let who = json!({ "l": f.npc_name });
                log(f, line("battle.switch.other", vec![who, n], None));
                super::render::play_animation(host, f.npc, "send_out");
                foe_send_out(host, f, slot);
            }
            if let (Some(m), Some(hp)) = (mon(f, &ident), hp) {
                m.set_hp(&hp);
            }
        }
        Msg::Damage { ident, hp, from } | Msg::Heal { ident, hp, from } => {
            if !heal {
                battle::wild::damage_effects(host, entity_at(f, &ident), hp.as_ref(), from.as_deref());
            }
            if let (Some(x), Some(hp)) = (mon(f, &ident), hp) {
                let entry = battle::wild::hp_delta(x, hp.cur, &ident);
                x.set_hp(&hp);
                if let Some(entry) = entry { log(f, entry); }
            }
            f.timeline.hp_event(heal, &ident, from.as_deref());
            let v = battle::wild::hp_line(heal, &ident, from.as_deref(), &mut |i| name_of(f, i));
            for v in v {
                log(f, v);
            }
        }
        Msg::Move { user, mv, target, from } => {
            f.timeline.reveal_move(&user, &mv);
            let id: String = mv.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
            if user.starts_with("p1") && !f.cloned { if let Some(m) = mon(f, &user) { crate::evolution::on_use_move(m, &id); } }
            let sp = mon(f, &user).map(|m| m.species.clone()).unwrap_or_default();
            let spread = battle::protocol::spread_idents(from.as_deref(), |sid, slot| {
                let side = match sid { "p1" => &f.active, "p2" => &f.foe_active, _ => return None };
                side.get(slot).map(String::as_str)
            });
            battle::effects::on_move(host, f.id, &id, &sp, &user, &target, spread, |ident| entity_at(f, ident));
            let alive = mon(f, &target).is_some_and(|m| m.hp > 0);
            let lines = battle::wild::move_lines(&user, &mv, &target, alive, from.as_deref(), &mut |i| name_of(f, i));
            for v in lines {
                log(f, v);
            }
        }
        Msg::Faint(ident) => {
            f.timeline.depart(&ident);
            // FaintInstruction: the entity's health goes to 0, so it plays its faint pose and is gone.
            if ident.starts_with("p1") {
                battle::wild::faint_entity(host, f.player, uuid_of(&ident));
            } else {
                let slot = slot_of(&ident).min(f.foe_entity.len() - 1);
                drop_throw(host, f, slot);
                if let Some(l) = f.foe_entity[slot].take().and_then(|id| host.entity(id)).and_then(|e| host.living(e)) {
                    l.set_health(host, 0.0);
                }
            }
            if let Some(m) = mon(f, &ident) {
                m.hp = 0;
                battle::rewards::on_faint(m);
            }
            let n = name_of(f, &ident);
            log(f, line("battle.fainted", vec![n], Some("red")));
        }
        Msg::Turn(t) => {
            f.timeline.turn = t;
            for m in f.active.iter().filter(|u| alive(&f.team, u)) {
                for o in f.foe_active.iter().filter(|u| alive(&f.foe, u)) {
                    let pair = (m.clone(), o.clone());
                    if !f.faced.contains(&pair) {
                        f.faced.push(pair);
                    }
                }
            }
            log(f, line("battle.turn", vec![json!({ "l": t.to_string() })], Some("aqua")));
        }
        Msg::Win(w) => f.over = Some(w == f.name),
        Msg::Tie => f.over = Some(false),
        Msg::Request { side, json } if side == "p1" => {
            f.force_switch = json["forceSwitch"].is_array();
            f.must_choose = json["wait"] != true && (json["active"].is_array() || f.force_switch);
            f.request = json;
            f.expecting.clear();
        }
        Msg::Request { side, json } if side == "p2" => {
            f.ai_request = Some(json);
            return;
        }
        // A choice Showdown refused: its own default (first legal option), as AIBattleActor's fallback would.
        Msg::Error { side: Some(s), text } if s == "p2" => {
            eprintln!("[cobblemon] trainer battle {} AI: {text}", f.id);
            if text.starts_with("[Invalid choice]") {
                battle::send(f.id, vec![">p2 default".into()]);
            }
            return;
        }
        Msg::Error { side: Some(s), text } if s == "p1" => {
            eprintln!("[cobblemon] trainer battle {}: {text}", f.id);
            f.must_choose = text.starts_with("[Invalid choice]") || f.must_choose;
        }
        Msg::Other(l) => other(host, f, &l),
        _ => return,
    }
    send_state(host, f);
}

/// The minor lines (wild.rs's `other`): PP, statuses, bag items and the interpreter's battle lines.
fn other(host: &mut dyn ServerHost, f: &mut Fight, l: &str) {
    let parts: Vec<&str> = l.split('|').collect();
    f.timeline.event(&parts);
    let arg = |i: usize| parts.get(i).copied().unwrap_or("");
    match parts[0] {
        "pp_update" => {
            let ident = arg(1).to_string();
            if let Some(m) = mon(f, &ident) {
                for (id, pp) in arg(2).split(", ").filter_map(|s| s.split_once(": ")) {
                    if let (Some(slot), Ok(pp)) = (m.moves.iter_mut().find(|m| m.id.replace('_', "") == id), pp.parse()) {
                        slot.pp = pp;
                    }
                }
            }
            return;
        }
        "-status" | "-curestatus" => {
            let (ident, status) = (arg(1).to_string(), arg(2).to_string());
            if let Some(m) = mon(f, &ident) {
                m.status = if parts[0] == "-status" { status } else { String::new() };
            }
            battle::wild::line_effects(host, &parts, entity_at(f, &ident));
            minor(f, &parts);
        }
        // BagItemInstruction: `|bagitem|<uuid>|item.cobblemon.potion|potion`
        "bagitem" => {
            let (ident, owner) = bag_actor(arg(1), f.foe.iter().map(|m| m.uuid.as_str()), &f.name, &f.npc_name);
            let n = name_of(f, &ident);
            return log(f, line("battle.bagitem.use", vec![owner, json!({ "k": arg(2) }), n], None));
        }
        // `|swap|p1a: <uuid>|<position>`: shift and Ally Switch (pvp.rs's SwapInstruction).
        "swap" => {
            let (ident, from) = (arg(1).to_string(), slot_of(arg(1)));
            let p1 = ident.starts_with("p1");
            let n = f.active.len();
            let Some(to) = arg(2).parse::<usize>().ok().filter(|&t| t < n && from < n && t != from) else { return };
            let ents = if p1 {
                f.active.swap(from, to);
                [to, from].map(|i| crate::party::sendout::entity_of(f.player, &f.active[i]))
            } else {
                f.foe_active.swap(from, to);
                f.foe_entity.swap(from, to);
                [f.foe_entity[to], f.foe_entity[from]]
            };
            if let [Some(ea), Some(eb)] = ents.map(|id| id.and_then(|id| host.entity(id))) {
                if let (Some(pa), Some(pb)) = (ea.position(&*host), eb.position(&*host)) {
                    ea.teleport_to(host, pb, None);
                    eb.teleport_to(host, pa, None);
                }
            }
            if battle::wild::opt(&parts, "silent").is_none() {
                let name = name_of(f, &ident);
                let v = if battle::wild::opt(&parts, "from").is_some_and(|e| e.ends_with("Ally Switch")) {
                    let other = if p1 { f.active[from].clone() } else { f.foe_active[from].clone() };
                    let m = name_of(f, &format!("{}a: {other}", &ident[..2]));
                    line("battle.activate.allyswitch", vec![name, m], None)
                } else {
                    line("battle.shift", vec![name], None)
                };
                log(f, v);
            }
        }
        _ => {
            if parts[0] == "-activate" && arg(1).starts_with("p1") {
                let ident = arg(1).to_string();
                if let Some(m) = mon(f, &ident) {
                    battle::wild::sketch(&parts, m);
                }
            }
            if let Some(m) = mon(f, arg(1)) {
                battle::wild::take_item(&*host, &parts, m, "npc");
            }
            let at = entity_at(f, arg(1));
            battle::wild::eat_sound(host, &parts, at);
            battle::wild::line_effects(host, &parts, at);
            minor(f, &parts)
        }
    }
}

fn minor(f: &mut Fight, parts: &[&str]) {
    let mut weather = std::mem::take(&mut f.weather);
    let v = battle::wild::minor_lines(parts, &mut |i| name_of(f, i), &mut weather);
    f.weather = weather;
    for v in v {
        log(f, v);
    }
}

/// Tags the NPC's battle Pokémon: OUT_TAG keeps wild battles, captures, despawns and the wild brain off it.
const NPC_OUT_TAG: &str = "cobblemon_npc_out";

/// Entities loaded back with NPC_OUT_TAG: a server stop mid-battle saved them, and no battle owns them now.
static STRAYS: Mutex<Vec<u32>> = Mutex::new(vec![]);

/// lib.rs entity_join_level's hook.
pub fn joined(kind: &str, entity: u32, from_disk: bool) {
    if from_disk && kind.starts_with("cobblemon:") {
        STRAYS.lock().unwrap().push(entity);
    }
}

/// getSendOutPosition for the player's Pokémon `m` going into `slot`, facing the NPC's side.
fn player_spot(host: &dyn ServerHost, f: &Fight, m: &Pokemon, slot: usize) -> [f64; 3] {
    use crate::party::sendout::{self, SendOutSpot};
    let foe = f.foe_active.iter().find_map(|u| f.foe.iter().find(|x| &x.uuid == u));
    let spot = SendOutSpot {
        actor: f.start,
        foe: f.npc_start,
        width: sendout::width(m),
        foe_width: foe.map(sendout::width),
        per_side: f.kind.slots_per_actor(),
        letter: (b'a' + slot as u8) as char,
        pvw: false,
    };
    match host.player(f.player) {
        Some(p) => sendout::send_out_position(host, p.entity(), &spot),
        None => sendout::send_out_math(&spot).0,
    }
}

/// A ball still flying to `slot` goes with no Pokémon.
fn drop_throw(host: &mut dyn ServerHost, f: &mut Fight, slot: usize) {
    for t in f.throws.iter().filter(|t| t.0 == slot) {
        if let Some(b) = t.1.and_then(|id| host.entity(id)) {
            b.discard(host);
        }
    }
    f.throws.retain(|t| t.0 != slot);
}

/// NPCBattleActor's recall: recallWithAnimation, the beam running back to the NPC's hand.
fn foe_recall(host: &mut dyn ServerHost, f: &mut Fight, slot: usize) {
    drop_throw(host, f, slot);
    if let Some(e) = f.foe_entity[slot].take().and_then(|id| host.entity(id)) {
        let npc = host.entity(f.npc);
        crate::party::sendout::recall_entity(host, e, npc);
    }
}

/// sendOutWithAnimation for the NPC's Pokémon in `slot`: the NPC throws its ball to getSendOutPosition; it lands
/// THROW_TICKS later (`land`).
fn foe_send_out(host: &mut dyn ServerHost, f: &mut Fight, slot: usize) {
    use crate::party::sendout::{self, SendOutSpot};
    foe_recall(host, f, slot);
    let uuid = f.foe_active[slot].clone();
    let Some(m) = f.foe.iter().find(|m| m.uuid == uuid).cloned() else { return };
    let mine = f.active.iter().find_map(|u| f.team.iter().find(|x| &x.uuid == u));
    let spot = SendOutSpot {
        actor: f.npc_start,
        foe: f.start,
        width: sendout::width(&m),
        foe_width: mine.map(sendout::width),
        per_side: f.kind.slots_per_actor(),
        letter: (b'a' + slot as u8) as char,
        pvw: false,
    };
    let Some(npc) = host.entity(f.npc) else { return };
    let at = sendout::send_out_position(&*host, npc, &spot);
    let ball = sendout::throw_ball(host, npc, m.ball_name(), at);
    f.throws.push((slot, ball, 0, uuid, at));
}

/// Every tick: the NPC's landed balls become its Pokémon, at their spot facing the player, frozen (NPC Pokémon take
/// no orders outside the battle), with the send-out flash and sound.
fn land(host: &mut dyn ServerHost, f: &mut Fight) {
    use crate::party::sendout::{OUT_TAG, THROW_TICKS};
    for t in &mut f.throws {
        t.2 += 1;
    }
    let (landed, flying): (Vec<_>, Vec<_>) = std::mem::take(&mut f.throws).into_iter().partition(|t| t.2 >= THROW_TICKS);
    f.throws = flying;
    for (slot, ball, _, uuid, at) in landed {
        if let Some(b) = ball.and_then(|id| host.entity(id)) {
            b.discard(host);
        }
        let Some(m) = f.foe.iter().find(|m| m.uuid == uuid).cloned() else { continue };
        let Some(level) = host.entity(f.npc).and_then(|npc| npc.level(&*host)) else { continue };
        let Some(e) = level.spawn_mob(host, &format!("cobblemon:{}", m.species), at, SpawnReason::MobSummoned) else { continue };
        crate::safe_pos::place(host, e, at);
        let mut nbt = Compound::new();
        nbt.insert("Tags".into(), Tag::List(vec![Tag::String(OUT_TAG.into()), Tag::String(NPC_OUT_TAG.into())]));
        e.merge_nbt(host, nbt);
        if let Some(mob) = host.mob(e) {
            mob.set_no_ai(host, true);
        }
        crate::render::publish(host, e.id(), &m, true);
        let d = [f.start[0] - at[0], f.start[2] - at[2]];
        if d[0] != 0.0 || d[1] != 0.0 {
            e.set_rotation(host, (d[1].atan2(d[0]).to_degrees() - 90.0) as f32, 0.0);
        }
        crate::particles::send_out(host, e.id(), m.ball_name(), true, m.shiny);
        let sound = if m.shiny { "cobblemon:poke_ball.shiny_send_out" } else { "cobblemon:poke_ball.send_out" };
        e.play_sound(host, sound, 0.6, 1.0);
        f.foe_entity[slot] = Some(e.id());
    }
}

fn finish(host: &mut dyn ServerHost, mut f: Fight) {
    battle::end_battle(f.id);
    for slot in 0..f.foe_entity.len() {
        foe_recall(host, &mut f, slot);
    }
    let won = f.over == Some(true) && f.foe.iter().all(|m| m.hp == 0);
    let lost = f.team.iter().all(|m| m.hp == 0);
    // Battle copies (clone or a set level) leave the real party as it was, rewards included.
    let mut mons = party::load(host, f.player);
    for m in f.team.iter().filter(|_| !f.cloned) {
        let Some(p) = mons.iter_mut().find(|p| p.uuid == m.uuid) else { continue };
        p.hp = m.hp;
        p.status = m.status.clone();
        p.moves = m.moves.clone();
        p.benched = m.benched.clone();
        p.friendship = m.friendship;
        p.evolution_progress = m.evolution_progress.clone();
        if m.held_item.is_empty() {
            (p.held_item, p.held_item_nbt) = (String::new(), String::new());
        }
        // DefeatEvolutionProgress: a standing Pokémon that faced a fainted NPC Pokémon.
        if m.hp > 0 {
            for foe in f.foe.iter().filter(|o| o.hp == 0 && f.faced.contains(&(m.uuid.clone(), o.uuid.clone()))) {
                crate::evolution::on_defeat(p, foe);
            }
        }
    }
    // PokemonBattle.end: each fainted NPC Pokémon gives EVs, and experience when the NPC's team was wiped, to the
    // player's standing Pokémon that faced it or hold an Exp. Share (battle/rewards.rs).
    let fainted: Vec<&Pokemon> = f.foe.iter().filter(|m| m.hp == 0).collect();
    let wiped = f.foe.iter().all(|m| m.hp == 0);
    let faced = |mine: &str, foe: &str| f.faced.contains(&(mine.to_owned(), foe.to_owned()));
    if !f.cloned {
        let before = mons.clone();
        battle::rewards::award(Some(&*host), f.player, &mut mons, &f.team, &fainted, &faced, wiped, true);
        f.timeline.earned(f.player, &before, &mons);
        party::save(host, f.player, &mons);
    }
    if f.over == Some(true) {
        crate::advancements::on_battle_won_vs(host, f.player, "pvn");
    }
    crate::spawn::callbacks::battle_ended(host, f.player, &f.faced.iter().map(|x| x.0.clone()).collect::<Vec<_>>());
    // NPCBattleActor: the NPC's party keeps its battle state, healed after if autoHealParty.
    let heal = super::with(host, f.npc, |n| {
        let heal = n.class()["autoHealParty"] != false;
        if let Some(party) = n.party.as_mut() {
            for p in party.iter_mut() {
                if let Some(b) = f.foe.iter().find(|b| b.uuid == p.uuid && !f.cloned) {
                    (p.hp, p.status, p.moves) = (b.hp, b.status.clone(), b.moves.clone());
                    if b.held_item.is_empty() {
                        (p.held_item, p.held_item_nbt) = (String::new(), String::new());
                    }
                }
                if heal {
                    p.heal();
                }
            }
        }
        heal
    });
    if heal.is_some() {
        super::save(host, f.npc);
    }
    let name = json!({ "l": f.name });
    if f.over == Some(true) {
        log(&mut f, line("battle.win", vec![name], None));
    } else if lost {
        log(&mut f, line("battle.lose", vec![name], None));
    }
    // NPCBattleActor win/lose animations.
    if won {
        super::render::play_animation(host, f.npc, "lose");
    } else if lost {
        super::render::play_animation(host, f.npc, "win");
    }
    f.must_choose = false;
    send_state(host, &f);
    CLOSING.lock().unwrap().push((f.player, CLOSE_TICKS));
    for s in &f.spectators {
        battle::wild::close_later(*s);
    }
    LINGER.lock().unwrap().push((f.npc, f.player, LINGER_TICKS));
    if won && !f.cloned && !lost && crate::config::get().trainerLeague {
        if let Some(api) = super::provider() { (api.victory)(host, f.player, f.npc); }
    }
    if lost && !won && crate::config::get().trainerLeague {
        if let Some(api) = super::provider() { (api.defeat)(host, f.player, f.npc); }
    }
    end_script(host, &f, won, lost);
}

/// callbacks/battle_victory/npc_battle_end_scripts.molang with this battle's actors.
fn end_script(host: &mut dyn ServerHost, f: &Fight, won: bool, lost: bool) {
    let player = |p: u128| {
        let s = new_struct();
        s.lock().unwrap().insert("player".into(), Val::Obj(Obj::Player(p)));
        Val::Struct(s)
    };
    let npc = {
        let s = new_struct();
        s.lock().unwrap().insert("npc".into(), Val::Obj(Obj::Npc(f.npc)));
        Val::Struct(s)
    };
    let mut env = molang::Env::new();
    let npcs = |b: bool| Val::Arr(if b { vec![Val::Obj(Obj::Npc(f.npc))] } else { vec![] });
    let players = |b: bool| Val::Arr(if b { vec![player(f.player)] } else { vec![] });
    env.set_c("scriptable_losers", npcs(won));
    env.set_c("player_winners", players(won));
    env.set_c("scriptable_winners", npcs(lost));
    env.set_c("player_losers", players(lost));
    env.set_c("npcs", Val::Arr(vec![npc]));
    env.set_c("players", Val::Arr(vec![player(f.player)]));
    super::run(host, super::data::BATTLE_END, &mut env);
    super::save(host, f.npc);
}

/// The BattleGUI state for a trainer battle (pvp.rs's format): the NPC's side shows a percentage and its name, and
/// the general menu offers Forfeit (not isPvW).
fn send_state(host: &mut dyn ServerHost, f: &Fight) {
    let side = |active: &[String], team: &[Pokemon], sid: &str, name: &str, hue: u32, flat: bool| -> Vec<Value> {
        let view = |(i, u): (usize, &String)| {
            let pnx = format!("{sid}{}", (b'a' + i as u8) as char);
            team.iter().find(|m| &m.uuid == u).map_or(Value::Null, |m| mon_view(m, &pnx, name, hue, flat))
        };
        active.iter().enumerate().map(view).collect()
    };
    let mut sides = json!([side(&f.active, &f.team, "p1", &f.name, SIDE_1, true), side(&f.foe_active, &f.foe, "p2", &f.npc_name, SIDE_2, false)]);
    if crate::config::get().battleExtras {
        for (i, u) in f.active.iter().enumerate().filter(|(i, _)| sides[0][*i].is_object()).collect::<Vec<_>>() { sides[0][i]["entity"] = json!(crate::party::sendout::entity_of(f.player, u)); }
        for (i, e) in f.foe_entity.iter().enumerate() { if sides[1][i].is_object() { sides[1][i]["entity"] = json!(e); } }
    }
    let requests = if f.must_choose { requests_view(&f.request, "p1") } else { vec![] };
    let state = json!({
        "active": true, "pvw": false, "npc": true, "teams": battle::pvp::team_counts(&[("p1", &f.team), ("p2", &f.foe)]), "spectating": false, "mustChoose": f.must_choose, "forcedPasses": f.expecting.len(), "slots": f.kind.slots_per_actor(), "actorsPerSide": 1,
        "sides": sides, "requests": requests, "team": team_view(&f.team, &f.request, &f.active), "extras": f.timeline.view(), "xp": f.timeline.xp(f.player), "log": f.log,
    });
    send_to(host, f.player, state.clone());
    battle::wild::send_spectators(host, &f.spectators, state);
}

/// SpectateBattleHandler.spectateBattle on a trainer battle: `player` watches the one `target` fights.
pub fn spectate(host: &mut dyn ServerHost, player: u128, target: u128) -> bool {
    let mut fights = FIGHTS.lock().unwrap();
    let Some(f) = fights.iter_mut().find(|f| f.player == target) else { return false };
    f.spectators.push(player);
    battle::wild::cancel_close(player);
    send_state(host, f);
    true
}

/// RemoveSpectatorHandler for trainer battles.
pub fn unspectate(player: u128) {
    for f in FIGHTS.lock().unwrap().iter_mut() {
        f.spectators.retain(|s| *s != player);
    }
}

/// wild::team's fallback: the player's battle team in a trainer battle.
pub fn team(player: u128) -> Option<Vec<Pokemon>> {
    FIGHTS.lock().unwrap().iter().find(|f| f.player == player).map(|f| f.team.clone())
}

/// wild::use_item for a trainer battle: the bag item (BagItemActionResponse) waits for the slot the client answers
/// next (BattleActor.forceChoose: the client fills its first open slot with a ForcePassActionResponse).
pub fn use_item(host: &mut dyn ServerHost, player: u128, uuid: &str, item: &str, input: Option<String>) -> bool {
    let mut fights = FIGHTS.lock().unwrap();
    let Some(f) = fights.iter_mut().find(|f| f.player == player) else { return false };
    // canFitForcedAction: more slots that can act than bag items already waiting
    let movable = requests_view(&f.request, "p1").iter().filter(|r| r["pass"] != true).count();
    let refusal = match &input {
        _ if f.player_items==Some(0) || !f.must_choose || f.force_switch || f.over.is_some() || movable <= f.expecting.len() => "battle.bagitem.cannot",
        None => "battle.bagitem.invalid",
        Some(input) => {
            if let Some(left)=&mut f.player_items { *left-=1; }
            battle::wild::bag_friendship(&mut f.team, uuid, item);
            f.expecting.push(format!("useitem {uuid} item.{} {input}", item.replace(':', ".")));
            send_state(host, f);
            return true;
        }
    };
    drop(fights);
    tell(host, player, tr(refusal, vec![]));
    false
}

fn send_to(host: &mut dyn ServerHost, player: u128, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &mod_api::PayloadId(battle::wild::STATE.into()), mod_api::PayloadBytes(v.to_string().into_bytes()));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::battle::FIGHTS", FIGHTS.lock().map_or(0, |g| g.len())));
    out.push(("npc::battle::LINGER", LINGER.lock().map_or(0, |g| g.len())));
    out.push(("npc::battle::CLOSING", CLOSING.lock().map_or(0, |g| g.len())));
    out.push(("npc::battle::THEMES", THEMES.lock().map_or(0, |g| g.len())));
    out.push(("npc::battle::STRAYS", STRAYS.lock().map_or(0, |g| g.len())));
}
