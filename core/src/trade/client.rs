//! TradeGUI with its PartySlots and
//! TradeButton, at Cobblemon's coordinates, in the shared "cobblemon" mod screen.
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, SoundPlay, SoundRef, Text};
use serde_json::Value;

use crate::battle::ui::{blit, hovered, style, text, TYPES};
use crate::items::client::item_icon;
use crate::party::client::{gender, mon_model, slot_frame};

const MOD: &str = "cobblemon";
const WHITE: u32 = 0xFFFFFFFF;
const BASE: [f32; 2] = [293.0, 212.0];
const SLOT: f32 = 25.0;
const READY_PROGRESS_LIMIT: u32 = 6;
const ANIMATION_FRAMES: u32 = 13;
const ARROWS_FRAMES: u32 = 18;
const BUFFER: u32 = 3;
const REVERSE_TICK: u32 = ANIMATION_FRAMES + BUFFER + ARROWS_FRAMES;
const MAX_PROGRESS: u32 = REVERSE_TICK + ANIMATION_FRAMES + BUFFER;
const CRY_BUFFER: u32 = 7;
const STATS: [&str; 6] = ["hp", "atk", "def", "sp_atk", "sp_def", "speed"];

#[derive(Default)]
struct Trade {
    me: String,
    name: String,
    mine: Vec<Value>,
    theirs: Vec<Value>,
    my_offer: Option<Value>,
    their_offer: Option<Value>,
    /// trade.acceptedOppositeOffer / oppositeAcceptedMyOffer.
    accepted: bool,
    their_accepted: bool,
    ticks: u32,
    protective: u32,
    pointer: i32,
    pointer_up: bool,
    ready: u32,
    processing: bool,
    initiator: bool,
    progress: u32,
    sound: Option<SoundRef>,
}

enum Screen {
    Trade(Box<Trade>),
}

#[derive(Default)]
struct State {
    screen: Option<Screen>,
    opening: bool,
    size: [f32; 2],
    ticks: u32,
    close: bool,
    outbox: Vec<String>,
    sounds: Vec<&'static str>,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

fn show(s: &mut State, screen: Screen) {
    *s = State { screen: Some(screen), opening: true, outbox: std::mem::take(&mut s.outbox), ..Default::default() };
}

fn uuid(m: &Option<Value>) -> Option<&str> {
    m.as_ref().and_then(|m| m["uuid"].as_str())
}

pub struct SyncHandler;

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        with(|s| {
            match v["t"].as_str().unwrap_or("") {
                "started" => {
                    let t = Trade { me: v["me"].as_str().unwrap_or("").into(), name: v["name"].as_str().unwrap_or("").into(), mine: list("mine"), theirs: list("theirs"), ..Default::default() };
                    return show(s, Screen::Trade(Box::new(t)));
                }
                _ => {}
            }
            let Some(Screen::Trade(t)) = &mut s.screen else { return };
            match v["t"].as_str().unwrap_or("") {
                // setOfferedPokemon
                "offer" => {
                    t.protective = 20;
                    let p = Some(v["pokemon"].clone()).filter(|p| !p.is_null());
                    if v["mine"] == true {
                        t.my_offer = p;
                    } else {
                        t.their_offer = p;
                        t.accepted = false;
                    }
                }
                "accepted" => {
                    t.accepted = v["mine"] == true;
                    if t.their_accepted != (v["theirs"] == true) {
                        t.their_accepted = !t.their_accepted;
                        t.ticks = 0;
                        t.ready = 0;
                    }
                }
                "process" => {
                    t.processing = true;
                    t.initiator = v["initiator"] == true;
                    t.progress = 0;
                }
                "completed" => {
                    let (a, b) = (v["mine"].as_str().unwrap_or(""), v["theirs"].as_str().unwrap_or(""));
                    let (Some(i), Some(j)) = (t.mine.iter().position(|m| m["uuid"] == a), t.theirs.iter().position(|m| m["uuid"] == b)) else {
                        s.outbox.push("cancel".into());
                        s.close = true;
                        return;
                    };
                    std::mem::swap(&mut t.mine[i], &mut t.theirs[j]);
                    t.their_accepted = false;
                    s.outbox.push(format!("update {b}"));
                }
                "cancelled" => {
                    t.processing = false;
                    s.close = true;
                }
                _ => {}
            }
        });
        Ok(())
    }
}

