//! Dialogues (ActiveDialogue, DialogueManager, the dialogue inputs): one active dialogue per player, driven by
//! MoLang actions. The client sees each page through `OPENED` (DialogueDTO as JSON, the speakers only with the
//! first page), `CLOSED` when it ends, and answers with `INPUT` ("<inputId>\n<value>") or `ESCAPE`.
use std::sync::Mutex;

use mod_api::{IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost};
use serde_json::{json, Value};

use super::molang::{self, Env, Face, Obj, Val};
use super::Ctx;

pub const OPENED: &str = "cobblemon:dialogue_opened";
pub const CLOSED: &str = "cobblemon:dialogue_closed";
pub const INPUT: &str = "cobblemon:dialogue_input";
pub const ESCAPE: &str = "cobblemon:dialogue_escape";

/// A `q.dialogue` call, applied in order once the MoLang that made it has run.
pub enum Op {
    SetPage(Val),
    Next,
    Close,
    Input(String),
}

struct Active {
    player: u128,
    /// ActiveDialogue.dialogueId.
    id: u64,
    dialogue: &'static Value,
    npc: Option<u32>,
    page: usize,
    input_id: u64,
    /// Ticks on the current page (ActiveInput.startTime, timeouts).
    ticks: u32,
    env: Env,
    initialized: bool,
    closed: bool,
}

enum Job {
    Input(u128, u64, String),
    Escape(u128),
}

static ACTIVE: Mutex<Vec<Active>> = Mutex::new(vec![]);
/// Dialogues whose action is running (taken out of ACTIVE meanwhile): player, dialogue, page, environment. Their
/// `q.dialogue` changes are applied once the action is done (Ctx.ops).
static RUNNING: Mutex<Vec<(u128, &'static Value, usize, Env)>> = Mutex::new(vec![]);
static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// ServerPlayer.isInDialogue.
pub fn player_in_dialogue(player: u128) -> bool {
    ACTIVE.lock().unwrap().iter().any(|a| a.player == player)
}

pub fn npc_in_dialogue(npc: u32) -> bool {
    ACTIVE.lock().unwrap().iter().any(|a| a.npc == Some(npc))
}

/// The players in dialogue with this NPC (its DIALOGUES memory), for the brain's look_at_speaker.
pub fn speakers(npc: u32) -> Vec<u128> {
    ACTIVE.lock().unwrap().iter().filter(|a| a.npc == Some(npc) && !a.closed).map(|a| a.player).collect()
}

pub struct InputHandler;

impl IPayloadHandler for InputHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text: String = String::from_utf8_lossy(&payload.0).chars().take(400).collect();
        if let Some((id, value)) = text.split_once('\n').and_then(|(i, v)| Some((i.parse().ok()?, v.to_string()))) {
            JOBS.lock().unwrap().push(Job::Input(player.uuid(), id, value));
        }
        Ok(())
    }
}

pub struct EscapeHandler;

impl IPayloadHandler for EscapeHandler {
    fn handle(&self, _: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let Ok(player) = ctx.player() {
            JOBS.lock().unwrap().push(Job::Escape(player.uuid()));
        }
        Ok(())
    }
}

/// DialogueManager.startDialogue: replaces the player's dialogue; the initialization action may close it at once.
pub fn start(host: &mut dyn ServerHost, player: u128, id: &str, npc: Option<u32>) {
    let Some(dialogue) = super::dialogues().get(id) else {
        return eprintln!("[cobblemon] unknown dialogue {id}");
    };
    if dialogue["pages"].as_array().is_none_or(Vec::is_empty) {
        return;
    }
    let mut env = match npc {
        Some(e) => super::npc_env(host, e, Some(player)),
        None => {
            let env = Env::new();
            env.set_c("player", Val::Obj(Obj::Player(player)));
            env
        }
    };
    env.queries.insert("player".into(), Val::Obj(Obj::Player(player)));
    env.queries.insert("dialogue".into(), Val::Obj(Obj::Dialogue(player)));
    let mut a = Active { player, id: next_id(), dialogue, npc, page: 0, input_id: next_id(), ticks: 0, env, initialized: false, closed: false };
    ACTIVE.lock().unwrap().retain(|o| o.player != player);
    if let Some(init) = dialogue["initializationAction"].as_str() {
        run_action(host, &mut a, init, None);
    }
    if a.closed {
        return;
    }
    let page = a.page;
    set_page(host, &mut a, page);
    send_opened(host, &a, true);
    a.initialized = true;
    put_back(a);
}

