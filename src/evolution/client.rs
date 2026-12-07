//! Client side of evolutions and move learning: PartyOverlay's evolution / new move notifications, the summary's
//! Evolve button with EvolutionSelectScreen, and the Moves tab's swap buttons with MoveSwapScreen.
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, PayloadBytes, PayloadId, Text};
use serde_json::Value;

use crate::battle::ui::{argb, battle_active, blit, hovered, style, text, TYPES};

/// PartyOverlayDataControl.POPUP_TIME: fade in 3, hold 40, fade out 3.
const POPUP: (f32, f32, f32) = (3.0, 40.0, 3.0);
/// SummaryScrollList's place right of the summary origin and its size.
const LIST: [f32; 4] = [216.0, 23.0, 108.0, 112.0];

#[derive(Clone, PartialEq)]
enum Side {
    Party,
    Evolve(String),
    /// The Pokémon and the move to replace (None: an empty slot).
    Swap(String, Option<String>),
}

struct Popup {
    uuid: String,
    evolution: bool,
    ticks: u32,
    with_exp: bool,
}

struct C {
    mons: Vec<Value>,
    popups: Vec<Popup>,
    side: Side,
    out: Vec<String>,
    /// The side list's scroll amount and its drag flags from the last press (SummaryScrollList's own, vanilla's).
    scroll: f32,
    drag: (bool, bool),
    sounds: usize,
}

static S: Mutex<C> = Mutex::new(C { mons: vec![], popups: vec![], side: Side::Party, out: vec![], scroll: 0.0, drag: (false, false), sounds: 0 });

impl C {
    fn show(&mut self, side: Side) {
        self.side = side;
        self.scroll = 0.0;
    }
}

fn ids<'a>(m: &'a Value, k: &str) -> Vec<&'a str> {
    m[k].as_array().into_iter().flatten().filter_map(|v| v["id"].as_str()).collect()
}

/// The party sync: a level-up with new learnable moves, or a new pending evolution, shows its notification.
pub fn synced(mons: &[Value]) {
    let mut s = S.lock().unwrap();
    for m in mons {
        let Some(o) = s.mons.iter().find(|o| o["uuid"] == m["uuid"]) else { continue };
        let uuid = m["uuid"].as_str().unwrap_or("").to_string();
        let with_exp = m["exp"].as_u64() > o["exp"].as_u64();
        let fresh = |k: &str| ids(m, k).into_iter().any(|id| !ids(o, k).contains(&id));
        let new_move = m["level"].as_u64() > o["level"].as_u64() && (fresh("moves") || fresh("relearnable"));
        let evolution = fresh("evolutions");
        let mut add = vec![];
        if new_move {
            add.push(false);
        }
        if evolution {
            add.push(true);
        }
        for evolution in add {
            s.popups.retain(|p| !(p.uuid == uuid && p.evolution == evolution));
            s.popups.push(Popup { uuid: uuid.clone(), evolution, ticks: 0, with_exp });
        }
    }
    s.mons = mons.to_vec();
}

/// PartyOverlay's popupData: (y offset, opacity) for a popup `t` ticks old.
fn popup_data(t: f32) -> (f32, f32) {
    if t <= POPUP.0 {
        let step = (t / POPUP.0 * 3.0).floor() + 1.0;
        (4.0 - step, step * 0.25)
    } else if t <= POPUP.0 + POPUP.1 {
        (0.0, 1.0)
    } else {
        let step = ((t - POPUP.0 - POPUP.1) / POPUP.2 * 3.0).floor() + 1.0;
        (-step, 1.0 - step * 0.25)
    }
}

/// The notifications next to PartyOverlay's slots (drawn after the party overlay, at its layout).
pub fn draw_overlay(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    if !host.playing() || battle_active() {
        return;
    }
    let selected = crate::party::client::selected();
    let s = S.lock().unwrap();
    let start_y = ((d.size()[1] / 2.0).floor() - 90.0) - 10.0;
    for p in &s.popups {
        let Some(i) = s.mons.iter().position(|m| m["uuid"] == p.uuid.as_str()) else { continue };
        let index_y = start_y + 34.0 * s.mons[i]["slot"].as_u64().unwrap_or(i as u64) as f32;
        let off = if i == selected { 6.0 } else { 0.0 };
        let (dy, alpha) = popup_data(p.ticks as f32);
        let tint = argb(0xFFFFFF, alpha.clamp(0.0, 1.0));
        if p.evolution {
            let both = p.with_exp && s.popups.iter().any(|q| q.uuid == p.uuid && !q.evolution);
            let x = off + if both { 78.0 } else { 56.5 };
            blit(d, "party/party_slot_notification_evolution", [0.0, 0.0, 37.0, 20.0], [x, index_y + 4.0 + dy, 18.5, 10.0], tint);
        } else {
            let y = index_y + if p.with_exp { 4.0 } else { 17.0 } + dy;
            blit(d, "party/party_slot_notification_new_move", [0.0, 0.0, 37.0, 20.0], [off + 56.5, y, 18.5, 10.0], tint);
        }
    }
}