/// The interact wheel's trade button (OfferTradePacket, or accepting their request).
pub fn offer(entity: u64) {
    with(|s| s.outbox.push(format!("trade {entity}")));
}

pub fn open() -> bool {
    with(|s| s.screen.is_some())
}

/// TradeGUI.tick plus opening and closing the screen and sending what was clicked.
pub fn client_tick(host: &mut dyn ClientHost) {
    let (open, close, out, sounds, stop) = with(|s| {
        let mut out = std::mem::take(&mut s.outbox);
        let sounds = std::mem::take(&mut s.sounds);
        let Some(screen) = &mut s.screen else { return (false, false, out, sounds, None) };
        s.ticks += 1;
        let open = std::mem::take(&mut s.opening);
        let escaped = s.ticks > 2 && host.mod_screen() != Some(MOD);
        let close = std::mem::take(&mut s.close) || escaped;
        let Screen::Trade(t) = screen;
        if escaped && !out.iter().any(|m| m == "cancel") {
            out.push("cancel".into());
        }
        if close {
            let stop = t.sound.take();
            s.screen = None;
            return (open, !escaped, out, sounds, stop);
        }
        t.ticks += 1;
        t.protective = t.protective.saturating_sub(1);
        let mut sounds = sounds;
        if t.processing {
            if t.progress == 0 {
                sounds.push("gui.trade");
            }
            t.progress += 1;
            if t.my_offer.is_some() && t.their_offer.is_some() && t.progress == REVERSE_TICK && t.initiator {
                out.push("perform".into());
            }
            if t.progress > MAX_PROGRESS + CRY_BUFFER {
                t.processing = false;
                t.ticks = 0;
                t.ready = 0;
                t.progress = 0;
                t.sound = None;
            }
        }
        if t.ticks % 6 == 0 {
            t.pointer_up = !t.pointer_up;
        }
        if t.ticks % 3 == 0 {
            t.pointer += if t.pointer_up { 1 } else { -1 };
        }
        if t.ticks % 6 == 0 {
            t.ready = if t.ready == READY_PROGRESS_LIMIT { 0 } else { t.ready + 1 };
        }
        (open, false, out, sounds, None)
    });
    if open {
        host.mod_screen_open(MOD);
    }
    if close {
        host.mod_screen_close(MOD);
    }
    if let Some(sound) = stop {
        sound.stop(host);
    }
    for s in sounds {
        let r = host.play_local_sound(&SoundPlay::ui(&format!("cobblemon:{s}")), 0);
        if s == "gui.trade" {
            with(|st| if let Some(Screen::Trade(t)) = &mut st.screen { t.sound = r });
        }
    }
    for msg in out {
        let _ = host.send_payload_to_server(&PayloadId(super::ACTION.into()), PayloadBytes(msg.into_bytes()));
    }
}

// ---- TradeGUI -------------------------------------------------------------------------------------------------

fn origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - BASE[0]) / 2.0).floor(), ((h - BASE[1]) / 2.0).floor())
}

/// The party slots: ours from (9, 38), theirs from (230, 30), odd ones a column right and 8 up (ours) or down.
fn slot_rect(x: f32, y: f32, i: usize, opposing: bool) -> [f32; 4] {
    let (mut sx, mut sy) = if opposing { (x + 230.0, y + 30.0) } else { (x + 9.0, y + 38.0) };
    if i > 0 {
        let odd = i % 2 == 1;
        sx += if odd { SLOT + 4.0 } else { 0.0 };
        sy += (SLOT + 4.0) * ((i - i % 2) / 2) as f32 + if !odd { 0.0 } else if opposing { 8.0 } else { -8.0 };
    }
    [sx, sy, SLOT, SLOT]
}

