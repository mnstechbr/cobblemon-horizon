//! Client side of battles (wild and PvP): BattleOverlay's tiles (a HUD layer, one per active Pokémon, condensed
//! when a side has more than one) and BattleGUI (this mod's own screen): per active slot the general actions, the
//! move tiles, BattleTargetSelection, the switch screen and the forfeit confirmation, drawn with Cobblemon's
//! textures at Cobblemon's coordinates. The answers for every slot go to the server together (BattleGUI's pending
//! SingleActionRequests). Spectators get the overlay, the log and a back button. The send key (R) starts a
//! battle with the looked-at Pokémon, then opens and closes the GUI.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use mod_api::{
    ClientHost, CrosshairTarget, DrawContext, GuiDraw, IPayloadContext,
    IPayloadHandler, InputKeyEvent, KeyAction, PayloadBytes, PayloadHandleError, PayloadId, Text,
};
use serde_json::Value;

use super::wild::ACTION;

pub const KEY: &str = "throwpartypokemon";
pub const LAYER: &str = "cobblemon:battle_overlay";
const MOD: &str = "cobblemon";

/// The BattleActionSelection on screen for the first unanswered request.
#[derive(Clone, Copy, PartialEq, Default)]
enum Sel {
    #[default]
    General,
    Fight,
    Switch,
    /// BattleTargetSelection for the move at this index.
    Target(usize),
    Forfeit,
}

#[derive(Default)]
struct Client {
    state: Value,
    was_active: bool,
    preview: Option<(u32, Value)>,
    sel: Sel,
    /// One answer per entry of the state's `requests` (SingleActionRequest.response), in Showdown's words.
    answers: Vec<Option<String>>,
    /// The requests the answers belong to; new ones start over.
    requests: Value,
    /// The answers went to the server.
    sent: bool,
    /// Forced passes already given to bag items this round.
    forced: usize,
    /// Sent on the next client tick (the screen hooks can't send).
    outbox: Vec<String>,
    close: bool,
    /// The GUI size BattleGUI was last drawn at, for its clicks.
    size: [f32; 2],
    /// The toggled BattleGimmickButton of the move screen.
    gimmick: Option<&'static str>,
    /// BattleMessagePane: its scrollAmount, the wrapped lines it holds, and whether a scroller drag started on
    /// its own 3 px band (`.0`) and on the list's 6 px one (`.1`).
    log_scroll: f32,
    log_lines: usize,
    log_drag: (bool, bool),
    /// Log lines not handed to the addon yet.
    fresh: Vec<Value>,
    /// The tile chosen with the controller or the arrow keys, and the pointer when it was; moving the pointer ends it.
    focus: Option<(Button, [f32; 2])>,
}

/// What `new` adds to `old`, both the last lines of one growing log.
fn added<'a>(old: &[Value], new: &'a [Value]) -> &'a [Value] {
    let kept = (0..=old.len()).map(|i| old.len() - i).find(|&n| n <= new.len() && old[old.len() - n..] == new[..n]).unwrap_or(0);
    &new[kept..]
}

#[test]
fn growing_log_yields_each_line_once() {
    let l = |s: &str| s.chars().map(|c| Value::from(c.to_string())).collect::<Vec<_>>();
    assert_eq!(added(&l("abc"), &l("bcde")), l("de"));
    assert_eq!(added(&l("abb"), &l("abb")), l(""));
    assert_eq!(added(&l(""), &l("ab")), l("ab"));
    assert_eq!(added(&l("ab"), &l("cd")), l("cd"));
}

/// BattleMessagePane.expanded (a companion field: kept across battles).
static LOG_EXPANDED: AtomicBool = AtomicBool::new(false);

static C: Mutex<Option<Client>> = Mutex::new(None);
// Read outside C: entity renderers ask it while draw_overlay/draw_gui hold C (re-locking hung the client).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Client ticks, for the role throbbers and blinking (BattleOverlay.passedSeconds).
static TICKS: AtomicU32 = AtomicU32::new(0);

fn with<R>(f: impl FnOnce(&mut Client) -> R) -> R {
    f(C.lock().unwrap().get_or_insert_default())
}

fn seconds() -> f32 {
    TICKS.load(Ordering::Relaxed) as f32 / 20.0
}

/// Drop all world-specific battle data, including the crosshair reply and queued actions.
pub(crate) fn disconnect() {
    *C.lock().unwrap() = None;
    super::extras::reset_scroll();
    ACTIVE.store(false, Ordering::Relaxed);
}

pub struct StateHandler;

impl IPayloadHandler for StateHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        with(|c| {
            if v["fieldTarget"].is_u64() {
                if !active(c) { c.preview = Some((TICKS.load(Ordering::Relaxed), v)); }
                return;
            }
            c.preview = None;
            let cfg = crate::config::get();
            if v["extras"]["turn"].is_u64() && (cfg.battleLogChat || cfg.battleLogFile) {
                let lines = |s: &Value| s["log"].as_array().cloned().unwrap_or_default();
                c.fresh.extend_from_slice(added(&lines(&c.state), &lines(&v)));
            }
            super::extras::gained(&v["xp"]);
            c.state = v;
            sync_requests(c);
            ACTIVE.store(active(c), Ordering::Relaxed);
        });
        Ok(())
    }
}

/// New requests start a new round of answers; slots Showdown asks about but that can't act pass at once
/// (BattleGUI.deriveRootActionSelection).
fn sync_requests(c: &mut Client) {
    let reqs = if c.state["mustChoose"] == true { c.state["requests"].clone() } else { Value::Null };
    if reqs != c.requests {
        c.answers = reqs.as_array().map_or(vec![], |r| r.iter().map(|q| (q["pass"] == true).then(|| "pass".to_owned())).collect());
        c.requests = reqs;
        c.sent = false;
        c.sel = Sel::General;
        c.forced = 0;
    }
    // BattleApplyPassResponseHandler: each new bag item answers the first open slot with a forced pass
    let want = c.state["forcedPasses"].as_u64().unwrap_or(0) as usize;
    while c.forced < want && current(c).is_some() {
        c.forced += 1;
        answer(c, "forcepass".into());
    }
}

fn active(c: &Client) -> bool {
    c.state["active"] == true
}

/// A battle is on for this client (PartyOverlay hides, the summary stays shut).
pub fn battle_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn send(host: &mut dyn ClientHost, msg: &str) {
    if let Err(e) = host.send_payload_to_server(&PayloadId(ACTION.into()), PayloadBytes(msg.as_bytes().to_vec())) {
        eprintln!("[cobblemon] battle action not sent: {e:?}");
    }
}

/// The first request still to answer, with its index.
fn current(c: &Client) -> Option<(usize, &Value)> {
    if c.sent || c.state["mustChoose"] != true {
        return None;
    }
    let i = c.answers.iter().position(Option::is_none)?;
    Some((i, &c.requests[i]))
}

/// BattleGUI.selectAction: answers the current request; with every slot answered the choice goes out
/// (ClientBattle.checkForFinishedChoosing). A single slot keeps the plain "move 1" form the wild battle reads.
fn answer(c: &mut Client, response: String) {
    let Some((i, _)) = current(c) else { return };
    c.answers[i] = Some(response);
    c.sel = Sel::General;
    c.gimmick = None;
    if c.answers.iter().all(Option::is_some) {
        let all: Vec<String> = c.answers.iter().flatten().cloned().collect();
        c.outbox.push(if all.len() == 1 { all[0].clone() } else { format!("choose {}", all.join(", ")) });
        c.sent = true;
    }
}

/// BattleGeneralActionSelection's back button: takes back the last answer that wasn't an automatic pass.
fn take_back(c: &mut Client) {
    let Some((cur, _)) = current(c) else { return };
    // automatic passes and bag items' forced passes stay
    let kept = |c: &Client, i: usize| c.requests[i]["pass"] == true || c.answers[i].as_deref() == Some("forcepass");
    let Some(last) = (0..cur).rev().find(|&i| !kept(c, i)) else { return };
    for i in last..c.answers.len() {
        if !kept(c, i) {
            c.answers[i] = None;
        }
    }
    c.sel = Sel::General;
}

/// BattleGUI opens when a battle starts and closes when it ends; queued choices go out.
pub fn client_tick(host: &mut dyn ClientHost) {
    TICKS.fetch_add(1, Ordering::Relaxed);
    super::gimmick::client_tick(host);
    if !battle_active() && TICKS.load(Ordering::Relaxed) % 12 == 0 && host.playing() && crate::config::settings().catchRateDisplay
        && !super::extras::hidden() && super::extras::held_ball(host).is_some() {
        if let Some(CrosshairTarget::Entity { entity, .. }) = host.crosshair_target() {
            let mode=if crate::battle_api::comparing(host) {" compare"}else{""};
            send(host, &format!("odds {}{mode}", entity.id()));
        }
    }
    let (open, close, out, fresh, over) = with(|c| {
        let now = active(c);
        let open = now && !c.was_active;
        if open {
            new_pane(c);
            if crate::config::settings().battleExtras && crate::config::get().battleLogExpanded { LOG_EXPANDED.store(true, Ordering::Relaxed); }
        }
        let over = !now && c.was_active;
        let close = (!now && c.was_active) || std::mem::take(&mut c.close);
        c.was_active = now;
        (open, close, std::mem::take(&mut c.outbox), std::mem::take(&mut c.fresh), over)
    });
    if over || !fresh.is_empty() { super::extras::record(host, &fresh, over); }
    if open && host.playing() {
        host.mod_screen_open(MOD);
    }
    if close && host.mod_screen() == Some(MOD) {
        host.mod_screen_close(MOD);
    }
    for m in out {
        send(host, &m);
    }
}

fn allow_odds_toggle(playing: bool, battle_screen: bool, reserved: bool) -> bool {
    (playing || battle_screen) && !reserved
}