/// Back into the active list, unless it closed or a newer dialogue for the player started meanwhile.
fn put_back(a: Active) {
    let mut active = ACTIVE.lock().unwrap();
    if !a.closed && !active.iter().any(|o| o.player == a.player) {
        active.push(a);
    }
}

fn take(player: u128) -> Option<Active> {
    let mut active = ACTIVE.lock().unwrap();
    let i = active.iter().position(|a| a.player == player)?;
    Some(active.remove(i))
}

fn pages(a: &Active) -> &'static [Value] {
    a.dialogue["pages"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn page(a: &Active) -> &'static Value {
    &pages(a)[a.page]
}

/// ActiveDialogue.setPage(index): one past the last page closes.
fn set_page(host: &mut dyn ServerHost, a: &mut Active, index: usize) {
    if index >= pages(a).len() {
        return close(host, a);
    }
    a.page = index;
    a.input_id = next_id();
    a.ticks = 0;
    if a.initialized {
        send_opened(host, a, false);
    }
}

/// ActiveDialogue.close.
fn close(host: &mut dyn ServerHost, a: &mut Active) {
    if a.initialized && !a.closed {
        send(host, a.player, CLOSED, json!({ "id": a.id }));
    }
    a.closed = true;
}

/// A dialogue action: MoLang with `v.selected_option` set to the input, then its `q.dialogue` calls.
fn run_action(host: &mut dyn ServerHost, a: &mut Active, src: &str, input: Option<&str>) {
    if let Some(i) = input {
        a.env.set_v("selected_option", Val::Str(i.into()));
    }
    RUNNING.lock().unwrap().push((a.player, a.dialogue, a.page, copy_env(&a.env)));
    let mut ctx = Ctx { host: &mut *host, ops: vec![] };
    molang::eval(src, &mut a.env, &mut ctx);
    let ops = ctx.ops;
    RUNNING.lock().unwrap().pop();
    if let Some(e) = a.npc {
        super::save(host, e);
    }
    for op in ops {
        if a.closed {
            break;
        }
        apply(host, a, op);
    }
}

fn apply(host: &mut dyn ServerHost, a: &mut Active, op: Op) {
    match op {
        Op::Close => close(host, a),
        Op::Next => {
            let next = a.page + 1;
            set_page(host, a, next);
        }
        Op::SetPage(v) => {
            let found = match &v {
                Val::Str(id) => pages(a).iter().position(|p| p["id"] == id.as_str()),
                v => Some(v.num() as i64).filter(|&n| n >= 0 && (n as usize) < pages(a).len()).map(|n| n as usize),
            };
            match found {
                Some(i) => set_page(host, a, i),
                None => eprintln!("[cobblemon] Dialogue requested page {} but it doesn't exist", v.string()),
            }
        }
        Op::Input(value) => handle(host, a, &value),
    }
}

/// The environment shared with a copy for side evaluations (`t.` fresh).
fn copy_env(e: &Env) -> Env {
    Env { v: e.v.clone(), t: molang::new_struct(), c: e.c.clone(), queries: e.queries.clone() }
}

/// The player's dialogue as scripts see it: its data, page and environment, from a running action or the active list.
fn snapshot(player: u128) -> Option<(&'static Value, usize, Env)> {
    if let Some((_, d, p, e)) = RUNNING.lock().unwrap().iter().rev().find(|r| r.0 == player) {
        return Some((d, *p, copy_env(e)));
    }
    ACTIVE.lock().unwrap().iter().find(|a| a.player == player && !a.closed).map(|a| (a.dialogue, a.page, copy_env(&a.env)))
}

/// ActiveDialogue.toMoLangStruct (`q.dialogue`, `q.player.active_dialogue`). Inside the dialogue's own action the
/// changes wait for the action to end; from anywhere else they apply at once.
pub fn call(ctx: &mut Ctx, player: u128, name: &str, args: &[Val]) -> Val {
    let Some((_, page, _)) = snapshot(player) else { return molang::ZERO };
    let op = match name {
        "current_page" => return Val::Obj(Obj::DialoguePage(player, page)),
        "current_page_number" => return Val::Num(page as f64),
        "set_page" => Op::SetPage(args.first().cloned().unwrap_or(molang::ZERO)),
        "next_page" => Op::Next,
        "close" => Op::Close,
        "input" => Op::Input(args.first().map(Val::string).unwrap_or_default()),
        _ => return molang::ZERO,
    };
    if RUNNING.lock().unwrap().iter().any(|r| r.0 == player) {
        ctx.ops.push(op);
    } else if let Some(mut a) = take(player) {
        apply(ctx.host, &mut a, op);
        put_back(a);
    }
    molang::ZERO
}