fn evolve_button(x: f32, y: f32) -> [f32; 4] {
    [x + 12.0, y + 145.0, 54.0, 15.0]
}

fn swap_button(x: f32, y: f32, i: usize) -> [f32; 4] {
    let (sx, sy) = (x + 77.0 + 13.0, y + 12.0 + 6.0 + 25.0 * i as f32);
    [sx + 114.5, sy + 6.5, 6.0, 9.0]
}

fn list_rect(x: f32, y: f32) -> [f32; 4] {
    [x + LIST[0], y + LIST[1], LIST[2], LIST[3]]
}

/// SummaryScrollList row tops (scrolled) and the left edge of its 91 wide rows.
fn row(x: f32, y: f32, i: usize, height: f32, scroll: f32) -> (f32, f32) {
    (x + LIST[0] + 11.0, y + LIST[1] + 4.0 - scroll + i as f32 * height)
}

fn evolve_select(x: f32, y: f32, i: usize, scroll: f32) -> [f32; 4] {
    let (left, top) = row(x, y, i, 30.0, scroll);
    [left - 3.0 + 23.0, top + 13.0, 40.0, 10.0]
}

fn swap_entry(x: f32, y: f32, i: usize, scroll: f32) -> [f32; 4] {
    let (left, top) = row(x, y, i, 21.0, scroll);
    [left - 9.0, top, 100.0, 18.0]
}

/// The open side list's item height and entry count.
fn rows(m: &Value, side: &Side) -> (f32, usize) {
    match side {
        Side::Party => (0.0, 0),
        Side::Evolve(_) => (30.0, m["evolutions"].as_array().map_or(0, Vec::len)),
        Side::Swap(_, old) => (21.0, swap_entries(m, old).len()),
    }
}

/// AbstractSelectionList.getMaxScroll: the content height past the list's inner height.
fn max_scroll(m: &Value, side: &Side) -> f32 {
    let (h, n) = rows(m, side);
    (n as f32 * h - (LIST[3] - 4.0)).max(0.0)
}

/// Summary.kt: the Evolve button shows (and works) with pending evolutions, out of battle, without an Everstone.
fn can_evolve(m: &Value) -> bool {
    !m["evolutions"].as_array().is_none_or(Vec::is_empty) && !battle_active() && m["heldItem"].as_str() != Some("cobblemon:everstone")
}

/// AbstractSelectionList.mouseScrolled over the side list: half an item per notch.
pub fn scroll(m: &Value, x: f32, y: f32, mouse: [f32; 2], amount: f32) -> bool {
    let mut s = S.lock().unwrap();
    if s.side == Side::Party || !hovered(mouse, list_rect(x, y)) {
        return false;
    }
    let h = rows(m, &s.side).0;
    s.scroll = (s.scroll - amount * h / 2.0).clamp(0.0, max_scroll(m, &s.side));
    true
}

/// A drag that started on the scroll bar: SummaryScrollList adds the drag as is, then vanilla's own drag scales it
/// by the bar's travel; above or below the list jumps to the ends.
pub fn drag(m: &Value, x: f32, y: f32, mouse: [f32; 2], dy: f32) -> bool {
    let mut s = S.lock().unwrap();
    if s.side == Side::Party || s.drag == (false, false) {
        return false;
    }
    let max = max_scroll(m, &s.side);
    let (h, n) = rows(m, &s.side);
    let l = list_rect(x, y);
    let content = n as f32 * h;
    let bar = (l[3] * l[3] / content).floor().clamp(32.0, l[3] - 8.0);
    let step = |v: f32, d: f32| if mouse[1] < l[1] { 0.0 } else if mouse[1] > l[1] + l[3] { max } else { (v + d).clamp(0.0, max) };
    let mut v = s.scroll;
    if s.drag.0 {
        v = step(v, dy);
    }
    if s.drag.1 {
        v = step(v, dy * (max.max(1.0) / (l[3] - bar)).max(1.0));
    }
    s.scroll = v.clamp(0.0, max);
    true
}