/// PartySendBinding: sends out, recalls or starts a battle (the server decides by what is looked at: at another
/// player it opens the interaction wheel); in a battle, toggles BattleGUI.
pub fn input_key(host: &mut dyn ClientHost, ev: &mut InputKeyEvent<'_>) {
    super::extras::input_key(host, ev);
    if matches!(ev.action, KeyAction::Press) && host.mod_key(crate::battle_api::ADDON, crate::battle_api::TOGGLE_KEY).is_some_and(|(k, _)| k == ev.key)
        && crate::config::settings().catchRateDisplay {
        let debug = host.playing() && crate::config::get().enableDebugKeys
            && crate::commands::editor::DEBUG_KEYS.iter().any(|(id, _)| host.mod_key(MOD,id).is_some_and(|(k,_)| k == ev.key));
        let reserved = debug || host.mod_key(MOD, KEY).is_some_and(|(k,_)| k == ev.key);
        if allow_odds_toggle(host.playing(), battle_active() && host.mod_screen() == Some(MOD), reserved) {
            super::extras::toggle_odds();
        }
    }
    if !matches!(ev.action, KeyAction::Press) || host.mod_key(MOD, KEY).is_none_or(|(k, _)| k != ev.key) {
        return;
    }
    if with(|c| active(c)) {
        if host.mod_screen() == Some(MOD) {
            host.mod_screen_close(MOD);
        } else if host.playing() {
            with(new_pane);
            host.mod_screen_open(MOD);
        }
    } else if host.playing() {
        let slot = crate::party::client::selected();
        match host.crosshair_target() {
            Some(CrosshairTarget::Entity { entity, .. }) => send(host, &format!("start {slot} {}", entity.id())),
            _ => send(host, &format!("start {slot}")), // past reach: the server traces the view out to 64 blocks
        }
    }
}

pub(crate) fn key_name(host: &dyn ClientHost) -> Text {
    let k = host.mod_key(MOD, KEY).map_or("key.keyboard.r".into(), |(k, _)| k);
    // Letter and digit keys have no lang entry; vanilla shows their glfw name, the uppercase character.
    match k.strip_prefix("key.keyboard.") {
        Some(c) if c.chars().count() == 1 => Text::literal(c.to_uppercase()),
        _ => Text::translate(k, vec![]),
    }
}

// ---- drawing helpers -------------------------------------------------------------------------------------------

pub(crate) fn argb(rgb: u32, opacity: f32) -> u32 {
    (((opacity.clamp(0.0, 1.0) * 255.0) as u32) << 24) | (rgb & 0xFFFFFF)
}

/// Whether this battle uses the addon's look: the server enabled its extras and the player kept the option on.
static SKIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A box with the grey metal bevel of the battle frame around a plain, readable `fill` colour.
pub fn metal_box(d: &mut dyn DrawContext, [x, y, w, h]: [f32; 4], fill: u32) {
    let edge = |rgb: u32| (fill & 0xff000000) | rgb;
    // Strips that never overlap, so a see-through box keeps one tone per part.
    for (area, rgb) in [
        ([x - 1.0, y - 2.0, w + 2.0, 1.0], 0x272729),
        ([x - 1.0, y + h + 1.0, w + 2.0, 1.0], 0x272729),
        ([x - 2.0, y - 1.0, 1.0, h + 2.0], 0x272729),
        ([x + w + 1.0, y - 1.0, 1.0, h + 2.0], 0x272729),
        ([x - 1.0, y - 1.0, w + 2.0, 1.0], 0x89898a),
        ([x - 1.0, y + h, w + 2.0, 1.0], 0x5e5e61),
        ([x - 1.0, y, 1.0, h], 0x89898a),
        ([x + w, y, 1.0, h], 0x5e5e61),
    ] {
        d.fill(area, edge(rgb));
    }
    d.fill([x, y, w, h], fill);
}

/// blitk of `textures/gui/<tex>.png`: `src` is [u, v, w, h] in texture pixels, drawn at `dst` [x, y, w, h].
pub fn blit(d: &mut dyn DrawContext, tex: &str, src: [f32; 4], dst: [f32; 4], tint: u32) {
    if SKIN.load(Ordering::Relaxed)
        && crate::battle_api::extension().is_some_and(|e| e.skin.contains(&tex))
        && d.sprite(&format!("{}:gui/{tex}", crate::battle_api::ADDON), src, dst, Some(tint))
    {
        return;
    }
    if d.sprite(&format!("cobblemon:gui/{tex}"), src, dst, Some(tint)) {
        return;
    }
    // The engine's GUI atlas leaves out textures over 512 px tall: tools/split_tall_gui.py cuts those into 512-row
    // parts, drawn here with `src` split across them.
    const PART: f32 = 512.0;
    let (sy, sh) = (src[1], src[3]);
    let mut k = (sy / PART).floor();
    let mut drawn = false;
    while k * PART < sy + sh {
        let (y0, y1) = (sy.max(k * PART), (sy + sh).min((k + 1.0) * PART));
        let part_dst = [dst[0], dst[1] + (y0 - sy) / sh * dst[3], dst[2], (y1 - y0) / sh * dst[3]];
        drawn |= d.sprite(&format!("cobblemon:gui/{tex}_part{k}"), [src[0], y0 - k * PART, src[2], y1 - y0], part_dst, Some(tint));
        k += 1.0;
    }
    if !drawn {
        eprintln!("[cobblemon] no gui texture {tex}");
    }
}

#[cfg(test)]
#[test]
fn tall_gui_textures_are_split() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/cobblemon/textures/gui");
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        for p in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "png") {
                continue;
            }
            let b = std::fs::read(&p).unwrap();
            let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
            assert!(h <= 512 || (0..h.div_ceil(512)).all(|k| p.with_file_name(format!("{}_part{k}.png", p.file_stem().unwrap().to_string_lossy())).exists()), "{p:?} not split");
        }
    }
}

pub fn style(bold: bool, large: bool, color: Option<&str>) -> mod_api::text::TextStyle {
    let mut s = mod_api::text::TextStyle::default();
    s.bold = Some(bold);
    if large {
        s.font = Some("minecraft:uniform".into()); // CobblemonResources.DEFAULT_LARGE
    }
    s.color = color.map(Into::into);
    s
}

/// drawScaledText: `x` is the left end, or the middle when `width` (the text's unscaled width) is given.
pub fn text(d: &mut dyn DrawContext, t: Text, x: f32, y: f32, scale: f32, opacity: f32, shadow: bool, width: Option<f32>) {
    if opacity < 0.05 {
        return;
    }
    let x = x - width.map_or(0.0, |w| w * scale / 2.0);
    let _ = d.gui_paint(&[
        GuiDraw::Push(vec![mod_api::client::hud_layout::PoseOp::Scale(scale, scale)]),
        GuiDraw::Text { text: t, x: (x / scale).round() as i32, y: (y / scale).round() as i32, color: argb(0xFFFFFF, opacity), shadow },
        GuiDraw::Pop,
    ]);
}

pub fn hovered(mouse: [f32; 2], r: [f32; 4]) -> bool {
    mouse[0] > r[0] && mouse[1] > r[1] && mouse[0] < r[0] + r[2] && mouse[1] < r[1] + r[3]
}


fn width_of(host: &dyn ClientHost, t: &Text) -> f32 {
    host.text_width(t).map_or(0.0, |w| w as f32)
}

fn rgb_of(hue: u32) -> u32 {
    hue & 0xFFFFFF
}

fn gender_mark(m: &Value) -> Option<(&'static str, &'static str)> {
    match m["gender"].as_str() {
        Some("M") => Some(("♂", "#32CBFF")),
        Some("F") => Some(("♀", "#FC5454")),
        _ => None,
    }
}

/// HP as a 0..1 ratio: flat HP over its maximum, or the ratio the server sent for a Pokémon the viewer doesn't own.
fn hp_ratio(m: &Value) -> f32 {
    let (hp, max) = (m["hp"].as_f64().unwrap_or(0.0) as f32, m["maxhp"].as_f64().unwrap_or(1.0).max(1e-6) as f32);
    (hp / max).clamp(0.0, 1.0)
}

fn role_stage() -> f32 {
    ((seconds() / 2.5) % 1.0 * 5.0).floor() // BattleOverlay.ROLE_CYCLE_SECONDS
}

// ---- BattleOverlay ---------------------------------------------------------------------------------------------

fn battle_tile_bounds(st:&Value,w:f32,left:bool,compact:bool,count:usize,i:usize,m:&Value)->[f32;4] {
    let slots=st["slots"].as_u64().unwrap_or(1) as f32;
    let actors_per_side=st["actorsPerSide"].as_u64().unwrap_or(1) as f32;
    let rank = (if left { i } else { count - i - 1 }) as f32;
    let pnx = m["pnx"].as_str().unwrap_or("p1a");
    let digit = pnx.chars().nth(1).and_then(|c| c.to_digit(10)).unwrap_or(1) as f32;
    let player_offset = ((digit - 1.0) / 2.0).floor() * 10.0;
    let mut x = 12.0 + (slots - rank - 1.0) * 4.0;
    let spacing = if compact { 30.0 } else { 40.0 };
    let side_offset = if left { player_offset } else { (actors_per_side - 1.0) * 10.0 - player_offset };
    let y = 10.0 + rank * spacing + side_offset;
    let tile_w = if compact { 128.0 } else { 140.0 };
    if !left {
        x = w - x - tile_w;
    }
    [x,y,tile_w,if compact{28.}else{40.}]
}