/// DialoguePage.toMoLangStruct: id, input (DialogueInput.toMoLangStruct: empty for every input type) and the lines
/// as plain text.
pub fn page_call(host: &mut dyn ServerHost, player: u128, page: usize, name: &str) -> Val {
    let Some((d, _, mut env)) = snapshot(player) else { return molang::ZERO };
    let Some(p) = d["pages"].get(page) else { return molang::ZERO };
    match name {
        "id" => Val::Str(p["id"].as_str().unwrap_or_default().into()),
        "input" => Val::Struct(molang::new_struct()),
        "lines" => Val::Arr(
            p["lines"].as_array().into_iter().flatten().map(|l| Val::Str(match (l["lang"].as_str(), l["expr"].as_str()) {
                (Some(k), _) => super::pokemon_fns::en(k).unwrap_or_else(|| k.into()),
                (_, Some(e)) => super::run(host, e, &mut env).string(),
                _ => l["json"].as_str().or(l.as_str()).unwrap_or_default().into(),
            })).collect(),
        ),
        _ => molang::ZERO,
    }
}

/// `None` in data stands for the input's default action.
fn action_or(host: &mut dyn ServerHost, a: &mut Active, action: &Value, input: Option<&str>, default: Op) {
    match action.as_str() {
        Some(src) => run_action(host, a, src, input),
        None => match default {
            Op::Next => {
                let next = a.page + 1;
                set_page(host, a, next);
            }
            Op::Close => close(host, a),
            _ => {}
        },
    }
}

/// ActiveInput.handle for the page's input type.
fn handle(host: &mut dyn ServerHost, a: &mut Active, value: &str) {
    a.env.set_v("seconds_taken_to_input", Val::Num(a.ticks as f64 / 20.0));
    let input = &page(a)["input"];
    match input["type"].as_str() {
        Some("option") => {
            let Some(o) = input["options"].as_array().into_iter().flatten().find(|o| o["value"] == value) else {
                return eprintln!("[cobblemon] No option with value {value} found in dialogue option set");
            };
            if !predicate(host, a, &o["selectable"]) || !predicate(host, a, &o["visible"]) {
                eprintln!("[cobblemon] Dialogue option {value} is not selectable or visible but was selected anyway");
                close(host, a);
            }
            // DialogueOption's default action does nothing.
            if let Some(src) = o["action"].as_str() {
                run_action(host, a, src, Some(value));
            }
        }
        Some("auto-continue") if input["allowSkip"] == false => {}
        Some("text") => action_or(host, a, &input["action"], Some(value), Op::Next),
        _ => action_or(host, a, &input["action"], Some(value), Op::Next),
    }
}

/// DialoguePredicate: absent is true.
fn predicate(host: &mut dyn ServerHost, a: &mut Active, p: &Value) -> bool {
    match p.as_str() {
        Some(src) => super::run(host, src, &mut a.env).truthy(),
        None => true,
    }
}

/// Every server tick: inputs from clients, then timeouts (DialogueTimeout, auto-continue delays).
pub fn tick(host: &mut dyn ServerHost) {
    for job in std::mem::take(&mut *JOBS.lock().unwrap()) {
        match job {
            Job::Input(player, input_id, value) => {
                let Some(mut a) = take(player) else { continue };
                if a.input_id == input_id {
                    // The client sends "skip!" when a page without options is clicked.
                    handle(host, &mut a, &value);
                }
                put_back(a);
            }
            Job::Escape(player) => {
                let Some(mut a) = take(player) else { continue };
                let esc = Some(&page(&a)["escapeAction"]).filter(|e| !e.is_null()).unwrap_or(&a.dialogue["escapeAction"]);
                action_or(host, &mut a, esc, None, Op::Close);
                put_back(a);
            }
        }
    }
    let players: Vec<u128> = ACTIVE.lock().unwrap().iter().map(|a| a.player).collect();
    for player in players {
        let Some(mut a) = take(player) else { continue };
        if host.player(player).is_none() {
            continue; // logged out: the dialogue ends
        }
        a.ticks += 1;
        if let Some((secs, action, default)) = timeout(page(&a)) {
            if a.ticks == (secs * 20.0).round() as u32 {
                action_or(host, &mut a, action, None, default);
            }
        }
        put_back(a);
    }
}