fn trade_button(x: f32, y: f32) -> [f32; 4] {
    [x + 120.0, y + 119.0, 53.0, 14.0]
}

fn exit_button(x: f32, y: f32) -> [f32; 4] {
    [x + 265.0, y + 6.0, 26.0, 13.0]
}

fn tradeable(m: &Value) -> bool {
    m["tradeable"] != false
}

fn can_accept(t: &Trade) -> bool {
    t.my_offer.is_some() && t.their_offer.is_some() && t.protective == 0 && !t.processing
}

fn tr(k: impl Into<String>) -> Text {
    Text::translate(k.into(), vec![])
}

fn big(t: Text) -> Text {
    t.with_style(style(true, true, None))
}

fn bold(t: Text) -> Text {
    t.with_style(style(true, false, None))
}

/// drawScaledText with `centered`: the unscaled width as drawn (bold adds a pixel a glyph).
fn centred(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, is_bold: bool, x: f32, y: f32, scale: f32, shadow: bool) {
    let w = host.text_string(&t).map_or(0.0, |s| d.text_width(&s) + if is_bold { s.chars().count() as f32 } else { 0.0 });
    text(d, t, x, y, scale, 1.0, shadow, Some(w));
}

fn type_small(d: &mut dyn DrawContext, t: &str, x: f32, y: f32) {
    let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0) as f32;
    blit(d, "types_small", [18.0 * i, 0.0, 18.0, 18.0], [x, y, 9.0, 9.0], WHITE);
}

/// PartySlot.renderWidget.
fn party_slot(host: &dyn ClientHost, d: &mut dyn DrawContext, m: Option<&Value>, r: [f32; 4], selected: bool, pointer: i32, hover: bool) {
    let [x, y, ..] = r;
    if hover && m.is_none_or(tradeable) {
        blit(d, "trade/trade_party_slot_hover", [0.0, 0.0, SLOT, SLOT], r, WHITE);
    }
    let Some(m) = m else { return };
    // PartySlot: from the slot's top middle 1 down, its scissor commented out
    let clip = [x - 6.0, y - 24.0, x + SLOT + 6.0, y + SLOT + 4.0];
    mon_model(d, m, crate::render::GuiPlace { clip, at: [x + SLOT / 2.0, y + 1.0], frame: slot_frame(2.5 * 4.5), animate: true });
    text(d, Text::translate("cobblemon.ui.lv.number", vec![Text::literal(m["level"].to_string())]), x + 1.0, y + 1.0, 0.5, 1.0, true, None);
    let icon = match m["gender"].as_str() {
        Some("M") => Some("pc/gender_icon_male"),
        Some("F") => Some("pc/gender_icon_female"),
        _ => None,
    };
    if let Some(icon) = icon {
        blit(d, icon, [0.0, 0.0, 6.0, 8.0], [x + 21.0, y + 1.0, 3.0, 4.0], WHITE);
    }
    if !tradeable(m) {
        blit(d, "trade/trade_slot_icon_locked", [0.0, 0.0, 20.0, 20.0], [x + 8.0, y + 8.0, 10.0, 10.0], WHITE);
    }
    if selected {
        blit(d, "pc/pc_pointer", [0.0, 0.0, 11.0, 8.0], [x + 10.0, y - 3.0 - pointer as f32 * 0.5, 5.5, 4.0], WHITE);
    }
    item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [x + 16.0, y + 16.0], 8.0);
}