/// The tiles of every active Pokémon, and the "choose an action" prompt while BattleGUI is closed.
pub fn draw_overlay(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    super::extras::summary(host, d);
    let c = C.lock().unwrap();
    let Some(c) = c.as_ref() else { return };
    if !active(c) {
        if let Some((tick, v)) = &c.preview {
            if TICKS.load(Ordering::Relaxed).wrapping_sub(*tick) < 24 && host.playing() && crate::config::settings().catchRateDisplay {
                super::extras::draw_field(host, d, v);
            }
        }
        return;
    }
    let gui_open = host.mod_screen() == Some(MOD);
    if !gui_open && c.state["odds"].is_array() && crate::battle_api::comparing(host) {
        super::extras::panel(host, d, &c.state, None, true,false);
    }
    let st = &c.state;
    SKIN.store(st["extras"]["turn"].is_u64() && crate::config::get().battleSkin, Ordering::Relaxed);
    let standby = if st["extras"]["turn"].is_u64() { crate::config::get().battleStandbyOpacity as f32 / 100.0 } else { 0.5 };
    let opacity = if gui_open { 1.0 } else { standby };
    let mut bottoms = [0.0_f32; 2];
    let [w, h] = d.size();
    let slots = st["slots"].as_u64().unwrap_or(1) as f32;
    let actors_per_side = st["actorsPerSide"].as_u64().unwrap_or(1) as f32;
    let per_side = st["sides"][0].as_array().map_or(1, Vec::len).max(st["sides"][1].as_array().map_or(1, Vec::len));
    let compact = per_side > 1;
    // The slot BattleGUI is choosing for throbs (doubles, triples and multis only).
    let selected = if (slots > 1.0 || actors_per_side > 1.0) && gui_open {
        current(c).and_then(|(_, r)| r["pnx"].as_str()).map(str::to_owned)
    } else {
        None
    };
    for (s, left) in [(0usize, true), (1, false)] {
        let mons = st["sides"][s].as_array().map_or(&[][..], |v| &v[..]);
        for (i, m) in mons.iter().enumerate() {
            if m.is_null() {
                continue;
            }
            let [x,y,_,tile_h]=battle_tile_bounds(st,w,left,compact,mons.len(),i,m);
            bottoms[s] = bottoms[s].max(y + tile_h);
            if opacity <= 0.0 { continue; }
            let pnx=m["pnx"].as_str().unwrap_or("p1a");
            // The actor's name over its first (left) or last (right) standing Pokémon, in battles with players.
            let sid = &pnx[..pnx.len().min(2)];
            let standing: Vec<usize> = (0..mons.len())
                .filter(|&j| mons[j]["pnx"].as_str().is_some_and(|p| p.starts_with(sid)) && hp_ratio(&mons[j]) > 0.0)
                .collect();
            let edge = if left { standing.first() } else { standing.last() };
            let shows_actor = st["pvw"] != true && edge == Some(&i);
            let actor = shows_actor.then(|| m["actor"].as_str().unwrap_or(""));
            let is_selected = selected.as_deref() == Some(pnx);
            tile(host, d, m, [x, y], !left, compact, is_selected, actor, opacity);
        }
    }
    if opacity > 0.0 && st["extras"]["turn"].is_u64() { super::extras::overlay(host, d, st, bottoms); }
    if c.state["mustChoose"] == true && !gui_open {
        let label = Text::translate("cobblemon.battle.ui.actions_label", vec![key_name(host)]);
        let width = width_of(host, &label);
        // PROMPT_TEXT_OPACITY_CURVE: a sine of period 4 s between 0 and 1.
        let o = 0.5 + 0.5 * (seconds() * std::f32::consts::TAU / 4.0).sin();
        text(d, label, w / 2.0, h / 5.0, 1.0, o, true, Some(width));
    }
}

/// BattleOverlay.drawBattleTile, normal and compact.
#[allow(clippy::too_many_arguments)]
fn tile(host: &dyn ClientHost, d: &mut dyn DrawContext, mon: &Value, [x, y]: [f32; 2], reversed: bool, compact: bool, selected: bool, actor: Option<&str>, opacity: f32) {
    let tile_w = if compact { 128.0 } else { 140.0 };
    let (pox, poy, dia, info) = if compact { (4.0, 7.0, 19.0, 6.0) } else { (5.0, 8.0, 28.0, 7.0) };
    let species = mon["species"].as_str().unwrap_or("");
    let portrait_x = x + if reversed { tile_w - dia - pox } else { pox };
    blit(d, "battle/battle_info_underlay", [0.0, 0.0, 28.0, 28.0], [portrait_x, y + poy, dia, dia], argb(0xFFFFFF, opacity));
    let status = mon["status"].as_str().unwrap_or("");
    if !status.is_empty() {
        let sw = if compact { 40.0 } else { 37.0 };
        let sx = x + if reversed { 65.0 } else if compact { 23.0 } else { 38.0 };
        let (sy, sh) = if compact { (y + 22.0, 6.0) } else { (y + 28.0, 7.0) };
        let u = if reversed { 0.0 } else { 74.0 - sw };
        blit(d, &format!("battle/battle_status_{status}"), [u, if compact { 1.0 } else { 0.0 }, sw, sh], [sx, sy, sw, sh], argb(0xFFFFFF, opacity));
        let label = Text::translate(format!("cobblemon.ui.status.{status}"), vec![]).with_style(style(true, !compact, None));
        let tx = x + if compact { if reversed { 87.0 } else { 30.0 } } else if reversed { 86.0 } else { 41.0 };
        text(d, label, tx, y + if compact { 23.0 } else { 27.0 }, if compact { 0.5 } else { 1.0 }, opacity, false, None);
    }
    // drawPosablePortrait at 18 (0.65 of it compact) through the portrait circle's scissor
    let place = crate::render::GuiPlace {
        clip: [portrait_x, y + poy, portrait_x + dia, y + poy + dia],
        at: [portrait_x + dia / 2.0, y + poy - if compact { 15.0 } else { 5.0 }],
        frame: crate::render::GuiFrame::Portrait { scale: 18.0 * if compact { 0.65 } else { 1.0 }, reversed },
        animate: crate::config::get().animateBattleTiles,
    };
    crate::party::client::mon_model(d, mon, place);
    let base = match (compact, reversed) {
        (true, true) => "battle/battle_info_base_flipped_condensed",
        (true, false) => "battle/battle_info_base_condensed",
        (false, true) => "battle/battle_info_base_flipped",
        (false, false) => "battle/battle_info_base",
    };
    let tile_h = if compact { 28.0 } else { 40.0 };
    blit(d, base, [0.0, 0.0, tile_w, tile_h], [x, y, tile_w, tile_h], argb(0xFFFFFF, opacity));
    let stage = role_stage();
    if !selected || stage != 4.0 {
        let role = if reversed { "battle/battle_info_role_flipped" } else { "battle/battle_info_role" };
        let rx = x + match (compact, reversed) {
            (true, true) => 93.0,
            (true, false) => 8.0,
            (false, true) => 102.0,
            (false, false) => 11.0,
        };
        let v = if selected { stage * 3.0 } else { 9.0 };
        let hue = mon["hue"].as_u64().map_or(if reversed { 0xE43838 } else { 0x2993F9 }, |h| h as u32);
        blit(d, role, [0.0, v, 27.0, 3.0], [rx, y + 1.0, 27.0, 3.0], argb(rgb_of(hue), opacity));
    }

    let info_x = x + if reversed { info } else { dia + pox + info };
    let ty = y + if compact { 5.0 } else { 7.0 };
    let name = Text::translate(format!("cobblemon.species.{species}.name"), vec![]).with_style(style(true, true, None));
    text(d, name, info_x, ty, 1.0, opacity, true, None);
    if let Some((g, col)) = gender_mark(mon) {
        text(d, Text::literal(g).with_style(style(true, true, Some(col))), info_x + 63.0, ty, 1.0, opacity, true, None);
    }
    let lv = Text::translate("cobblemon.ui.lv", vec![]).with_style(style(true, true, None));
    text(d, lv, info_x + 69.0, ty, 1.0, opacity, true, None);
    let level = Text::literal(mon["level"].to_string()).with_style(style(true, true, None));
    text(d, level, info_x + 82.0, ty, 1.0, opacity, true, None);

    let ratio = hp_ratio(mon);
    let (r, g) = depletable_red_green(ratio);
    let bar_w = ratio * 97.0;
    let bar_off = if compact { if reversed { 1.0 } else { 3.0 } } else { 2.0 };
    let bar_x = if reversed { info_x - bar_off + (97.0 - bar_w) } else { info_x - bar_off };
    let bar_y = y + if compact { 16.0 } else { 22.0 };
    let rgb = (((r * 0.8 * 255.0) as u32) << 16) | (((g * 0.8 * 255.0) as u32) << 8) | (0.27 * 255.0) as u32;
    d.fill([bar_x, bar_y, bar_w, 4.0], argb(rgb, opacity));
    // isHpFlat: the viewer's own Pokémon show HP, the rest a percentage.
    let hp_text = if mon["flat"] == true {
        format!("{}/{}", mon["hp"].as_f64().unwrap_or(0.0) as u32, mon["maxhp"].as_f64().unwrap_or(0.0) as u32)
    } else {
        format!("{}%", (ratio * 100.0).ceil())
    };
    let width = d.text_width(&hp_text);
    text(d, Text::literal(hp_text), info_x + if reversed { 44.5 } else { 39.5 }, bar_y, 0.5, opacity, true, Some(width));
    if let Some(a) = actor {
        let t = Text::literal(a);
        // drawScaledTextJustifiedRight on the right: the half-scale text ends at x + width - 9.
        let tx = if reversed { x + tile_w - 9.0 - width_of(host, &t) * 0.5 } else { x + 9.0 };
        text(d, t, tx, y - 5.0, 0.5, opacity, true, None);
    }
}

/// RenderHelper.getDepletableRedGreen with the defaults (yellow at 0.5, red at 0.2).
pub(crate) fn depletable_red_green(ratio: f32) -> (f32, f32) {
    let r = if ratio > 0.2 { -2.0 * ratio + 2.0 } else { 1.0 };
    let g = if ratio > 0.5 { 1.0 } else if ratio > 0.2 { ratio / 0.5 } else { 0.0 };
    (r.min(1.0), g)
}

// ---- BattleGUI -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Button {
    Fight,
    Switch,
    Catch,
    Run,
    Forfeit,
    Move(usize),
    /// BattleShiftButton (triples, outer slots).
    Shift,
    /// A switch screen tile, by its place in the state's team (Showdown's switch index - 1).
    Pick(usize),
    /// A BattleTargetSelection tile, by its place in `targets`.
    Target(usize),
    Back,
    Accept,
    Decline,
    /// The spectator's back button (RemoveSpectatorPacket).
    Unspectate,
    /// A BattleGimmickButton, by its gimmick id.
    Gimmick(&'static str),
}