/// DialogueInput.timeout: (seconds, action, default action).
fn timeout(page: &'static Value) -> Option<(f64, &'static Value, Op)> {
    let input = &page["input"];
    if input["type"] == "auto-continue" {
        return Some((input["delay"].as_f64().unwrap_or(5.0), &input["action"], Op::Next));
    }
    let t = &input["timeout"];
    let secs = t["delay"].as_f64().filter(|d| *d > 0.0)?;
    Some((secs, &t["action"], Op::Close))
}

fn text(host: &mut dyn ServerHost, a: &mut Active, t: &Value) -> Value {
    if let Some(k) = t["lang"].as_str() {
        return json!(k);
    }
    if let Some(e) = t["expr"].as_str() {
        return json!(super::run(host, e, &mut a.env).string());
    }
    json!(t["json"].as_str().or(t.as_str()).unwrap_or(""))
}

fn face(host: &mut dyn ServerHost, a: &mut Active, f: &Value) -> Value {
    match f["type"].as_str() {
        Some("expr") => match super::run(host, f["expr"].as_str().unwrap_or(""), &mut a.env) {
            Val::Obj(Obj::Face(Face::Player { uuid, left })) => json!({ "type": "player", "uuid": format!("{uuid:032x}"), "left": left }),
            Val::Obj(Obj::Face(Face::Reference { entity, left })) => json!({ "type": "reference", "entity": entity, "left": left }),
            _ => Value::Null,
        },
        Some("player") => json!({ "type": "player", "uuid": format!("{:032x}", a.player), "left": f["isLeftSide"] != false }),
        Some("artificial") => json!({
            "type": "artificial", "modelType": f["modelType"], "identifier": f["identifier"], "aspects": f["aspects"], "left": f["isLeftSide"] != false,
        }),
        _ => Value::Null,
    }
}

/// DialogueOpenedPacket(DialogueDTO): lines, visible options and speakers resolved here.
fn send_opened(host: &mut dyn ServerHost, a: &Active, init: bool) {
    // Evaluation needs the environment mutably; the page itself is static data.
    let mut a2 = Active { env: copy_env(&a.env), ..*a };
    let a = &mut a2;
    let p = page(a);
    let lines: Vec<Value> = p["lines"].as_array().into_iter().flatten().map(|l| text(host, a, l)).collect();
    let input = &p["input"];
    let mut options = vec![];
    for o in input["options"].as_array().into_iter().flatten() {
        if predicate(host, a, &o["visible"]) {
            let selectable = predicate(host, a, &o["selectable"]);
            let t = text(host, a, &o["text"]);
            options.push(json!({ "text": t, "value": o["value"], "selectable": selectable }));
        }
    }
    let (kind, deadline, show_timer) = match (input["type"].as_str(), timeout(p)) {
        (Some("auto-continue"), Some((secs, _, _))) => ("auto_continue", secs, input["showTimer"] == true),
        (k, t) => (
            match k { Some("option") => "option", Some("text") => "text", _ => "none" },
            t.as_ref().map_or(0.0, |t| t.0),
            input["timeout"]["showTimer"] != false && t.is_some(),
        ),
    };
    let mut dto = json!({
        "id": a.id, "init": init, "dialogue": a.dialogue["background"],
        "page": { "speaker": p["speaker"], "background": p["background"], "lines": lines, "textColor": p["textColor"], "gibber": p["gibber"], "clientActions": p["clientActions"] },
        "input": {
            "inputId": a.input_id.to_string(), "type": kind, "deadline": deadline, "showTimer": show_timer, "vertical": input["vertical"] == true,
            "options": options, "allowSkip": input["allowSkip"] != false,
        },
    });
    if init {
        let mut speakers = serde_json::Map::new();
        for (name, s) in a.dialogue["speakers"].as_object().into_iter().flatten() {
            let n = if s["name"].is_null() { Value::Null } else { text(host, a, &s["name"]) };
            let f = face(host, a, &s["face"]);
            speakers.insert(name.clone(), json!({ "name": n, "face": f, "gibber": s["gibber"] }));
        }
        dto["speakers"] = Value::Object(speakers);
    }
    send(host, a.player, OPENED, dto);
}

fn send(host: &mut dyn ServerHost, player: u128, channel: &str, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(channel.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::dialogue::ACTIVE", ACTIVE.lock().map_or(0, |g| g.len())));
    out.push(("npc::dialogue::RUNNING", RUNNING.lock().map_or(0, |g| g.len())));
    out.push(("npc::dialogue::JOBS", JOBS.lock().map_or(0, |g| g.len())));
}