/// TradeGUI.renderPokemonInfo.
fn pokemon_info(host: &dyn ClientHost, d: &mut dyn DrawContext, m: Option<&Value>, opposing: bool, x: f32, y: f32) {
    let o = |a: f32, b: f32| if opposing { a } else { b };
    let spacer_v = o(12.0, 0.0);
    let spacer_at = [x + o(153.0, 73.0), y + 113.5, 67.0, 6.0];
    let Some(m) = m else {
        blit(d, "trade/type_spacer", [0.0, spacer_v, 134.0, 12.0], spacer_at, WHITE);
        return;
    };
    let lx = o(117.0, 0.0);
    text(d, big(tr("cobblemon.ui.lv")), x + 76.0 + lx, y + 1.5, 1.0, 1.0, true, None);
    text(d, big(Text::literal(m["level"].to_string())), x + 89.0 + lx, y + 1.5, 1.0, 1.0, true, None);
    let nx = o(75.0, 0.0);
    blit(d, &crate::party::client::ball_tex(m), [0.0, 0.0, 18.0, 22.0], [x + 73.5 + nx, y + 12.0, 8.0, 9.8], WHITE);
    text(d, big(crate::party::client::display_name(m)), x + 82.0 + nx, y + 11.5, 1.0, 1.0, true, None);
    if let Some((sym, col, _)) = gender(m) {
        text(d, Text::literal(sym).with_style(style(true, true, Some(col))), x + 139.0 + nx, y + 11.5, 1.0, 1.0, true, None);
    }
    item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [x + o(227.0, 50.0), y + 125.0], 16.0);
    if m["shiny"] == true {
        blit(d, "summary/icon_shiny", [0.0, 0.0, 16.0, 16.0], [x + o(213.5, 71.5), y + 33.5, 8.0, 8.0], WHITE);
    }
    let types: Vec<&str> = m["types"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
    let spacer = if types.len() > 1 { "trade/type_spacer_double" } else { "trade/type_spacer_single" };
    blit(d, spacer, [0.0, spacer_v, 134.0, 12.0], spacer_at, WHITE);
    // TypeIcon small and centred on tx: a double sits 5 left, its second type 10 right of the first.
    let tx = x + o(187.0, 106.0) - 4.5 - if types.len() > 1 { 5.0 } else { 0.0 };
    if let Some(t) = types.get(1) {
        type_small(d, t, tx + 10.0, y + 112.0);
    }
    if let Some(t) = types.first() {
        type_small(d, t, tx, y + 112.0);
    }
    let cx = x + 108.0 + o(77.0, 0.0);
    let nature = m["nature"].as_str().unwrap_or("");
    centred(host, d, tr(format!("cobblemon.nature.{nature}")), false, cx, y + 146.5, 0.5, true);
    let ability = m["ability"].as_str().unwrap_or("");
    centred(host, d, tr(format!("cobblemon.ability.{ability}")), false, cx, y + 163.5, 0.5, true);
    for (i, mv) in m["moves"].as_array().into_iter().flatten().enumerate() {
        let id = mv["id"].as_str().unwrap_or("");
        centred(host, d, tr(format!("cobblemon.move.{id}")), false, cx, y + 180.5 + 7.0 * i as f32, 0.5, true);
    }
    for (k, xo) in [("ivs", o(205.0, -13.0)), ("evs", o(221.0, 3.0))] {
        for i in 0..6 {
            centred(host, d, Text::literal(m[k][i].to_string()), false, x + 60.0 + xo, y + 155.5 + 8.0 * i as f32, 0.5, false);
        }
    }
}

/// TradeGUI.renderInfoLabels.
fn info_labels(host: &dyn ClientHost, d: &mut dyn DrawContext, x: f32, y: f32) {
    centred(host, d, big(tr("cobblemon.ui.party")), true, x + 25.5, y + 7.0, 1.0, false);
    for (cx, held_x, iv_x, ev_x, iv_y, stat_x) in [(108.0, 22.5, 47.0, 62.5, 147.5, 9.5), (185.0, 270.5, 265.0, 280.5, 148.0, 227.5)] {
        for (k, ly) in [("ui.info.nature", 139.5), ("ui.info.ability", 156.5), ("ui.moves", 173.5)] {
            centred(host, d, bold(tr(format!("cobblemon.{k}"))), true, x + cx, y + ly, 0.5, false);
        }
        centred(host, d, tr("cobblemon.held_item"), false, x + held_x, y + 135.5, 0.5, false);
        centred(host, d, bold(tr("cobblemon.ui.stats.ivs")), true, x + iv_x, y + iv_y, 0.5, false);
        centred(host, d, bold(tr("cobblemon.ui.stats.evs")), true, x + ev_x, y + iv_y, 0.5, false);
        for (i, k) in STATS.iter().enumerate() {
            text(d, tr(format!("cobblemon.ui.stats.{k}")), x + stat_x, y + 155.5 + 8.0 * i as f32, 0.5, 1.0, false, None);
        }
    }
}