/// ElementalTypes order (the column in types.png) and hue.
pub const TYPES: [(&str, u32); 18] = [
    ("normal", 0xE8E8DA), ("fire", 0xFF6E21), ("water", 0x3FA5FF), ("grass", 0x62D14F), ("electric", 0xFFD314),
    ("ice", 0x54F2F2), ("fighting", 0xEF565D), ("poison", 0xD651FF), ("ground", 0xF4A453), ("flying", 0xB8B2FF),
    ("psychic", 0xFF5E9E), ("bug", 0xD3D319), ("rock", 0xB7A16E), ("ghost", 0x9C80F7), ("dragon", 0x7580FF),
    ("dark", 0x587DA0), ("steel", 0xABD1F4), ("fairy", 0xFF7FE5),
];

/// One field position as BattleTargetSelection sees it: `side` 0 is the chooser's, `digit` counts from 1 along the
/// side (Targetable.getDigit). `pick` is the Showdown target ("+1", "-2") when it can be chosen alone; `multi`
/// when the move hits it anyway (getMultiTargetList).
#[derive(Debug, PartialEq)]
struct Tgt {
    side: usize,
    digit: usize,
    pick: Option<String>,
    multi: bool,
}

/// MoveTarget.targetList and Targetable.getMultiTargetList for the Pokémon at `me` (a digit on side 0) on a field of
/// `n` per side; `filled[side][digit - 1]` says which positions hold a Pokémon.
fn target_options(filled: [&[bool]; 2], n: usize, me: usize, target: &str) -> Vec<Tgt> {
    // getAdjacent: within one position, foes counted from the other end.
    let adjacent = |side: usize, digit: usize| {
        let same = if side == 0 { digit } else { (n + 1).saturating_sub(digit) };
        same.abs_diff(me) <= 1 && !(side == 0 && digit == me)
    };
    let is_self = |side: usize, digit: usize| side == 0 && digit == me;
    let pick_ok = |side: usize, digit: usize| {
        let (adj, me) = (adjacent(side, digit), is_self(side, digit));
        match target {
            "any" => !me,
            "normal" => adj,
            "adjacentAlly" => side == 0 && adj,
            "adjacentAllyOrSelf" => (side == 0 && adj) || me,
            "adjacentFoe" => side == 1 && adj,
            _ => false,
        }
    };
    let multi_ok = |side: usize, digit: usize| {
        let (adj, me) = (adjacent(side, digit), is_self(side, digit));
        match target {
            "all" => true,
            "allAdjacent" => adj,
            "allAdjacentFoes" => side == 1 && adj,
            "self" | "randomNormal" | "scripted" => me,
            "allies" | "allySide" | "allyTeam" => side == 0,
            "foeSide" => side == 1,
            _ => false,
        }
    };
    let mut out = vec![];
    for side in 0..2 {
        for (i, &here) in filled[side].iter().enumerate() {
            if !here {
                continue;
            }
            let digit = i + 1;
            let pick = pick_ok(side, digit).then(|| format!("{}{digit}", if side == 0 { '-' } else { '+' }));
            out.push(Tgt { side, digit, pick, multi: multi_ok(side, digit) });
        }
    }
    out
}

/// The position (digit) on its side of the Pokémon with this pnx: its slot letter, or its player in multis.
fn digit_of(pnx: &str, actors_per_side: u64) -> usize {
    let b = pnx.as_bytes();
    if actors_per_side > 1 {
        (b.get(1).map_or(1, |c| c.saturating_sub(b'0')) as usize).saturating_sub(1) / 2 + 1
    } else {
        b.get(2).map_or(0, |c| c.saturating_sub(b'a')) as usize + 1
    }
}

/// Match the selection grid, excluding empty and fainted positions.
pub fn spread_damage(st: &Value, attacker: &str, target: &str, attacking_side: usize) -> bool {
    if !matches!(target, "allAdjacent" | "allAdjacentFoes") {
        return false;
    }
    let live = |side: usize| st["sides"][side].as_array().into_iter().flatten()
        .map(|m| m["hp"].as_f64().unwrap_or(0.) > 0.).collect::<Vec<_>>();
    let allies = live(attacking_side);
    let foes = live(1 - attacking_side);
    let me = digit_of(attacker, st["actorsPerSide"].as_u64().unwrap_or(1));
    target_options([&allies, &foes], allies.len().max(foes.len()), me, target)
        .iter().filter(|t| t.multi).nth(1).is_some()
}

#[test]
fn doubles_spread_counts_live_adjacent_targets_on_both_teams() {
    use serde_json::json;
    let mut st = json!({"sides":[[{"hp":12},{"hp":2}],[{"hp":1},{"hp":0}]]});
    assert!(spread_damage(&st, "p1a", "allAdjacent", 0));
    assert!(!spread_damage(&st, "p1a", "allAdjacentFoes", 0));
    assert!(spread_damage(&st, "p2a", "allAdjacentFoes", 1));
    st["sides"][0][1] = Value::Null;
    assert!(!spread_damage(&st, "p1a", "allAdjacent", 0));
    st["sides"] = json!([[{"hp":10},null,null],[{"hp":1},null,{"hp":1}]]);
    assert!(!spread_damage(&st, "p1a", "allAdjacentFoes", 0));
}

/// BattleTargetSelection's tiles for the current request's move `mv`, with where they are.
fn target_tiles(c: &Client, req: &Value, mv: usize, [w, h]: [f32; 2]) -> Vec<(Tgt, [f32; 4])> {
    let st = &c.state;
    let filled: Vec<Vec<bool>> = (0..2).map(|s| st["sides"][s].as_array().map_or(vec![], |v| v.iter().map(|m| !m.is_null()).collect())).collect();
    let n = filled[0].len().max(filled[1].len());
    let me = digit_of(req["pnx"].as_str().unwrap_or("p1a"), st["actorsPerSide"].as_u64().unwrap_or(1));
    let target = super::gimmick::tile(req, mv, c.gimmick)["target"].as_str().unwrap_or("normal").to_owned();
    let y0 = switch_y(h);
    target_options([&filled[0], &filled[1]], n, me, &target)
        .into_iter()
        .map(|t| {
            let pos = if t.side == 0 { t.digit - 1 } else { n - t.digit };
            let x = w / 2.0 - 95.0 * n as f32 / 2.0 + 2.0 + pos as f32 * 93.0;
            let y = y0 + 44.0 + if t.side == 0 { 34.0 } else { 0.0 };
            (t, [x, y, 93.0, 33.0])
        })
        .collect()
}

fn usable_move(m: &Value) -> bool {
    m["disabled"] != true && m["pp"].as_u64() != Some(0)
}

/// Showdown switch numbers another slot's answer already took.
fn taken(c: &Client, i: usize) -> bool {
    let s = format!("switch {}", i + 1);
    c.answers.iter().flatten().any(|a| *a == s)
}

/// The clickable tiles on screen now, with where they are.
fn buttons(c: &Client, [w, h]: [f32; 2]) -> Vec<(Button, [f32; 4])> {
    let back = (Button::Back, [9.0, h - 22.0, 29.0, 17.0]);
    if c.state["spectating"] == true {
        return vec![(Button::Unspectate, [12.0, h - 32.0, 29.0, 17.0])];
    }
    let Some((cur, req)) = current(c) else { return vec![] };
    let forced = req["forceSwitch"] == true;
    match c.sel {
        _ if forced => switch_buttons(c, [w, h], false),
        Sel::Switch => switch_buttons(c, [w, h], true),
        Sel::General => {
            // BattleGeneralActionSelection: Fight, Switch unless trapped, then Catch and Run against a wild Pokémon
            // or Forfeit.
            let mut opts = vec![Button::Fight];
            if req["trapped"] != true {
                opts.push(Button::Switch);
            }
            if c.state["pvw"] == true {
                opts.extend([Button::Catch, Button::Run]);
            } else {
                opts.push(Button::Forfeit);
            }
            let start_y = h - 85.0;
            let mut out: Vec<_> = opts
                .into_iter()
                .enumerate()
                .map(|(rank, b)| (b, [12.0 + (rank % 2) as f32 * 93.0, start_y + if rank > 1 { 29.0 } else { 0.0 }, 90.0, 26.0]))
                .collect();
            // The back button returns to the last answered slot.
            if (0..cur).any(|i| c.requests[i]["pass"] != true) {
                out.push(back);
            }
            out
        }
        Sel::Fight => {
            let n = req["moves"].as_array().map_or(0, Vec::len);
            let mut out: Vec<_> = (0..n)
                .map(|i| (Button::Move(i), [20.0 + (i % 2) as f32 * (13.0 + 92.0), h - 84.0 + (i / 2) as f32 * 29.0, 92.0, 24.0]))
                .collect();
            out.push(back);
            out.extend(super::gimmick::buttons(req, &c.answers, [9.0, h - 22.0]).into_iter().map(|(g, r)| (Button::Gimmick(g), r)));
            let pnx = req["pnx"].as_str().unwrap_or("");
            if c.state["slots"] == 3 && (pnx.ends_with('a') || pnx.ends_with('c')) {
                out.push((Button::Shift, [42.5, h - 22.0, 36.0, 17.0]));
            }
            out
        }
        Sel::Target(mv) => {
            let mut out: Vec<_> = target_tiles(c, req, mv, [w, h]).into_iter().enumerate().map(|(i, (_, r))| (Button::Target(i), r)).collect();
            out.push(back);
            out
        }
        Sel::Forfeit => {
            let (x, y) = ((w / 2.0).floor() - 56.0, (h / 2.0).floor() - 22.0);
            vec![(Button::Accept, [x + 22.0, y + 18.0, 34.0, 19.0]), (Button::Decline, [x + 57.0, y + 18.0, 34.0, 19.0])]
        }
    }
}