/// The MoveSwapScreen entries: the relearnable moves, then Forget (None) when replacing one of several moves.
fn swap_entries(m: &Value, replaced: &Option<String>) -> Vec<Option<Value>> {
    let mut out: Vec<Option<Value>> = m["relearnable"].as_array().into_iter().flatten().cloned().map(Some).collect();
    if replaced.is_some() && ids(m, "moves").len() > 1 {
        out.push(None);
    }
    out
}

fn type_index(t: &str) -> usize {
    TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0)
}

fn centered(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, cx: f32, y: f32, scale: f32) {
    let w = host.text_width(&t).unwrap_or(0) as f32;
    text(d, t, cx, y, scale, 1.0, true, Some(w));
}

/// The summary's evolution and move swap parts; true while a side screen takes PartyWidget's place.
pub fn draw_summary(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, tab: usize, x: f32, y: f32, mouse: [f32; 2]) -> bool {
    let mut s = S.lock().unwrap();
    let uuid = m["uuid"].as_str().unwrap_or("");
    let stale = match &s.side {
        Side::Party => false,
        Side::Evolve(u) => u != uuid,
        Side::Swap(u, _) => u != uuid || tab != 1,
    };
    if stale {
        s.show(Side::Party);
    }
    s.scroll = s.scroll.min(max_scroll(m, &s.side));
    let scroll = s.scroll;
    let evolutions = m["evolutions"].as_array().cloned().unwrap_or_default();
    let big = |t: Text| t.with_style(style(true, true, None));

    if can_evolve(m) {
        let r = evolve_button(x, y);
        blit(d, "summary/summary_evolve_button", [0.0, if hovered(mouse, r) { 15.0 } else { 0.0 }, 54.0, 15.0], r, 0xFFFFFFFF);
        centered(host, d, big(Text::translate("cobblemon.ui.evolve", vec![])), r[0] + 27.0, r[1] + 7.5 - 4.0, 1.0);
    }

    let moves = ids(m, "moves");
    let relearnable = !m["relearnable"].as_array().is_none_or(Vec::is_empty);
    if tab == 1 {
        let slots = if relearnable { 4 } else { moves.len().min(4) };
        for i in 0..slots {
            let mv = moves.get(i).map(|s| s.to_string());
            let r = swap_button(x, y, i);
            let lit = hovered(mouse, r) || s.side == Side::Swap(uuid.into(), mv.clone());
            let tex = if mv.is_some() { "summary/summary_move_swap" } else { "summary/summary_move_add" };
            blit(d, tex, [0.0, if lit { 18.0 } else { 0.0 }, 12.0, 18.0], r, 0xFFFFFFFF);
        }
    }

    let (label, count): (&str, usize) = match &s.side {
        Side::Party => return false,
        Side::Evolve(_) => ("cobblemon.ui.evolution", evolutions.len()),
        Side::Swap(_, old) => ("cobblemon.ui.moves.switch", swap_entries(m, old).len()),
    };
    let l = list_rect(x, y);
    blit(d, "summary/summary_scroll_background", [0.0, 0.0, 16.0, 16.0], l, 0xFFFFFFFF);
    let clipped = d.push_clip(l).is_ok();
    match s.side.clone() {
        Side::Evolve(_) => {
            for (i, e) in evolutions.iter().enumerate().take(count) {
                let (left, top) = row(x, y, i, 30.0, scroll);
                let sx = left - 3.0;
                blit(d, "summary/summary_evolve_slot", [0.0, 0.0, 91.0, 25.0], [sx, top, 91.0, 25.0], 0xFFFFFFFF);
                let sp = e["species"].as_str().unwrap_or("");
                text(d, big(Text::translate(format!("cobblemon.species.{sp}.name"), vec![])), sx + 4.0, top + 2.0, 1.0, 1.0, true, None);
                let types: Vec<&str> = e["types"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                // TypeIcon small, centred on x + 12; with two types the pair shifts 5 left and the second sits 9.5 right.
                let cx = sx + 12.0 - if types.len() > 1 { 5.0 } else { 0.0 };
                for (k, t) in types.iter().enumerate().take(2).rev() {
                    let tx = cx + 9.5 * k as f32 - 4.5;
                    blit(d, "types_small", [18.0 * type_index(t) as f32, 0.0, 18.0, 18.0], [tx, top + 13.5, 9.0, 9.0], 0xFFFFFFFF);
                }
                let b = evolve_select(x, y, i, scroll);
                blit(d, "summary/summary_evolve_select_button", [0.0, if hovered(mouse, b) && hovered(mouse, l) { 10.0 } else { 0.0 }, 40.0, 10.0], b, 0xFFFFFFFF);
                let t = Text::translate("cobblemon.ui.evolve", vec![]).with_style(style(true, false, None));
                centered(host, d, t, sx + 43.0, top + 18.0 - 2.25, 0.5);
                // EvolutionSelectScreen: from (12 + 65, -5) at 2.5 * 6, cut off by the list
                let clip = [l[0], (top - 25.0).max(l[1]), l[0] + l[2], (top + 25.0).min(l[1] + l[3])];
                let frame = crate::party::client::slot_frame(2.5 * 6.0);
                crate::party::client::mon_model(d, e, crate::render::GuiPlace { clip, at: [sx + 12.0 + 65.0, top - 5.0], frame, animate: true });
            }
        }
        Side::Swap(_, old) => {
            for (i, e) in swap_entries(m, &old).iter().enumerate() {
                let r = swap_entry(x, y, i, scroll);
                let (left, top) = (r[0] + 9.0, r[1]);
                let v = if hovered(mouse, r) && hovered(mouse, l) { 18.0 } else { 0.0 };
                let Some(mv) = e else {
                    blit(d, "summary/summary_move_condensed_empty", [0.0, v, 100.0, 18.0], r, 0xFFFFFFFF);
                    blit(d, "summary/summary_move_condensed_empty_icon", [0.0, v / 18.0 * 7.0, 7.0, 7.0], [left + 45.0 - 7.0, top + 5.0, 7.0, 7.0], 0xFFFFFFFF);
                    continue;
                };
                let kind = mv["type"].as_str().unwrap_or("normal");
                blit(d, "summary/summary_move_condensed", [0.0, v, 91.0, 18.0], [left, top, 91.0, 18.0], argb(TYPES[type_index(kind)].1, 1.0));
                blit(d, "summary/summary_move_overlay_condensed", [0.0, 0.0, 91.0, 18.0], [left, top, 91.0, 18.0], 0xFFFFFFFF);
                blit(d, "types", [36.0 * type_index(kind) as f32, 0.0, 36.0, 36.0], [left - 9.0, top, 18.0, 18.0], 0xFFFFFFFF);
                let cat = match mv["category"].as_str() {
                    Some("physical") => 0.0,
                    Some("special") => 1.0,
                    _ => 2.0,
                };
                blit(d, "categories", [0.0, 16.0 * cat, 24.0, 16.0], [left + 77.0, top + 1.5, 12.0, 8.0], 0xFFFFFFFF);
                let id = mv["id"].as_str().unwrap_or("");
                text(d, big(Text::translate(format!("cobblemon.move.{id}"), vec![])), left + 14.0, top + 3.5, 0.5, 1.0, true, None);
                let n = |k: &str, pct: bool| mv[k].as_u64().filter(|&v| v > 0).map_or("—".into(), |v| if pct { format!("{v}%") } else { v.to_string() });
                for (icon, ix, value, vx) in [("power", 10.0, n("power", false), 16.5), ("accuracy", 30.0, n("accuracy", true), 37.0), ("effect", 53.5, "—".into(), 60.5)] {
                    blit(d, &format!("summary/summary_moves_icon_{icon}"), [0.0, 0.0, 10.0, 10.0], [left + ix, top + 11.0, 5.0, 5.0], 0xFFFFFFFF);
                    text(d, Text::literal(value), left + vx, top + 12.0, 0.5, 1.0, true, None);
                }
                let pp = Text::translate("cobblemon.ui.moves.pp", vec![Text::literal(mv["pp"].to_string())]);
                text(d, pp, left + 76.0, top + 12.0, 0.5, 1.0, true, None);
            }
        }
        Side::Party => {}
    }
    let (h, n) = rows(m, &s.side);
    crate::commands::editor::scrollbar(d, l, n as f32 * h, scroll, l[0] + l[2] - 3.0);
    if clipped {
        let _ = d.pop_clip();
    }
    blit(d, "summary/summary_scroll_overlay", [0.0, 0.0, 108.0, 118.0], [l[0], l[1] - 3.0, 108.0, 118.0], 0xFFFFFFFF);
    centered(host, d, big(Text::translate(label, vec![])), l[0] + 32.5, l[1] - 13.5, 1.0);
    true
}

/// A click on the summary: Some(close the summary) when it hit one of these parts.
pub fn click(m: &Value, tab: usize, x: f32, y: f32, mouse: [f32; 2]) -> Option<bool> {
    let mut s = S.lock().unwrap();
    let uuid = m["uuid"].as_str().unwrap_or("").to_string();
    if can_evolve(m) && hovered(mouse, evolve_button(x, y)) {
        let side = if s.side == Side::Evolve(uuid.clone()) { Side::Party } else { Side::Evolve(uuid) };
        s.show(side);
        s.sounds += 1;
        return Some(false);
    }
    if tab == 1 {
        let moves = ids(m, "moves");
        let slots = if m["relearnable"].as_array().is_none_or(Vec::is_empty) { moves.len().min(4) } else { 4 };
        if let Some(i) = (0..slots).find(|&i| hovered(mouse, swap_button(x, y, i))) {
            let mv = moves.get(i).map(|s| s.to_string());
            let side = if matches!(s.side, Side::Swap(..)) { Side::Party } else { Side::Swap(uuid, mv) };
            s.show(side);
            s.sounds += 1;
            return Some(false);
        }
    }
    // SummaryScrollList.updateScrollingState and vanilla's: a press on the scroll bar starts a drag.
    let l = list_rect(x, y);
    let bar = l[0] + l[2] - 3.0;
    let inside = hovered(mouse, l);
    s.drag = (mouse[0] >= bar && mouse[0] < bar + 3.0 && mouse[1] >= l[1] && mouse[1] < l[1] + l[3], mouse[0] >= bar && mouse[0] < bar + 6.0);
    let scroll = s.scroll;
    match s.side.clone() {
        Side::Party => return None,
        Side::Evolve(_) => {
            let evolutions = m["evolutions"].as_array().cloned().unwrap_or_default();
            if let Some(e) = evolutions.iter().enumerate().find(|(i, _)| inside && hovered(mouse, evolve_select(x, y, *i, scroll))).map(|(_, e)| e) {
                let id = e["id"].as_str().unwrap_or("");
                s.out.push(format!("evolve {uuid} {id}"));
                s.show(Side::Party);
                // EvolveSlot: the button's own click and EvolveSlot's playSound.
                s.sounds += 2;
                return Some(true);
            }
        }
        Side::Swap(_, old) => {
            let entries = swap_entries(m, &old);
            if let Some(e) = entries.iter().enumerate().find(|(i, _)| inside && hovered(mouse, swap_entry(x, y, *i, scroll))).map(|(_, e)| e) {
                let new = e.as_ref().and_then(|v| v["id"].as_str()).unwrap_or("-");
                s.out.push(format!("bench {uuid} {} {new}", old.as_deref().unwrap_or("-")));
                s.show(Side::Party);
                s.sounds += 1;
                return Some(false);
            }
        }
    }
    // The side screen covers PartyWidget: clicks on it go nowhere else.
    (inside || s.drag.1).then_some(false)
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let out = {
        let mut s = S.lock().unwrap();
        for p in &mut s.popups {
            p.ticks += 1;
        }
        s.popups.retain(|p| (p.ticks as f32) < POPUP.0 + POPUP.1 + POPUP.2);
        if !crate::party::client::summary_open() {
            s.show(Side::Party);
        }
        for _ in 0..std::mem::take(&mut s.sounds) {
            host.play_local_sound(&mod_api::SoundPlay::ui("cobblemon:gui.click"), 0);
        }
        std::mem::take(&mut s.out)
    };
    for msg in out {
        if let Err(e) = host.send_payload_to_server(&PayloadId(super::ACTION.into()), PayloadBytes(msg.into_bytes())) {
            eprintln!("[cobblemon] evolution action not sent: {e:?}");
        }
    }
}

/// Right-click with an item usable on Pokémon at a Pokémon entity: the client claims it so the server's
/// entity_interact runs it (the server checks it really is the player's own).
pub fn entity_interact(kind: &str, item: Option<&str>) -> Option<mod_api::InteractionResult> {
    (kind.starts_with("cobblemon:") && item.is_some_and(super::is_usable)).then_some(mod_api::InteractionResult::Success)
}