fn draw_trade(host: &dyn ClientHost, d: &mut dyn DrawContext, t: &Trade, mouse: [f32; 2], size: [f32; 2]) {
    let (x, y) = origin(size);
    let (bx, by) = (x + 68.0, y + 23.0);
    blit(d, "trade/trade_background", [0.0, 0.0, 157.0, 85.0], [bx, by, 157.0, 85.0], WHITE);

    let p = t.progress;
    if (BUFFER..ANIMATION_FRAMES + BUFFER).contains(&p) || (REVERSE_TICK + 1..=REVERSE_TICK + ANIMATION_FRAMES).contains(&p) {
        let frame = if p > REVERSE_TICK { REVERSE_TICK + ANIMATION_FRAMES - p } else { p - BUFFER };
        for ax in [80.5, 155.5] {
            blit(d, "trade/trade_animation", [0.0, 133.0 * frame as f32, 114.0, 133.0], [x + ax, y + 31.0, 57.0, 66.5], WHITE);
        }
    }

    // The portraits shrink into the animation and grow back out of it.
    let (mut scale, mut shift) = (2.0f32, 0.0);
    if t.processing {
        let interval = if p > REVERSE_TICK { MAX_PROGRESS.saturating_sub(p) } else { p } as f32;
        scale = (2.0 - interval * 0.4).clamp(0.0, 2.0);
        shift = 45.0 - 22.5 * scale;
    }
    if scale > 0.0 {
        // trade's ModelWidget (78 square at (70 | 145, 30), 8 up), cut off by the background
        for (m, mx, yaw) in [(&t.my_offer, 70.0, 325.0), (&t.their_offer, 145.0, 35.0)] {
            if let Some(m) = m {
                let frame = crate::render::GuiFrame::Profile { scale: 20.0 * scale, rot: [13.0, yaw, 0.0], kind: crate::render::ProfileKind::Profile, pose: "PROFILE" };
                let at = [x + mx + 39.0, y + 30.0 + shift - 8.0];
                mon_model(d, m, crate::render::GuiPlace { clip: [bx, by, bx + 157.0, by + 85.0], at, frame, animate: true });
            }
        }
    }

    blit(d, "trade/trade_base", [0.0, 0.0, BASE[0], BASE[1]], [x, y, BASE[0], BASE[1]], WHITE);
    info_labels(host, d, x, y);
    pokemon_info(host, d, t.my_offer.as_ref(), false, x, y);
    pokemon_info(host, d, t.their_offer.as_ref(), true, x, y);

    let rv = t.ready as f32;
    for (on, tex, at, top_at) in [(t.accepted, "trade/trade_ready", 85.0, 112.0), (t.their_accepted, "trade/trade_ready_opposing", 180.0, 153.0)] {
        if on {
            blit(d, tex, [0.0, 6.0 * rv, 28.0, 6.0], [x + at, y + 126.0, 28.0, 6.0], WHITE);
            if !t.processing {
                let top = tex.replace("trade_ready", "trade_ready_top");
                blit(d, &top, [0.0, 5.0 * rv, 28.0, 5.0], [x + top_at, y + 2.0, 28.0, 5.0], WHITE);
            }
        }
    }
    if (ANIMATION_FRAMES + BUFFER..REVERSE_TICK).contains(&p) {
        let v = (((p - BUFFER) % ARROWS_FRAMES) as i32 - BUFFER as i32).rem_euclid(ARROWS_FRAMES as i32) as f32 * 5.0;
        blit(d, "trade/trade_animation_arrows", [0.0, v, 69.0, 5.0], [x + 112.0, y + 2.0, 69.0, 5.0], WHITE);
    }

    text(d, big(Text::literal(&t.me)), x + 13.0, y - 10.5, 1.0, 1.0, true, None);
    let name = big(Text::literal(&t.name));
    let w = host.text_string(&name).map_or(0.0, |s| d.text_width(&s) + s.chars().count() as f32);
    text(d, name, x + 280.0 - w, y - 10.5, 1.0, 1.0, true, None);

    let e = exit_button(x, y);
    blit(d, "common/back_button", [0.0, if hovered(mouse, e) { 13.0 } else { 0.0 }, 26.0, 13.0], e, WHITE);
    blit(d, "common/back_button_icon", [0.0, 0.0, 21.0, 11.0], [e[0] + 7.0, e[1] + 4.0, 10.5, 5.5], WHITE);

    // TradeButton
    let b = trade_button(x, y);
    let active = t.accepted && !t.their_accepted;
    let tex = if !can_accept(t) { "trade/trade_button_disabled" } else if active { "trade/trade_button_active" } else { "trade/trade_button" };
    blit(d, tex, [0.0, if hovered(mouse, b) { 14.0 } else { 0.0 }, 53.0, 14.0], b, WHITE);
    let label = if active { Text::literal(".".repeat(t.ready as usize)) } else { tr("cobblemon.ui.trade") };
    centred(host, d, big(label), true, b[0] + 26.0, b[1] + if active { 1.0 } else { 3.0 }, 1.0, true);

    for (list, offer, opposing) in [(&t.mine, &t.my_offer, false), (&t.theirs, &t.their_offer, true)] {
        for i in 0..6 {
            let r = slot_rect(x, y, i, opposing);
            let m = list.get(i).filter(|m| !m.is_null());
            let selected = m.is_some_and(|m| m["uuid"].as_str() == uuid(offer));
            party_slot(host, d, m, r, selected, t.pointer, !opposing && hovered(mouse, r));
        }
    }
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    s.size = size;
    match &s.screen {
        Some(Screen::Trade(t)) => draw_trade(host, d, t, mouse, size),
        None => {}
    }
}