/// BattleSwitchPokemonSelection: two columns of party tiles under the title, with a back button unless forced.
fn switch_buttons(c: &Client, [w, h]: [f32; 2], can_back: bool) -> Vec<(Button, [f32; 4])> {
    let n = c.state["team"].as_array().map_or(0, Vec::len);
    let (start_x, start_y) = (w / 2.0 - 95.0, switch_y(h) + 34.0);
    let mut out: Vec<_> =
        (0..n).map(|i| (Button::Pick(i), [start_x + (i % 2) as f32 * 98.0, start_y + (i / 2) as f32 * 31.0, 94.0, 29.0])).collect();
    if can_back {
        out.push((Button::Back, [9.0, h - 22.0, 29.0, 17.0]));
    }
    out
}

/// The fighters whose entity is known, for the plates over them.
pub(crate) fn fighters() -> Vec<(u32, Value)> {
    let c = C.lock().unwrap();
    let Some(st) = c.as_ref().filter(|c| active(c)).map(|c| &c.state).filter(|s| s["extras"]["turn"].is_u64()) else { return vec![] };
    st["sides"].as_array().into_iter().flatten().filter_map(Value::as_array).flatten()
        .filter(|m| hp_ratio(m) > 0.0)
        .filter_map(|m| Some((u32::try_from(m["entity"].as_u64()?).ok()?, m.clone())))
        .collect()
}

fn middle([x, y, w, h]: [f32; 4]) -> [f32; 2] {
    [x + w / 2.0, y + h / 2.0]
}

/// Where the menus see the pointer: on the chosen tile until the real one moves.
fn focus_point(c: &mut Client, mouse: [f32; 2]) -> [f32; 2] {
    let Some((button, from)) = c.focus else { return mouse };
    if from != mouse {
        c.focus = None;
        return mouse;
    }
    let tiles = buttons(c, c.size);
    // A new menu starts on its first tile.
    let Some(tile) = tiles.iter().find(|(b, _)| *b == button).or(tiles.first()) else { return mouse };
    c.focus = Some((tile.0, mouse));
    middle(tile.1)
}

/// The tile a step from `from` lands on: the nearest one that way, favouring the same row or column.
fn neighbour(tiles: &[(Button, [f32; 4])], from: usize, dir: mod_api::ScreenDirection) -> usize {
    use mod_api::ScreenDirection as D;
    let [x, y] = middle(tiles[from].1);
    let cost = |r: [f32; 4]| {
        let [tx, ty] = middle(r);
        let (ahead, aside) = match dir {
            D::Up => (y - ty, tx - x),
            D::Down => (ty - y, tx - x),
            D::Left => (x - tx, ty - y),
            D::Right => (tx - x, ty - y),
            _ => return None,
        };
        (ahead > 1.0).then_some(ahead + aside.abs() * 2.0)
    };
    tiles.iter().enumerate().filter_map(|(i, t)| Some((i, cost(t.1)?))).min_by(|a, b| a.1.total_cmp(&b.1)).map_or(from, |t| t.0)
}

/// The arrow and Enter keys as menu actions: the engine sends a mod screen only a controller's.
fn key_action(key: &str) -> Option<mod_api::ScreenAction> {
    use mod_api::{ScreenAction as A, ScreenDirection as D};
    Some(match key.strip_prefix("key.keyboard.").unwrap_or(key) {
        "up" => A::Navigate(D::Up),
        "down" => A::Navigate(D::Down),
        "left" => A::Navigate(D::Left),
        "right" => A::Navigate(D::Right),
        "enter" | "keypad.enter" => A::Activate,
        _ => return None,
    })
}

/// A key pressed on BattleGUI; true when the menu used it.
pub fn key(mouse: [f32; 2], key: &str) -> bool {
    key_action(key).is_some_and(|a| step(mouse, a, false))
}

/// Controller steps through BattleGUI; true when the menu used the action.
pub fn action(mouse: [f32; 2], input: &mod_api::ScreenActionInput) -> bool {
    // Keys arrive through `key`: taking them here too would step twice.
    input.source == mod_api::ScreenActionSource::Controller && step(mouse, input.action, true)
}

fn step(mouse: [f32; 2], action: mod_api::ScreenAction, controller: bool) -> bool {
    use mod_api::ScreenAction as A;
    let hit = with(|c| {
        if !active(c) || !crate::config::settings().battleExtras || !crate::config::get().battleNavigation { return None; }
        let tiles = buttons(c, c.size);
        let at = c.focus.and_then(|(b, _)| tiles.iter().position(|t| t.0 == b));
        match action {
            A::Navigate(dir) if !tiles.is_empty() => {
                c.focus = Some((tiles[at.map_or(0, |i| neighbour(&tiles, i, dir))].0, mouse));
                Some(None)
            }
            A::Activate => Some(Some(middle(tiles[at?].1))),
            // Escape keeps closing the screen; a controller's back button leaves the submenu first.
            A::Back if controller => {
                tiles.iter().find(|t| matches!(t.0, Button::Back | Button::Decline)).map(|t| Some(middle(t.1)))
            }
            A::Scroll { y, .. } => {
                let (_, _, _, lh) = pane_rect(c.size);
                c.log_scroll = (c.log_scroll - y * 5.0).clamp(0.0, pane_max(c.log_lines, lh));
                Some(None)
            }
            _ => None,
        }
    });
    match hit {
        Some(Some(point)) => { click(point); true }
        Some(None) => true,
        None => false,
    }
}

pub fn draw_gui(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut g = C.lock().unwrap();
    let Some(c) = g.as_mut().filter(|c| active(c)) else { return };
    let [w, h] = d.size();
    c.size = [w, h];
    let mouse = focus_point(c, mouse);
    message_pane(host, d, c, [w, h]);
    let c = &*c;
    let prompt = if c.sel == Sel::Forfeit && current(c).is_some() { "forfeit_confirmation" } else { "hide_label" };
    let label = Text::translate(format!("cobblemon.battle.ui.{prompt}"), vec![key_name(host)]);
    let width = width_of(host, &label);
    text(d, label, w / 2.0, h / 5.0, 1.0, 0.75, true, Some(width));
    let tiles = buttons(c, [w, h]);
    let req = current(c).map(|(_, r)| r);
    if matches!(c.sel, Sel::General | Sel::Fight) {
        if c.state["extras"]["turn"].is_u64() {
            let st=&c.state;
            let foes=st["sides"][1].as_array().map_or(&[][..],Vec::as_slice);
            let compact=foes.len()>1 || st["sides"][0].as_array().is_some_and(|v|v.len()>1);
            for (i,mon) in foes.iter().enumerate() {
                if !mon["pnx"].is_string() {continue}
                let rect=battle_tile_bounds(st,w,false,compact,foes.len(),i,mon);
                if hp_ratio(mon)>0. && hovered(mouse,rect) {
                    let bottom = foes.iter().enumerate().filter(|(_, m)| !m.is_null())
                        .map(|(j, m)| {
                            let [_, y, _, height] = battle_tile_bounds(st, w, false, compact, foes.len(), j, m);
                            y + height
                        }).fold(0.0_f32, f32::max);
                    super::extras::type_chart(host, d, mon, st, rect, mouse, bottom);
                    break;
                }
            }
        }
        if let Some(r) = req.filter(|r| r["forceSwitch"] != true) {
            let over = tiles.iter().find(|(_, rect)| hovered(mouse, *rect)).map(|(b, _)| *b);
            let tile = match over {
                Some(Button::Move(i)) if crate::config::get().moveInspector && crate::battle_api::details(host) => {
                    let mut tile=super::gimmick::tile(r, i, c.gimmick);
                    if tile.is_object(){ tile["attacker"]=r["pnx"].clone(); tile["stats"]=r["stats"].clone(); tile["ability"]=r["ability"].clone(); tile["item"]=r["item"].clone(); }
                    Some(tile)
                },
                _ => None,
            };
            // Keep the screen clear. Details appear only while their key is held.
            let (log_x,log_y,_,log_h)=pane_rect([w,h]);
            let reading_log=hovered(mouse,[log_x,log_y,169.,log_h+9.]);
            super::extras::panel(host, d, &c.state, tile.as_ref(), over == Some(Button::Catch) && crate::battle_api::details(host),reading_log);
        }
    }
    let underlay = |d: &mut dyn DrawContext| {
        let y = switch_y(h);
        blit(d, "battle/selection_underlay", [0.0, 0.0, 1.0, 148.0], [0.0, y, w, 148.0], 0xFFFFFFFF);
        y
    };
    if tiles.iter().any(|(b, _)| matches!(b, Button::Pick(_))) {
        let title = Text::translate("cobblemon.ui.party", vec![]).with_style(style(true, true, None));
        let tw = width_of(host, &title);
        let y = underlay(d);
        text(d, title, w / 2.0, y + 17.0, 1.0, 1.0, true, Some(tw));
        for (button, rect) in &tiles {
            if let Button::Pick(i) = button {
                let data = &c.state["team"][*i]["preview"];
                let width = (w/2.0 - 106.0).min(148.0);
                if width < 52.0 || !hovered(mouse, *rect) || !data.is_object() || !crate::battle_api::details(host) { continue; }
                let mut lines = vec![Text::translate("cobblemon.ui.stats.speed",vec![]).append(Text::literal(format!(" {}",data["speed"])))];
                if let Some(id) = data["ability"].as_str().filter(|id| !id.is_empty()) {
                    lines.push(Text::translate(format!("cobblemon.ability.{id}"),vec![]));
                }
                if crate::config::get().switchDamagePreview { lines.extend(super::extras::switches(&c.state,&c.state["team"][*i])); }
                if let Some(moves) = data["moves"].as_array() {
                    for id in moves.iter().filter_map(Value::as_str) {
                        lines.push(Text::translate(format!("cobblemon.move.{id}"),vec![]));
                    }
                }
                let top = (y + 28.0).max(super::extras::reserved_top(&c.state, h));
                let step = ((h - 28.0 - top) / lines.len() as f32).min(10.0);
                let step=if step<6.0 {
                    lines.truncate(((h-28.-top)/6.).max(0.) as usize);
                    if lines.is_empty(){continue;}
                    6.
                }else{step};
                metal_box(d, [2.0, top, width+4.0, lines.len() as f32*step+4.0], 0xe6303032);
                for (j,line) in lines.into_iter().enumerate() {
                    let scale = (width/width_of(host,&line).max(1.0)).min(step * 0.08);
                    text(d,line,4.0,top+2.0+j as f32*step,scale,1.0,true,None);
                }
            }
        }
    }
    let targets = match (c.sel, req) {
        (Sel::Target(mv), Some(r)) => target_tiles(c, r, mv, [w, h]),
        _ => vec![],
    };
    if let (Sel::Target(_), Some(r)) = (c.sel, req) {
        let title = Text::translate("cobblemon.battle.select_target", vec![]);
        let tw = width_of(host, &title);
        let y = underlay(d);
        let n = c.state["sides"][0].as_array().map_or(1, Vec::len);
        text(d, title, w / 2.0, y + if n == 2 { 25.0 } else { 16.0 }, 1.0, 1.0, true, Some(tw));
        // A move that hits several Pokémon lights all of them up together.
        let hover_multi = targets.iter().any(|(t, r)| t.multi && hovered(mouse, *r));
        for (t, rect) in &targets {
            let hover = if t.multi { hover_multi } else { hovered(mouse, *rect) };
            let me = t.side == 0 && t.digit == digit_of(r["pnx"].as_str().unwrap_or(""), c.state["actorsPerSide"].as_u64().unwrap_or(1));
            target_tile(host, d, c, t, *rect, hover, me);
        }
    }
    if c.sel == Sel::Forfeit && req.is_some() {
        let (x, y) = ((w / 2.0).floor() - 56.0, (h / 2.0).floor() - 22.0);
        blit(d, "interact/request/confirmation_request", [0.0, 0.0, 113.0, 45.0], [x, y, 113.0, 45.0], 0xFFFFFFFF);
        let t = Text::translate("cobblemon.battle.ui.forfeit", vec![]).with_style(style(true, true, None));
        let tw = width_of(host, &t);
        text(d, t, x + 42.0, y + 2.0, 1.0, 1.0, true, Some(tw));
    }
    for (b, r) in tiles {
        let hover = hovered(mouse, r);
        match b {
            Button::Move(i) => move_tile(d, &req.map_or(Value::Null, |q| super::gimmick::tile(q, i, c.gimmick)), r, hover),
            Button::Gimmick(g) => {
                let v = if hover || c.gimmick == Some(g) { super::gimmick::HEIGHT } else { 0.0 };
                blit(d, &format!("battle/battle_gimmick_{g}"), [0.0, v, super::gimmick::WIDTH, super::gimmick::HEIGHT], r, 0xFFFFFFFF);
            }
            Button::Pick(i) => {
                switch_tile(host, d, &c.state["team"][i], r, hover, taken(c, i));
                if let Some(color) = super::extras::switch_color(&c.state, &c.state["team"][i]) {
                    let [x, y, tw, th] = r;
                    for edge in [[x, y, tw, 1.0], [x, y + th - 1.0, tw, 1.0], [x, y, 1.0, th], [x + tw - 1.0, y, 1.0, th]] { d.fill(edge, color); }
                }
            }
            Button::Target(_) => {}
            Button::Back | Button::Unspectate => blit(d, "battle/battle_back", [0.0, if hover { 34.0 } else { 0.0 }, 58.0, 34.0], r, 0xFFFFFFFF),
            Button::Shift => blit(d, "battle/triple_battle_shift", [0.0, if hover { 34.0 } else { 0.0 }, 72.0, 34.0], r, 0xFFFFFFFF),
            Button::Accept | Button::Decline => {
                let name = if b == Button::Accept { "accept" } else { "decline" };
                blit(d, &format!("interact/request/button_request_{name}"), [0.0, if hover { 19.0 } else { 0.0 }, 34.0, 19.0], r, 0xFFFFFFFF);
                blit(d, &format!("interact/request/icon_{name}"), [0.0, 0.0, 21.0, 26.0], [r[0] + 12.0, r[1] + 3.5, 10.5, 13.0], 0xFFFFFFFF);
            }
            Button::Fight | Button::Switch | Button::Catch | Button::Run | Button::Forfeit => {
                let (tex, label) = match b {
                    Button::Fight => ("battle_menu_fight", "fight"),
                    Button::Switch => ("battle_menu_switch", "switch"),
                    Button::Catch => ("battle_menu_bag", "capture"),
                    Button::Run => ("battle_menu_run", "run"),
                    _ => ("battle_menu_forfeit", "forfeit"),
                };
                blit(d, &format!("battle/{tex}"), [0.0, if hover { 26.0 } else { 0.0 }, 90.0, 26.0], r, 0xFFFFFFFF);
                let t = Text::translate(format!("cobblemon.battle.ui.{label}"), vec![]);
                text(d, t, r[0] + 6.0, r[1] + 8.0, 1.0, 1.0, true, None);
            }
        }
    }
}

/// BattleTargetSelection.TargetTile.render.
fn target_tile(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Client, t: &Tgt, [x, y, ..]: [f32; 4], hover: bool, me: bool) {
    let mon = &c.state["sides"][t.side][t.digit - 1];
    let selectable = t.pick.is_some() || t.multi;
    let opacity = if selectable { 1.0 } else { 0.5 };
    if selectable {
        blit(d, "battle/target_select", [0.0, if hover { 33.0 } else { 0.0 }, 93.0, 33.0], [x, y, 93.0, 33.0], 0xFFFFFFFF);
    } else {
        blit(d, "battle/target_select_disabled", [0.0, 0.0, 93.0, 33.0], [x, y, 93.0, 33.0], 0xFFFFFFFF);
    }
    let n = c.state["sides"][0].as_array().map_or(1, Vec::len);
    let pos = if t.side == 0 { t.digit - 1 } else { n - t.digit };
    if selectable && hover {
        // The arrow points at the tile from outside the row, bobbing with the role throbbers.
        let off = (seconds() * std::f32::consts::TAU).sin() + 1.0;
        let (tex, [ax, ay], [aw, ah]) = if pos == 0 {
            ("right", [x - 7.0 + off, y + 13.0], [5.0, 8.5])
        } else if pos == n - 1 {
            ("left", [x + 93.0 + 3.0 - off, y + 13.0], [5.0, 8.5])
        } else if t.side == 0 {
            ("up", [x + 93.0 / 2.0 - 4.0, y + 33.0 + 3.0 - off], [8.5, 5.0])
        } else {
            ("down", [x + 93.0 / 2.0 - 4.0, y - 7.0 + off], [8.5, 5.0])
        };
        blit(d, &format!("battle/arrow_pointer_{tex}"), [0.0, 0.0, aw * 2.0, ah * 2.0], [ax, ay, aw, ah], 0xFFFFFFFF);
    }
    if hp_ratio(mon) <= 0.0 {
        return;
    }
    let species = mon["species"].as_str().unwrap_or("");
    // drawProfilePokemon from (TARGET_WIDTH - 12.5 - 2, 5) at 2.5 * 4.5, turned (13, 35, 0), animated, unscissored
    let at = [x + 93.0 - 12.5 - 2.0, y + 5.0];
    let place = crate::render::GuiPlace { clip: [at[0] - 20.0, at[1] - 26.0, at[0] + 20.0, at[1] + 30.0], at, frame: crate::party::client::slot_frame(2.5 * 4.5), animate: true };
    crate::party::client::mon_model(d, mon, place);
    let hue = rgb_of(mon["hue"].as_u64().unwrap_or(0xFAFAFA) as u32);
    let stage = role_stage();
    if !me || stage != 4.0 {
        let v = if me { stage * 3.0 } else { 9.0 };
        blit(d, "battle/battle_info_role", [0.0, v, 27.0, 3.0], [x + 6.0, y + 1.0, 27.0, 3.0], argb(hue, 1.0));
    }
    let big = |t: Text| t.with_style(style(true, true, None));
    text(d, big(Text::translate("cobblemon.ui.lv", vec![])), x + 5.0, y + 8.0, 1.0, opacity, true, None);
    text(d, big(Text::literal(mon["level"].to_string())), x + 18.0, y + 8.0, 1.0, opacity, true, None);
    let name = big(Text::translate(format!("cobblemon.species.{species}.name"), vec![]));
    let name_w = width_of(host, &name);
    text(d, name, x + 5.0, y + 15.0, 1.0, opacity, true, None);
    if let Some((g, col)) = gender_mark(mon) {
        text(d, Text::literal(g).with_style(style(true, true, Some(col))), x + 6.0 + name_w, y + 15.0, 1.0, opacity, true, None);
    }
    blit(d, "battle/target_select_role", [0.0, 0.0, 82.0, 3.0], [x + 4.0, y + 29.0, 82.0, 3.0], argb(hue, 1.0));
    text(d, Text::literal(mon["actor"].as_str().unwrap_or("")), x + 3.0, y + 26.0, 0.5, opacity, true, None);
}