/// A click on the open screen; true when it hit something.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|s| {
        let size = s.size;
        match &mut s.screen {
            Some(Screen::Trade(t)) => {
                let (x, y) = origin(size);
                if hovered(mouse, exit_button(x, y)) {
                    s.sounds.push("gui.click");
                    s.outbox.push("cancel".into());
                    s.close = true;
                    return true;
                }
                if hovered(mouse, trade_button(x, y)) {
                    if can_accept(t) {
                        t.ticks = 0;
                        t.ready = 0;
                        s.outbox.push(format!("accept {}", !t.accepted));
                        s.sounds.push("gui.click");
                    }
                    return true;
                }
                let Some(i) = (0..6).find(|&i| hovered(mouse, slot_rect(x, y, i, false))) else { return false };
                if !t.accepted && !t.processing {
                    let m = t.mine.get(i).and_then(|m| m["uuid"].as_str());
                    let pick = if m.is_some() && m == uuid(&t.my_offer) { None } else { m };
                    s.outbox.push(format!("update {}", pick.unwrap_or("-")));
                    s.sounds.push("gui.click");
                }
                true
            }
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn party_slots() {
        assert_eq!(super::slot_rect(0.0, 0.0, 1, false)[..2], [38.0, 30.0]);
        assert_eq!(super::slot_rect(0.0, 0.0, 2, false)[..2], [9.0, 67.0]);
        assert_eq!(super::slot_rect(0.0, 0.0, 5, true)[..2], [259.0, 96.0]);
    }
}