/// BattleMoveSelection.MoveTile.render.
fn move_tile(d: &mut dyn DrawContext, m: &Value, [x, y, ..]: [f32; 4], hover: bool) {
    let usable = usable_move(m);
    let opacity = if usable { 1.0 } else { 0.5 };
    let kind = m["type"].as_str().unwrap_or("normal");
    let (ti, &(_, hue)) = TYPES.iter().enumerate().find(|(_, t)| t.0 == kind).unwrap_or((0, &TYPES[0]));
    blit(d, "battle/battle_move", [0.0, if usable && hover { 24.0 } else { 0.0 }, 92.0, 24.0], [x, y, 92.0, 24.0], argb(hue, opacity));
    blit(d, "battle/battle_move_overlay", [0.0, 0.0, 92.0, 24.0], [x, y, 92.0, 24.0], 0xFFFFFFFF);
    // TypeIcon and MoveCategoryIcon, both at half scale.
    blit(d, "types", [36.0 * ti as f32, 0.0, 36.0, 36.0], [x - 9.0, y + 2.0, 18.0, 18.0], 0xFFFFFFFF);
    let cat = match m["category"].as_str() {
        Some("physical") => 0.0,
        Some("special") => 1.0,
        _ => 2.0,
    };
    blit(d, "categories", [0.0, 16.0 * cat, 24.0, 16.0], [x + 48.0, y + 14.5, 12.0, 8.0], 0xFFFFFFFF);
    let id = m["id"].as_str().unwrap_or("");
    let name = Text::translate(format!("cobblemon.move.{id}"), vec![]).with_style(style(true, true, None));
    text(d, name, x + 17.0, y + 2.0, 1.0, opacity, true, None);
    let (pp, max) = (m["pp"].as_u64().unwrap_or(0), m["maxpp"].as_u64().unwrap_or(0));
    let color = if pp == 0 { Some("red") } else if pp * 2 <= max { Some("gold") } else { None };
    let s = format!("{pp}/{max}");
    let width = d.text_width(&s) + s.len() as f32; // bold adds a pixel a glyph
    text(d, Text::literal(s).with_style(style(true, true, color)), x + 75.0, y + 14.0, 1.0, 1.0, false, Some(width));
}

/// BattleSwitchPokemonSelection's top: centred on a tall screen, else above the action rows.
fn switch_y(h: f32) -> f32 {
    if h > 304.0 { h / 2.0 - 74.0 } else { h - 226.0 }
}

/// BattleSwitchPokemonSelection.SwitchTile.render; `taken` when another slot is already switching to it.
fn switch_tile(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, [x, y, ..]: [f32; 4], hover: bool, taken: bool) {
    let (hp, max) = (m["hp"].as_f64().unwrap_or(0.0) as f32, m["maxhp"].as_f64().unwrap_or(1.0).max(1.0) as f32);
    let (fainted, in_battle) = (hp <= 0.0, m["active"] == true || taken);
    let opacity = if fainted || in_battle { 0.7 } else { 1.0 };
    let tex = if fainted { "battle/party_select_disabled" } else { "battle/party_select" };
    let v = if (hover && !fainted) || in_battle { 29.0 } else { 0.0 };
    blit(d, tex, [0.0, v, 94.0, 29.0], [x, y, 94.0, 29.0], argb(0xFFFFFF, opacity));
    let species = m["species"].as_str().unwrap_or("");
    // drawProfilePokemon from (SELECT_WIDTH - 12.5 - 4, -1) at 2.5 * 4.5, turned (13, 35, 0), animated, unscissored
    let at = [x + 94.0 - 12.5 - 4.0, y - 1.0];
    let place = crate::render::GuiPlace { clip: [at[0] - 20.0, at[1] - 26.0, at[0] + 20.0, at[1] + 30.0], at, frame: crate::party::client::slot_frame(2.5 * 4.5), animate: true };
    crate::party::client::mon_model(d, m, place);
    blit(d, &crate::party::client::ball_tex(m), [0.0, 0.0, 18.0, 22.0], [x + 85.0, y - 3.0, 9.0, 11.0], argb(0xFFFFFF, opacity));
    let big = |t: Text| t.with_style(style(true, true, None));
    text(d, big(Text::translate("cobblemon.ui.lv", vec![])), x + 5.0, y + 4.0, 1.0, opacity, true, None);
    text(d, big(Text::literal(m["level"].to_string())), x + 18.0, y + 4.0, 1.0, opacity, true, None);
    let name = big(Text::translate(format!("cobblemon.species.{species}.name"), vec![]));
    let name_w = width_of(host, &name);
    text(d, name, x + 5.0, y + 11.0, 1.0, opacity, true, None);
    if let Some((g, col)) = gender_mark(m) {
        text(d, Text::literal(g).with_style(style(true, true, Some(col))), x + 6.0 + name_w, y + 11.0, 1.0, opacity, true, None);
    }
    let ratio = (hp / max).clamp(0.0, 1.0);
    d.fill([x + 1.0, y + 22.0, ratio * 90.0, 1.0], argb(0xFFFFFF, opacity));
    let s = format!("{}/{}", hp as u32, max as u32);
    let width = d.text_width(&s);
    text(d, Text::literal(s), x + 14.0, y + 24.5, 0.5, opacity, true, Some(width));
}

/// A battle log line as the server sent it: {k: key, a: [{k} | {l}], c: color}.
pub fn log_text(v: &Value, viewer:Option<usize>) -> Text {
    let args = v["a"].as_array().map_or(vec![], |a| {
        a.iter().map(|x| {
            let t=x["k"].as_str().map_or_else(|| Text::literal(x["l"].as_str().unwrap_or("")), |k| Text::translate(k, vec![]));
            match viewer.and_then(|side|log::color(x,side)){
                Some(color)=>t.with_style(style(false,false,Some(color))),
                None=>t,
            }
        }).collect()
    });
    let t = Text::translate(v["k"].as_str().unwrap_or(""), args);
    match v["c"].as_str() {
        Some(c) => t.with_style(style(false, false, Some(c))),
        None => t,
    }
}

mod log;

/// BattleGUI makes a new BattleMessagePane each time it opens: it replays the log from the top, following it down.
fn new_pane(c: &mut Client) {
    (c.log_scroll, c.log_lines, c.log_drag) = (0.0, 0, (false, false));
}

/// BattleMessagePane's place: (x, frame y, list y, list height); the list is TEXT_BOX_WIDTH (153) wide.
fn pane_rect([w, h]: [f32; 2]) -> (f32, f32, f32, f32) {
    let expanded = LOG_EXPANDED.load(Ordering::Relaxed);
    let fy = h - (30.0 + if expanded { 101.0 } else { 55.0 });
    (w - 181.0, fy, fy + 6.0, if expanded { 92.0 } else { 46.0 })
}

/// AbstractSelectionList.getMaxScroll for `n` rows of 10 in a list `lh` tall.
fn pane_max(n: usize, lh: f32) -> f32 {
    (n as f32 * 10.0 - (lh - 4.0)).max(0.0)
}

/// BattleMessagePane (an ObjectSelectionList of wrapped lines, 10 px each): its frame at the bottom right, the
/// list cut to the text box with the in-world list background and the vanilla scroller, following new lines while
/// scrolled to within 10 px of the bottom.
fn message_pane(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &mut Client, size: [f32; 2]) {
    let (x, fy, ly, lh) = pane_rect(size);
    let expanded = LOG_EXPANDED.load(Ordering::Relaxed);
    let (tex, fh) = if expanded { ("battle/battle_log_expanded", 101.0) } else { ("battle/battle_log", 55.0) };
    blit(d, tex, [0.0, 0.0, 169.0, fh], [x, fy, 169.0, fh], 0xFFFFFFFF);
    let entries = c.state["log"].as_array().map_or(&[][..], |a| &a[..]);
    let lines = log::rows(host, &c.state, entries);
    if lines.len() > c.log_lines && pane_max(c.log_lines, lh) - c.log_scroll < 10.0 {
        c.log_scroll = pane_max(lines.len(), lh);
    }
    c.log_lines = lines.len();
    c.log_scroll = c.log_scroll.clamp(0.0, pane_max(lines.len(), lh));
    if d.push_clip([x + 5.0, ly, 153.0, lh]).is_err() {
        return;
    }
    let mut bg = vec![];
    crate::config_screen::tile(&mut bg, "gui/inworld_menu_list_background", [x, ly, 153.0, lh], [x + 153.0, ly + lh + c.log_scroll.floor()], 32);
    let _ = d.gui_paint(&bg);
    for (i, l) in lines.iter().enumerate() {
        let top = ly + 4.0 - c.log_scroll.floor() + 10.0 * i as f32;
        if top + 10.0 >= ly && top <= ly + lh {
            if l.1 != log::Kind::Normal {
                log::paint(host,d,l,x+5.,top-3.);
                continue;
            }
            // getRowLeft (+4): x + 153 / 2 - 146 / 2 + 2 + 4.
            let _ = d.gui_paint(&[GuiDraw::Text { text: l.0.clone(), x: (x + 9.0) as i32, y: (top - 2.0) as i32, color: 0xFFFFFFFF, shadow: false }]);
        }
    }
    crate::commands::editor::scrollbar(d, [x, ly, 153.0, lh], lines.len() as f32 * 10.0, c.log_scroll, x + 154.0);
    let _ = d.pop_clip();
}

/// BattleMessagePane.mouseClicked: the expand toggle, and a press on the scroller starts dragging it.
fn pane_click(c: &mut Client, [mx, my]: [f32; 2]) {
    let (x, fy, ly, lh) = pane_rect(c.size);
    let toggle_y = fy + if LOG_EXPANDED.load(Ordering::Relaxed) { 92.0 } else { 46.0 };
    if mx > x + 160.0 && mx < x + 165.0 && my > toggle_y && my < toggle_y + 5.0 {
        LOG_EXPANDED.fetch_xor(true, Ordering::Relaxed);
    }
    let on_list_y = my >= ly && my < ly + lh;
    c.log_drag = (on_list_y && mx >= x + 154.0 && mx < x + 157.0, mx >= x + 154.0 && mx < x + 160.0);
}

/// The wheel over the pane's list: half a row per notch.
pub fn scroll(mouse: [f32; 2], amount: f64) {
    with(|c| {
        let (x, _, ly, lh) = pane_rect(c.size);
        if hovered(mouse, [x, ly, 153.0, lh]) {
            c.log_scroll = (c.log_scroll - amount as f32 * 5.0).clamp(0.0, pane_max(c.log_lines, lh));
        } else if (c.state["extras"]["turn"].is_u64() || c.state["odds"].is_array() || crate::config::get().moveInspector) && mouse[0] < x && amount != 0.0 {
            super::extras::scroll(amount);
        }
    })
}

/// A drag of the pane's scroller: BattleMessagePane.mouseDragged adds the mouse's move, then
/// AbstractSelectionList.mouseDragged adds it again scaled to the scroller's travel.
pub fn drag(mouse: [f32; 2], dy: f32) -> bool {
    with(|c| {
        let (own, list) = c.log_drag;
        if !own && !list {
            return false;
        }
        let (_, _, ly, lh) = pane_rect(c.size);
        let max = pane_max(c.log_lines, lh);
        let rows = c.log_lines as f32 * 10.0;
        // BattleMessagePane adds the raw move on its 3 px band, then the list scales it on its 6 px one.
        for (on, scaled) in [(own, false), (list, true)] {
            if !on {
                continue;
            }
            let step = if scaled {
                let len = (lh * lh / rows.max(1.0)).floor().clamp(32.0, lh - 8.0);
                dy * (max.max(1.0) / (lh - len)).max(1.0)
            } else {
                dy
            };
            c.log_scroll = if mouse[1] < ly { 0.0 } else if mouse[1] > ly + lh { max } else { (c.log_scroll + step).clamp(0.0, max) };
        }
        true
    })
}

/// A click on BattleGUI; true when it hit a tile.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|c| {
        pane_click(c, mouse);
        let Some((b, _)) = buttons(c, c.size).into_iter().find(|(_, r)| hovered(mouse, *r)) else { return false };
        let req = current(c).map(|(_, r)| r.clone()).unwrap_or_default();
        match b {
            Button::Fight => {
                c.sel = Sel::Fight;
                c.gimmick = None;
            }
            Button::Gimmick(g) => c.gimmick = super::gimmick::toggle(c.gimmick, g),
            Button::Switch => c.sel = Sel::Switch,
            // Against a trainer NPC only: a duel between players always asks.
            Button::Forfeit if c.state["npc"] == true && c.state["extras"]["turn"].is_u64() && crate::config::get().battleInstantForfeit => {
                c.outbox.push("forfeit".into());
                c.sent = true;
            }
            Button::Forfeit => c.sel = Sel::Forfeit,
            Button::Decline => c.sel = Sel::General,
            Button::Back => match c.sel {
                Sel::General => take_back(c),
                Sel::Target(_) => {
                    c.sel = Sel::Fight;
                    c.gimmick = None;
                }
                _ => c.sel = Sel::General,
            },
            Button::Pick(i) => {
                let m = &c.state["team"][i];
                if m["active"] != true && m["hp"].as_u64().unwrap_or(0) > 0 && !taken(c, i) {
                    answer(c, format!("switch {}", i + 1));
                }
            }
            Button::Move(i) => {
                if usable_move(&super::gimmick::tile(&req, i, c.gimmick)) {
                    // BattleMoveSelection: singles answer at once, bigger fields pick a target first.
                    if c.state["sides"][0].as_array().map_or(1, Vec::len) <= 1 {
                        let g = super::gimmick::response_id(&req, c.gimmick).map_or(String::new(), |g| format!(" {g}"));
                        answer(c, format!("move {}{g}", i + 1));
                    } else {
                        c.sel = Sel::Target(i);
                    }
                }
            }
            Button::Target(j) => {
                let Sel::Target(mv) = c.sel else { return true };
                let tiles = target_tiles(c, &req, mv, c.size);
                let g = super::gimmick::response_id(&req, c.gimmick).map_or(String::new(), |g| format!(" {g}"));
                if let Some((t, _)) = tiles.get(j) {
                    match (&t.pick, t.multi) {
                        (Some(p), _) => answer(c, format!("move {} {p}{g}", mv + 1)),
                        (None, true) => answer(c, format!("move {}{g}", mv + 1)),
                        _ => {}
                    }
                }
            }
            Button::Shift => answer(c, "shift".into()),
            // ForfeitConfirmationSelection: the whole side gives up; the other slots pass.
            Button::Accept => {
                c.outbox.push("forfeit".into());
                c.sent = true;
                c.sel = Sel::General;
            }
            Button::Unspectate => {
                c.outbox.push("unspectate".into());
                c.state = serde_json::json!({ "active": false });
                ACTIVE.store(false, Ordering::Relaxed);
            }
            // BattleGeneralActionSelection's Run and Catch: say how to flee / throw a ball, and minimise.
            Button::Run | Button::Catch => {
                c.outbox.push(if b == Button::Run { "run" } else { "capture" }.into());
                c.close = true;
            }
        }
        true
    })
}

/// Cobblemon's BattleGUI covers the chat (1.21's screens draw over the HUD); here the HUD chat would draw over the
/// buttons, so it hides while BattleGUI is open.
pub fn hide_chat(host: &dyn ClientHost, ev: &mut mod_api::GuiLayerPreEvent<'_>) {
    if ev.layer == "minecraft:chat" && host.mod_screen() == Some(MOD) {
        ev.cancelled = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn picks(v: &[Tgt]) -> Vec<(usize, usize, Option<&str>, bool)> {
        v.iter().map(|t| (t.side, t.digit, t.pick.as_deref(), t.multi)).collect()
    }

    #[test]
    fn odds_shortcut_respects_chat_and_registered_keys() {
        assert!(!allow_odds_toggle(false,false,false));
        assert!(!allow_odds_toggle(true,false,true));
        assert!(!allow_odds_toggle(false,true,true));
        assert!(allow_odds_toggle(true,false,false));
        assert!(allow_odds_toggle(false,true,false));
    }

    #[test]
    fn steps_follow_the_menu_grid_and_stop_at_its_edges() {
        use mod_api::ScreenDirection as D;
        let r = |x: f32, y: f32| [x, y, 90.0, 26.0];
        let tiles = [(Button::Fight, r(12.0, 200.0)), (Button::Switch, r(105.0, 200.0)), (Button::Catch, r(12.0, 229.0)), (Button::Run, r(105.0, 229.0))];
        let go = |from, dir| neighbour(&tiles, from, dir);
        assert_eq!((go(0, D::Right), go(0, D::Down), go(3, D::Up), go(3, D::Left)), (1, 2, 1, 2));
        assert_eq!((go(0, D::Up), go(0, D::Left), go(3, D::Down), go(3, D::Right)), (0, 0, 3, 3));
    }

    #[test]
    fn moving_the_pointer_ends_menu_focus() {
        let mut c = Client { state: json!({ "spectating": true }), size: [400.0, 300.0], focus: Some((Button::Fight, [5.0, 5.0])), ..Default::default() };
        assert_eq!(focus_point(&mut c, [5.0, 5.0]), [26.5, 276.5]);
        assert_eq!(c.focus, Some((Button::Unspectate, [5.0, 5.0])));
        assert_eq!(focus_point(&mut c, [6.0, 5.0]), [6.0, 5.0]);
        assert_eq!(c.focus, None);
    }

    #[test]
    fn targets() {
        let full = [true, true, true];
        // Triples, left slot: "normal" reaches the ally beside it and the two foes across (getAdjacent).
        let t = target_options([&full, &full], 3, 1, "normal");
        let chosen: Vec<_> = t.iter().filter_map(|t| t.pick.clone().map(|p| (t.side, p))).collect();
        assert_eq!(chosen, vec![(0, "-2".to_owned()), (1, "+2".to_owned()), (1, "+3".to_owned())]);
        // "any" reaches everyone but itself.
        assert_eq!(target_options([&full, &full], 3, 1, "any").iter().filter(|t| t.pick.is_some()).count(), 5);
        // Earthquake-like moves can't be aimed and hit every neighbour.
        let eq = target_options([&full[..2], &full[..2]], 2, 1, "allAdjacent");
        assert_eq!(picks(&eq), vec![(0, 1, None, false), (0, 2, None, true), (1, 1, None, true), (1, 2, None, true)]);
        // An empty position has no tile.
        assert_eq!(target_options([&[true, false], &[true, true]], 2, 1, "adjacentAlly").iter().filter(|t| t.pick.is_some()).count(), 0);
        assert_eq!(digit_of("p3a", 2), 2);
        assert_eq!(digit_of("p2c", 1), 3);
    }

    #[test]
    fn answers() {
        let mut c = Client::default();
        c.state = json!({ "active": true, "mustChoose": true, "requests": [
            { "pnx": "p1a", "moves": [] }, { "pnx": "p1b", "pass": true }, { "pnx": "p1c", "moves": [] }
        ]});
        sync_requests(&mut c);
        assert_eq!(c.answers, vec![None, Some("pass".into()), None]);
        answer(&mut c, "move 1 +2".into());
        assert_eq!(current(&c).map(|(i, _)| i), Some(2));
        take_back(&mut c);
        assert_eq!(current(&c).map(|(i, _)| i), Some(0));
        answer(&mut c, "move 2 -2".into());
        answer(&mut c, "switch 4".into());
        assert_eq!(c.outbox, vec!["choose move 2 -2, pass, switch 4".to_owned()]);
        assert!(current(&c).is_none());
        // One slot keeps the wild battle's plain form.
        let mut w = Client::default();
        w.state = json!({ "active": true, "mustChoose": true, "requests": [{ "pnx": "p1a", "moves": [] }] });
        sync_requests(&mut w);
        answer(&mut w, "move 3".into());
        assert_eq!(w.outbox, vec!["move 3".to_owned()]);
        // A bag item takes the first open slot once, and survives the back button.
        let mut b = Client::default();
        b.state = json!({ "active": true, "mustChoose": true, "requests": [{ "pnx": "p1a", "moves": [] }, { "pnx": "p1b", "moves": [] }] });
        sync_requests(&mut b);
        b.state["forcedPasses"] = json!(1);
        sync_requests(&mut b);
        sync_requests(&mut b);
        assert_eq!(b.answers, vec![Some("forcepass".into()), None]);
        take_back(&mut b);
        answer(&mut b, "move 1 +1".into());
        assert_eq!(b.outbox, vec!["choose forcepass, move 1 +1".to_owned()]);
    }
}

#[test]
fn arrows_and_enter_drive_the_battle_menus() {
    use mod_api::{ScreenAction as A, ScreenDirection as D};
    assert!(matches!(key_action("key.keyboard.right"), Some(A::Navigate(D::Right))));
    assert!(matches!(key_action("key.keyboard.enter"), Some(A::Activate)));
    assert!(key_action("key.keyboard.r").is_none());
}
