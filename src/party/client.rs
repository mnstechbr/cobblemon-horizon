//! Client side of the party: the synced party, PartyOverlay (the HUD column on the left with the selected slot and
//! the "+EXP" popups), the party shift keys and the Summary screen (Info, Moves, Stats and Marks tabs, nickname
//! entry, markings), at Cobblemon's coordinates.
use std::sync::Mutex;

use mod_api::{
    ClientHost, Compound, DrawContext, GuiEntity, GuiEntityLook, GuiEntityView, IPayloadContext, IPayloadHandler,
    InputKeyEvent, KeyAction, PayloadBytes, PayloadHandleError, Text,
};
use serde_json::{json, Value};

use crate::battle::ui::{argb, blit, depletable_red_green, hovered, style, text, TYPES};

pub const UP: &str = "upshiftparty";
pub const DOWN: &str = "downshiftparty";
pub const SUMMARY: &str = "summary";
/// HidePartyBinding (key.cobblemon.hideparty, O): toggles the party overlay.
pub const HIDE: &str = "hideparty";
static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub const LAYER: &str = "cobblemon:party_overlay";
const MOD: &str = "cobblemon";
/// PartyOverlayDataControl.EXP_POPUP_TIME: fade in 3, hold 57, fade out 3.
const POPUP: (f32, f32, f32) = (3.0, 57.0, 3.0);
const EXP_RGB: u32 = 0x33A6D6; // (0.2, 0.65, 0.84)

#[derive(Default)]
struct Summary {
    slot: usize,
    /// 0 info, 1 moves, 2 stats, 3 marks.
    tab: usize,
    /// StatWidget.statTabIndex (kept across Pokémon, as Summary passes subIndex on).
    stat_tab: usize,
    /// StatWidget.rideBehaviourIndex (a new StatWidget, so 0 again, for each Pokémon and tab change).
    ride_style: usize,
    /// StatWidget.otherStatsPageIndex (reset with ride_style).
    other_page: usize,
    /// MarkingsWidget.markingStates once clicked (None: the Pokémon's own markings).
    markings: Option<[u8; 6]>,
    /// NicknameEntryWidget's text while it is focused.
    nick: Option<String>,
    /// MarksWidget.selectedMark (None: not on the Marks tab yet) and the list's scroll in pixels.
    selected_mark: Option<Option<String>>,
    mark_scroll: f32,
    /// The shown Pokémon's species name and display name as plain text (NicknameEntryWidget.pokemonName and its
    /// starting value), refreshed while drawing.
    species_name: String,
    shown_name: String,
    selected_move: Option<usize>,
    /// PartyWidget.swapEnabled and swapSource (the slot being dragged); a side screen (evolution / move swap) drops
    /// both, as Summary builds a new PartyWidget.
    swap: bool,
    swap_source: Option<usize>,
    side: bool,
    size: [f32; 2],
    ticks: u32,
    close: bool,
}

#[derive(Default)]
struct Party {
    mons: Vec<Value>,
    selected: usize,
    /// (uuid, exp gained, ticks since).
    popups: Vec<(String, u64, u32)>,
    summary: Option<Summary>,
    /// Summary actions for the server (super::ACTION), sent on the next client tick.
    outbox: Vec<String>,
    /// UI sounds (cobblemon:<id>) from clicks, played on the next client tick.
    sounds: Vec<&'static str>,
}

static P: Mutex<Option<Party>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Party) -> R) -> R {
    f(P.lock().unwrap().get_or_insert_default())
}

/// The party as the server last sent it (client views).
pub(crate) fn mons() -> Vec<Value> {
    with(|p| p.mons.clone())
}

/// The Pokémon in party slot `slot` (the synced list holds only the filled slots, each with its `slot`) and its
/// place in that list.
/// The party by slot (ClientParty.slots): null for an empty slot, at least PARTY_SIZE long.
pub(crate) fn slot_mons() -> Vec<Value> {
    let mons = mons();
    let n = mons.iter().filter_map(|m| m["slot"].as_u64()).max().map_or(0, |s| s as usize + 1).max(super::PARTY_SIZE);
    (0..n).map(|i| at_slot(&mons, i).map_or(Value::Null, |(_, m)| m.clone())).collect()
}

pub(crate) fn at_slot(mons: &[Value], slot: usize) -> Option<(usize, &Value)> {
    mons.iter().enumerate().find(|(_, m)| m["slot"].as_u64() == Some(slot as u64))
}

pub struct SyncHandler;

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(Value::Array(mons)) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        with(|p| {
            // A Pokémon whose exp went up gained it just now: PartyOverlayDataControl's popup.
            for m in &mons {
                let old = p.mons.iter().find(|o| o["uuid"] == m["uuid"]).and_then(|o| o["exp"].as_u64());
                let new = m["exp"].as_u64().unwrap_or(0);
                if let Some(old) = old.filter(|&o| new > o) {
                    let uuid = m["uuid"].as_str().unwrap_or("").to_string();
                    p.popups.retain(|(u, ..)| *u != uuid);
                    p.popups.push((uuid, new - old, 0));
                }
            }
            crate::evolution::client::synced(&mons);
            p.mons = mons;
            p.selected = p.selected.min(p.mons.len().saturating_sub(1));
            if let Some(s) = &mut p.summary {
                s.slot = s.slot.min(p.mons.len().saturating_sub(1));
            }
        });
        Ok(())
    }
}

/// The selected party slot (CobblemonClient.storage.selectedSlot).
pub fn selected() -> usize {
    with(|p| p.selected)
}

pub fn summary_open() -> bool {
    with(|p| p.summary.is_some())
}

/// Up/DownShiftPartyBinding and SummaryBinding.
pub fn input_key(host: &mut dyn ClientHost, ev: &mut InputKeyEvent<'_>) {
    if !matches!(ev.action, KeyAction::Press) || !host.playing() {
        return;
    }
    let is = |host: &dyn ClientHost, k: &str| host.mod_key(MOD, k).is_some_and(|(key, _)| key == ev.key);
    if is(host, HIDE) {
        HIDDEN.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
    } else if is(host, UP) || is(host, DOWN) {
        let up = is(host, UP);
        with(|p| {
            let n = p.mons.len();
            if n > 0 {
                p.selected = if up { (p.selected + n - 1) % n } else { (p.selected + 1) % n };
            }
        });
        crate::starter::client::party_slot_switched(host, with(|p| p.mons.len()));
    } else if is(host, SUMMARY) && !crate::battle::ui::battle_active() && with(|p| !p.mons.is_empty()) {
        with(|p| p.summary = Some(Summary { slot: p.selected, ..Default::default() }));
        host.mod_screen_open(MOD);
    }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let close = with(|p| {
        for pop in &mut p.popups {
            pop.2 += 1;
        }
        p.popups.retain(|pop| (pop.2 as f32) < POPUP.0 + POPUP.1 + POPUP.2);
        let Some(s) = &mut p.summary else { return false };
        s.ticks += 1;
        // Escape (or a battle taking the screen) closed it: forget it. The first ticks wait for the screen to open.
        if s.ticks > 2 && host.mod_screen() != Some(MOD) || crate::battle::ui::battle_active() {
            leave(p);
            p.summary = None;
            return false;
        }
        std::mem::take(&mut s.close)
    });
    if close {
        with(|p| {
            leave(p);
            p.summary = None;
        });
        host.mod_screen_close(MOD);
    }
    for m in with(|p| std::mem::take(&mut p.outbox)) {
        let _ = host.send_payload_to_server(&mod_api::PayloadId(super::ACTION.into()), PayloadBytes(m.into_bytes()));
    }
    for s in with(|p| std::mem::take(&mut p.sounds)) {
        host.play_local_sound(&mod_api::SoundPlay::ui(&format!("cobblemon:{s}")), 0);
    }
}

/// NicknameEntryWidget.updateNickname: a blank name or the species' own name clears the nickname.
fn commit_nick(p: &mut Party) {
    let Some(s) = p.summary.as_mut() else { return };
    let Some(nick) = s.nick.take() else { return };
    let Some(m) = p.mons.get(s.slot) else { return };
    let nick = nick.trim().to_string();
    let nick = if nick == s.species_name { String::new() } else { nick };
    let old = m["nickname"].as_str().unwrap_or("");
    if nick != old {
        p.outbox.push(format!("nick {} {nick}", m["uuid"].as_str().unwrap_or("")));
    }
}

/// MarksWidget.saveActiveMarkToPokemon: the selected mark becomes the active one when it changed.
fn save_mark(p: &mut Party) {
    let Some(s) = p.summary.as_mut() else { return };
    let Some(sel) = s.selected_mark.take() else { return };
    s.mark_scroll = 0.0;
    let Some(m) = p.mons.get(s.slot) else { return };
    let sel = sel.unwrap_or_default();
    if sel != m["activeMark"].as_str().unwrap_or("") {
        p.outbox.push(format!("mark {} {sel}", m["uuid"].as_str().unwrap_or("")));
    }
}

/// MarkingsWidget.saveMarkingsToPokemon: SetMarkingsPacket when the states changed.
fn save_markings(p: &mut Party) {
    let Some(s) = p.summary.as_mut() else { return };
    let Some(states) = s.markings.take() else { return };
    let Some(m) = p.mons.get(s.slot) else { return };
    if states != super::summary_tabs::markings_of(m) {
        let list: Vec<String> = states.iter().map(u8::to_string).collect();
        p.outbox.push(format!("markings {} {}", m["uuid"].as_str().unwrap_or(""), list.join(",")));
    }
}

/// What leaving a Pokémon (closing, switching slot) saves: the nickname being typed, the selected mark and the
/// markings.
fn leave(p: &mut Party) {
    commit_nick(p);
    save_mark(p);
    save_markings(p);
}

/// Keys while the nickname is focused (EditBox): backspace, enter or escape to finish. Every key is taken so typed
/// letters don't close the screen (Summary.keyPressed's !nicknameSelected), except escape, which also closes.
pub fn key(key: &str) -> bool {
    with(|p| {
        let Some(s) = p.summary.as_mut() else { return false };
        let Some(nick) = s.nick.as_mut() else { return false };
        match key {
            "key.keyboard.backspace" => {
                nick.pop();
                true
            }
            "key.keyboard.enter" | "key.keyboard.keypad.enter" => {
                commit_nick(p);
                true
            }
            "key.keyboard.escape" => {
                commit_nick(p);
                false
            }
            _ => true,
        }
    })
}

pub fn char_typed(ch: char) -> bool {
    with(|p| {
        let Some(nick) = p.summary.as_mut().and_then(|s| s.nick.as_mut()) else { return false };
        if !ch.is_control() && nick.chars().count() < super::MAX_NAME_LENGTH {
            nick.push(ch);
        }
        true
    })
}

/// The mouse wheel over the Marks tab's list.
pub fn scroll(mouse: [f32; 2], amount: f64) {
    with(|p| {
        let Some(s) = p.summary.as_mut() else { return };
        let Some(m) = p.mons.get(s.slot) else { return };
        let (x, y) = origin(s.size);
        if crate::evolution::client::scroll(m, x, y, mouse, amount as f32) || s.tab != 3 {
            return;
        }
        let max = super::summary_tabs::max_scroll(m);
        // AbstractSelectionList.scrollRate: half a row (itemHeight / 2) per notch.
        s.mark_scroll = (s.mark_scroll - amount as f32 * 19.0 / 2.0).clamp(0.0, max);
    })
}

/// A drag on the summary (the evolution / move swap list's scroll bar).
pub fn drag(mouse: [f32; 2], delta: [f32; 2]) -> bool {
    with(|p| {
        let Some(s) = p.summary.as_ref() else { return false };
        let Some(m) = p.mons.get(s.slot) else { return false };
        let (x, y) = origin(s.size);
        if s.swap_source.is_some() {
            // PartySlotWidget.mouseDragged: leaving PartyWidget (isWithinScreen, inclusive) drops the slot.
            let (px, py) = (x + 216.0, y + 24.0);
            if !(px..=px + 114.0).contains(&mouse[0].floor()) || !(py..=py + 113.0).contains(&mouse[1].floor()) {
                p.summary.as_mut().unwrap().swap_source = None;
                p.sounds.push("pc.drop");
            }
            return true;
        }
        crate::evolution::client::drag(m, x, y, mouse, delta[1])
    })
}

/// PartyWidget.getIndexFromPos: the slot under the mouse (edges inclusive).
fn slot_at(x: f32, y: f32, mouse: [f32; 2]) -> Option<usize> {
    let [mx, my] = [mouse[0].floor(), mouse[1].floor()];
    (0..super::PARTY_SIZE).find(|&i| {
        let [sx, sy, w, h] = slot_rect(x, y, i);
        (sx..=sx + w).contains(&mx) && (sy..=sy + h).contains(&my)
    })
}

/// PartyWidget.mouseReleased: dropping the dragged slot on another one swaps them (Summary.swapPartySlot).
pub fn release(mouse: [f32; 2]) -> bool {
    with(|p| {
        let Some(s) = p.summary.as_mut() else { return false };
        let Some(src) = s.swap_source.take() else { return false };
        let (x, y) = origin(s.size);
        if let Some(to) = slot_at(x, y, mouse).filter(|&to| to != src) {
            let selected = p.mons.get(s.slot).map(|m| m["uuid"].clone());
            if let Some((i, uuid)) = at_slot(&p.mons, src).and_then(|(i, m)| Some((i, m["uuid"].as_str()?.to_string()))) {
                p.outbox.push(format!("swap {uuid} {src} {to}"));
                // The change shown at once, as the server makes it (an empty target slot keeps the gap left behind).
                if let Some((j, _)) = at_slot(&p.mons, to) {
                    p.mons[j]["slot"] = json!(src);
                }
                p.mons[i]["slot"] = json!(to);
                p.mons.sort_by_key(|m| m["slot"].as_u64());
                s.slot = p.mons.iter().position(|m| Some(&m["uuid"]) == selected.as_ref()).unwrap_or(s.slot);
            }
        }
        p.sounds.push("pc.drop");
        true
    })
}

pub(crate) fn gender(m: &Value) -> Option<(&'static str, &'static str, &'static str)> {
    match m["gender"].as_str() {
        Some("M") => Some(("♂", "#32CBFF", "party/party_gender_male")),
        Some("F") => Some(("♀", "#FC5454", "party/party_gender_female")),
        _ => None,
    }
}

/// The caught ball's GUI sprite (`ball/great_ball`) for a client view.
pub(crate) fn ball_tex(m: &Value) -> String {
    let b = m["ball"].as_str().unwrap_or("").trim_start_matches("cobblemon:");
    format!("ball/{}", if crate::ball::BALLS.contains(&b) { b } else { "poke_ball" })
}

/// Pokemon.getDisplayName for a client view: the nickname, else the species' name.
pub(crate) fn display_name(m: &Value) -> Text {
    match m["nickname"].as_str().filter(|n| !n.trim().is_empty()) {
        Some(n) => Text::literal(n),
        None => Text::translate(format!("cobblemon.species.{}.name", m["species"].as_str().unwrap_or("")), vec![]),
    }
}

fn num(m: &Value, k: &str) -> f32 {
    m[k].as_f64().unwrap_or(0.0) as f32
}

fn exp_ratio(m: &Value) -> f32 {
    let (lo, hi) = (num(m, "expLevel"), num(m, "expNext"));
    if hi <= lo { 0.0 } else { ((num(m, "exp") - lo) / (hi - lo)).clamp(0.0, 1.0) }
}

fn rgb(r: f32, g: f32, b: f32) -> u32 {
    (((r * 255.0) as u32) << 16) | (((g * 255.0) as u32) << 8) | (b * 255.0) as u32
}

pub(crate) fn model(d: &mut dyn DrawContext, species: &str, rect: [f32; 4], size: f32, offset: f32, yaw: f32) {
    let view = GuiEntityView::new(rect, size, offset, GuiEntityLook::Turned { yaw, pitch: 5.0 });
    let _ = d.entity(&GuiEntity::Kind { kind: format!("cobblemon:{species}"), data: Compound::new() }, view);
}

/// A Pokémon (its client_view) drawn as Cobblemon's GUI code does.
pub(crate) fn mon_model(d: &mut dyn DrawContext, m: &Value, place: crate::render::GuiPlace) {
    let aspects: Vec<String> = m["aspects"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
    crate::render::gui_pokemon(d, m["species"].as_str().unwrap_or(""), &aspects, 0xFFFFFF, place);
}

/// Summary's ModelWidget (also the PC's, the starter screen's and the trade's): `rect` (x, y, w, h) cut off, drawn
/// from its top middle `offset_y` down at drawProfilePokemon's 20 times `base_scale`, turned (13, `yaw`, 0), animated.
pub(crate) fn model_widget(rect: [f32; 4], base_scale: f32, yaw: f32, offset_y: f32) -> crate::render::GuiPlace {
    let [x, y, w, h] = rect;
    crate::render::GuiPlace {
        clip: [x, y, x + w, y + h],
        at: [x + w * 0.5, y + offset_y],
        frame: crate::render::GuiFrame::Profile { scale: 20.0 * base_scale, rot: [13.0, yaw, 0.0], kind: crate::render::ProfileKind::Summary, pose: "PROFILE" },
        animate: true,
    }
}

/// drawProfilePokemon's usual call for a slot: turned (13, 35, 0), the poser's profile transform.
pub(crate) fn slot_frame(scale: f32) -> crate::render::GuiFrame {
    crate::render::GuiFrame::Profile { scale, rot: [13.0, 35.0, 0.0], kind: crate::render::ProfileKind::Profile, pose: "PROFILE" }
}

// ---- PartyOverlay ----------------------------------------------------------------------------------------------

pub fn draw_overlay(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    // PartyOverlay.canRender: hidden while HidePartyBinding.shouldHide.
    if !host.playing() || crate::battle::ui::battle_active() || HIDDEN.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let g = P.lock().unwrap();
    let Some(p) = g.as_ref().filter(|p| !p.mons.is_empty()) else { return };
    crate::starter::client::party_overlay_drawn(host, p.mons.len());
    let [_, h] = d.size();
    let start_y = ((h / 2.0).floor() - 90.0) - 10.0;
    for i in 0..super::PARTY_SIZE {
        let index_y = start_y + 34.0 * i as f32;
        let found = at_slot(&p.mons, i);
        let sel = found.is_some_and(|(k, _)| k == p.selected);
        let off = if sel { 6.0 } else { 0.0 };
        let Some((_, m)) = found else {
            blit(d, "party/party_slot_collapsed", [0.0, 0.0, 62.0, 30.0], [0.0, index_y, 62.0, 30.0], 0xFFFFFFFF);
            continue;
        };
        let fainted = num(m, "hp") <= 0.0;
        let portrait = [22.0 + off, index_y + 2.0, 21.0, 21.0];
        blit(d, "party/party_slot_portrait_background", [0.0, 0.0, 21.0, 21.0], portrait, 0xFFFFFFFF);
        // drawPosablePortrait from the box's middle (less one), 12 above it, cut off at the box
        let animate = crate::render::gui_animates(&crate::config::get().partyPortraitAnimations, sel);
        let place = crate::render::GuiPlace {
            clip: [portrait[0], portrait[1], portrait[0] + 21.0, portrait[1] + 21.0],
            at: [portrait[0] + 21.0 / 2.0 - 1.0, portrait[1] - 12.0],
            frame: crate::render::GuiFrame::Portrait { scale: 13.0, reversed: false },
            animate,
        };
        mon_model(d, m, place);
        let tex = match (fainted, sel) {
            (true, true) => "party/party_slot_fainted_active",
            (true, false) => "party/party_slot_fainted",
            (false, true) => "party/party_slot_active",
            (false, false) => "party/party_slot",
        };
        blit(d, tex, [0.0, 0.0, 62.0, 30.0], [0.0, index_y, 62.0, 30.0], 0xFFFFFFFF);

        let lv = Text::translate("cobblemon.ui.lv", vec![]);
        let lw = d.text_width("Lv.");
        text(d, lv, off + 6.5, index_y + 13.5, 0.5, 1.0, true, Some(lw));
        let level = m["level"].to_string();
        let lvw = d.text_width(&level);
        text(d, Text::literal(level), off + 6.5, index_y + 18.0, 0.5, 1.0, true, Some(lvw));
        text(d, display_name(m), off + 2.5, index_y + 25.0, 0.5, 1.0, true, None);
        if let Some((.., icon)) = gender(m) {
            blit(d, icon, [0.0, 0.0, 5.0, 7.0], [off + 40.0, index_y + 25.0, 2.5, 3.5], 0xFFFFFFFF);
        }

        // HP and EXP bars grow upwards from the slot's bottom.
        let ratio = (num(m, "hp") / num(m, "maxhp").max(1.0)).clamp(0.0, 1.0);
        let (r, gr) = depletable_red_green(ratio);
        let bar_h = ratio * 18.0;
        d.fill([off + 46.0, index_y + (18.0 - bar_h) + 5.0, 2.0, bar_h], argb(rgb(r * 0.8, gr * 0.8, 0.27), 1.0));
        let exp_h = exp_ratio(m) * 18.0;
        d.fill([off + 49.0, index_y + (18.0 - exp_h) + 5.0, 1.0, exp_h], argb(EXP_RGB, 1.0));
        blit(d, &ball_tex(m), [0.0, 0.0, 18.0, 22.0], [off + 43.5, index_y + 22.0, 9.0, 11.0], 0xFFFFFFFF);
        crate::items::client::item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [off + 12.0, index_y + 14.0], 8.0);

        if let Some(&(_, gained, ticks)) = p.popups.iter().find(|(u, ..)| m["uuid"] == u.as_str()) {
            let t = ticks as f32;
            let (opacity, dy) = if t <= POPUP.0 {
                let step = (t / POPUP.0 * 3.0).floor() + 1.0;
                (step * 0.25, 4.0 - step)
            } else if t <= POPUP.0 + POPUP.1 {
                (1.0, 0.0)
            } else {
                let step = ((t - POPUP.0 - POPUP.1) / POPUP.2 * 3.0).floor() + 1.0;
                (1.0 - step * 0.25, -step)
            };
            let label = Text::translate("cobblemon.ui.exp.number", vec![Text::literal(gained.to_string())]).with_style(style(true, false, None));
            text(d, label, off + 57.0, index_y + 17.0 + dy, 0.5, opacity, true, None);
        }
    }
}

// ---- Summary ---------------------------------------------------------------------------------------------------

const TABS: [&str; 4] = ["info", "moves", "stats", "marks"];

fn type_index(t: &str) -> usize {
    TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0)
}

/// TypeIcon at half scale, its middle at `x`.
fn type_icon(d: &mut dyn DrawContext, t: &str, x: f32, y: f32) {
    blit(d, "types", [36.0 * type_index(t) as f32, 0.0, 36.0, 36.0], [x - 9.0, y, 18.0, 18.0], 0xFFFFFFFF);
}

fn origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - 331.0) / 2.0).floor(), ((h - 161.0) / 2.0).floor())
}

fn tab_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + 78.0 + 31.0 * i as f32, y - 1.0, 39.0, 13.0]
}

/// PartyWidget's slot places: the lead alone at the top left, then pairs, the right column 8 lower.
fn slot_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    let (mut sx, mut sy) = (x + 216.0 + 6.0, y + 24.0 + 7.0);
    if i > 0 {
        let even = i % 2 == 0;
        let row = (i - if even { 0 } else { 1 }) / 2;
        sx += if even { 0.0 } else { 51.0 };
        sy += 32.0 * row as f32 + if even { 0.0 } else { 8.0 };
    }
    [sx, sy, 46.0, 27.0]
}

fn move_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + 77.0 + 13.0, y + 12.0 + 6.0 + 25.0 * i as f32, 108.0, 22.0]
}

const EXIT: [f32; 4] = [302.0, 145.0, 26.0, 13.0];

pub fn draw_summary(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut g = P.lock().unwrap();
    let Some(p) = g.as_mut() else { return };
    let Some(s) = p.summary.as_mut() else { return };
    s.size = d.size();
    let (x, y) = origin(s.size);
    let Some(m) = p.mons.get(s.slot) else { return };
    let species = m["species"].as_str().unwrap_or("");
    let big = |t: Text| t.with_style(style(true, true, None));

    blit(d, "summary/portrait_background", [0.0, 0.0, 66.0, 66.0], [x + 6.0, y + 32.0, 66.0, 66.0], 0xFFFFFFFF);
    // Summary's ModelWidget: 66 square at (6, 32), baseScale 2, turned 325, 10 up, the summary transform
    mon_model(d, m, model_widget([x + 6.0, y + 32.0, 66.0, 66.0], 2.0, 325.0, -10.0));
    blit(d, "summary/summary_base", [0.0, 0.0, 331.0, 161.0], [x, y, 331.0, 161.0], 0xFFFFFFFF);

    let status = if num(m, "hp") <= 0.0 { "fnt" } else { m["status"].as_str().unwrap_or("") };
    if !status.is_empty() {
        blit(d, &format!("battle/battle_status_{status}"), [35.0, 0.0, 39.0, 7.0], [x + 34.0, y + 4.0, 39.0, 7.0], 0xFFFFFFFF);
        blit(d, "summary/status_trim", [0.0, 0.0, 3.0, 6.0], [x + 34.0, y + 5.0, 3.0, 6.0], 0xFFFFFFFF);
        text(d, big(Text::translate(format!("cobblemon.ui.status.{status}"), vec![])), x + 39.0, y + 3.0, 1.0, 1.0, true, None);
    }
    if m["shiny"].as_bool() == Some(true) {
        blit(d, "summary/icon_shiny", [0.0, 0.0, 16.0, 16.0], [x + 62.5, y + 33.5, 8.0, 8.0], 0xFFFFFFFF);
    }
    // The caught ball's item texture, 16 px at half scale.
    crate::items::client::item_icon(host, d, &format!("cobblemon:{}", ball_tex(m).trim_start_matches("ball/")), [x + 3.5, y + 15.0], 8.0);
    text(d, big(Text::translate("cobblemon.ui.lv", vec![])), x + 6.0, y + 4.5, 1.0, 1.0, true, None);
    text(d, big(Text::literal(m["level"].to_string())), x + 19.0, y + 4.5, 1.0, 1.0, true, None);
    s.species_name = host.text_string(&Text::translate(format!("cobblemon.species.{species}.name"), vec![])).unwrap_or_default();
    s.shown_name = host.text_string(&display_name(m)).unwrap_or_default();
    // NicknameEntryWidget: the name, or the text being typed with a cursor blinking every 300 ms.
    match &s.nick {
        Some(n) => {
            let cursor = if (s.ticks / 6) % 2 == 0 { "_" } else { "" };
            text(d, big(Text::literal(format!("{n}{cursor}"))), x + 12.0, y + 14.5, 1.0, 1.0, true, None);
        }
        None => text(d, big(display_name(m)), x + 12.0, y + 14.5, 1.0, 1.0, true, None),
    }
    if let Some((g, col, _)) = gender(m) {
        text(d, Text::literal(g).with_style(style(true, true, Some(col))), x + 69.0, y + 14.5, 1.0, 1.0, true, None);
    }

    let types: Vec<&str> = m["types"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
    let double = types.len() > 1;
    let spacer = if double { "summary/type_spacer_double" } else { "summary/type_spacer" };
    blit(d, spacer, [0.0, 0.0, 132.0, 24.0], [x + 5.5, y + 126.0, 66.0, 12.0], 0xFFFFFFFF);
    let off = if double { 16.5 } else { 9.0 };
    // TypeIcon centred on x + 39: the secondary type under the primary's right side.
    if let Some(t) = types.get(1) {
        type_icon(d, t, x + 39.0 - off + 9.0 + 15.0, y + 123.0);
    }
    if let Some(t) = types.first() {
        type_icon(d, t, x + 39.0 - off + 9.0, y + 123.0);
    }
    crate::items::client::item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [x + 3.0, y + 104.0], 16.0);
    // heldItemVisibilityButton (SummaryButton at scale 0.5): the hidden texture while the item is hidden.
    if !m["heldItem"].as_str().unwrap_or("").is_empty() {
        let tex = if m["heldItemVisible"].as_bool() == Some(false) { "summary/item_hidden" } else { "summary/item_visible" };
        let r = [x + 3.0, y + 104.0, 16.0, 16.0];
        blit(d, tex, [0.0, if hovered(mouse, r) { 32.0 } else { 0.0 }, 32.0, 32.0], r, 0xFFFFFFFF);
    }
    super::summary_tabs::draw_markings(d, s.markings.unwrap_or_else(|| super::summary_tabs::markings_of(m)), x, y, mouse);
    text(d, Text::translate("cobblemon.held_item", vec![]), x + 24.0, y + 114.5, 0.5, 1.0, true, None);
    blit(d, "summary/summary_side_spacer", [0.0, 0.0, 144.0, 14.0], [x + 217.0, y + 141.0, 72.0, 7.0], 0xFFFFFFFF);

    for (i, tab) in TABS.iter().enumerate() {
        let r = tab_rect(x, y, i);
        if i == s.tab {
            blit(d, "summary/summary_tab", [0.0, 0.0, 39.0, 13.0], r, 0xFFFFFFFF);
        }
        blit(d, &format!("summary/summary_tab_icon_{tab}"), [0.0, 0.0, 17.0, 17.0], [r[0] + 15.5, r[1] + 3.5, 8.5, 8.5], 0xFFFFFFFF);
    }

    let (wx, wy) = (x + 77.0, y + 12.0);
    match s.tab {
        0 => info(host, d, m, wx, wy),
        1 => moves(host, d, m, s.selected_move, wx, wy, mouse),
        2 => super::summary_tabs::draw_stats(host, d, m, s.stat_tab, s.ride_style, s.other_page, wx, wy, mouse),
        _ => {
            let sel = s.selected_mark.clone().unwrap_or_else(|| m["activeMark"].as_str().filter(|a| !a.is_empty()).map(String::from));
            super::summary_tabs::draw_marks(host, d, m, sel.as_deref(), s.mark_scroll, wx, wy, mouse);
        }
    }
    let side = crate::evolution::client::draw_summary(host, d, m, s.tab, x, y, mouse);

    // PartyWidget.
    let (px, py) = (x + 216.0, y + 24.0);
    if !side {
        blit(d, "summary/summary_party_background", [0.0, 0.0, 114.0, 113.0], [px, py, 114.0, 113.0], 0xFFFFFFFF);
        let pw = d.text_width("Party") + 5.0;
        text(d, big(Text::translate("cobblemon.ui.party", vec![])), px + 32.5, py - 14.5, 1.0, 1.0, true, Some(pw));
        // swapButton (SummaryButton, hover texture below) and its icon at half scale.
        let sb = [px + 80.0, py - 9.0, 26.0, 14.0];
        let tex = if s.swap { "summary/summary_party_swap_active" } else { "summary/summary_party_swap" };
        blit(d, tex, [0.0, if hovered(mouse, sb) { 14.0 } else { 0.0 }, 26.0, 14.0], sb, 0xFFFFFFFF);
        blit(d, "summary/summary_party_swap_icon", [0.0, 0.0, 12.0, 17.0], [px + 90.0, py - 6.0, 6.0, 8.5], 0xFFFFFFFF);
        for i in 0..super::PARTY_SIZE {
            let r = slot_rect(x, y, i);
            // The dragged slot's place shows empty.
            let found = at_slot(&p.mons, i).filter(|_| s.swap_source != Some(i));
            party_slot(host, d, found.map(|f| f.1), r, hovered(mouse, r), found.is_some_and(|(k, _)| k == s.slot), s.swap);
        }
        if let Some((_, o)) = s.swap_source.and_then(|i| at_slot(&p.mons, i)) {
            let r = [mouse[0] - 23.0, mouse[1] - 13.5, 46.0, 27.0];
            party_slot(host, d, Some(o), r, true, o["uuid"] == m["uuid"], s.swap);
        }
    } else {
        s.swap = false;
        s.swap_source = None;
    }
    s.side = side;

    let e = [x + EXIT[0], y + EXIT[1], EXIT[2], EXIT[3]];
    blit(d, "common/back_button", [0.0, if hovered(mouse, e) { 13.0 } else { 0.0 }, 26.0, 13.0], e, 0xFFFFFFFF);
    blit(d, "common/back_button_icon", [0.0, 0.0, 21.0, 11.0], [e[0] + 7.0, e[1] + 4.0, 10.5, 5.5], 0xFFFFFFFF);
}

/// PartySlotWidget at `r` (46x27): lit when hovered or selected (an empty slot only while swapping).
fn party_slot(host: &dyn ClientHost, d: &mut dyn DrawContext, mon: Option<&Value>, r: [f32; 4], hover: bool, selected: bool, swap: bool) {
    let lit = hover || selected;
    let tex = match mon {
        Some(o) if num(o, "hp") <= 0.0 => "summary/summary_party_slot_fainted",
        Some(_) => "summary/summary_party_slot",
        None => "summary/summary_party_slot_empty",
    };
    let v = if lit && (mon.is_some() || swap) { 27.0 } else { 0.0 };
    blit(d, tex, [0.0, v, 46.0, 27.0], r, 0xFFFFFFFF);
    let Some(o) = mon else { return };
    let [sx, sy, ..] = r;
    blit(d, &ball_tex(o), [0.0, 0.0, 18.0, 22.0], [sx - 2.0, sy - 3.0, 9.0, 11.0], 0xFFFFFFFF);
    let ratio = (num(o, "hp") / num(o, "maxhp").max(1.0)).clamp(0.0, 1.0);
    let (r_, g_) = depletable_red_green(ratio);
    d.fill([sx + 4.0, sy + 25.0, ratio * 37.0, 1.0], argb(rgb(r_ * 0.8, g_ * 0.8, 0.27), 1.0));
    // Not cut off, from the 25 px portrait's middle 3 up
    let animate = crate::render::gui_animates(&crate::config::get().summaryProfileAnimations, lit);
    mon_model(d, o, crate::render::GuiPlace { clip: [sx - 6.0, sy - 24.0, sx + 31.0, sy + 27.0], at: [sx + 12.5, sy - 3.0], frame: slot_frame(2.5 * 4.5), animate });
    text(d, display_name(o), sx + 4.0, sy + 20.0, 0.5, 1.0, false, None);
    if let Some((.., icon)) = gender(o) {
        blit(d, icon, [0.0, 0.0, 5.0, 7.0], [sx + 40.0, sy + 20.0, 2.5, 3.5], 0xFFFFFFFF);
    }
    let lv = format!("Lv.{}", o["level"]);
    let w = d.text_width(&lv);
    text(d, Text::translate("cobblemon.ui.lv.number", vec![Text::literal(o["level"].to_string())]), sx + 31.0, sy + 13.0, 0.5, 1.0, true, Some(w));
    // The held item's icon at half scale.
    let held = o["heldItem"].as_str().unwrap_or("");
    if !held.is_empty() {
        crate::items::client::item_icon(host, d, held, [sx + 14.0, sy + 9.5], 8.0);
    }
}

/// Right-aligned half-scale text ending at `right`.
fn right_text(d: &mut dyn DrawContext, s: String, right: f32, y: f32) {
    let w = d.text_width(&s);
    text(d, Text::literal(s), right - w * 0.5, y, 0.5, 1.0, true, None);
}

/// InfoWidget.
fn info(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, x: f32, y: f32) {
    blit(d, "summary/summary_info_base", [0.0, 0.0, 134.0, 148.0], [x, y, 134.0, 148.0], 0xFFFFFFFF);
    let big = |t: Text| t.with_style(style(true, true, None));
    let tr = |k: String| Text::translate(k, vec![]);
    let species = m["species"].as_str().unwrap_or("");
    let types: Vec<Text> = m["types"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_str).map(|t| tr(format!("cobblemon.type.{t}"))).collect());
    let type_text = match types.as_slice() {
        [a, b] => Text::translate("%s/%s", vec![a.clone(), b.clone()]),
        [a] => a.clone(),
        _ => Text::literal(""),
    };
    let ability = m["ability"].as_str().unwrap_or("");
    let rows = [
        ("pokedex_number", Text::literal(format!("{:04}", m["dex"].as_u64().unwrap_or(0)))),
        ("species", tr(format!("cobblemon.species.{species}.name"))),
        ("type", type_text),
        ("original_trainer", Text::literal(m["ot"].as_str().unwrap_or(""))),
        ("nature", tr(format!("cobblemon.nature.{}", m["nature"].as_str().unwrap_or("")))),
        ("ability", tr(format!("cobblemon.ability.{ability}"))),
    ];
    for (i, (label, value)) in rows.into_iter().enumerate() {
        let ry = y + 15.0 * i as f32 + 6.0;
        text(d, big(tr(format!("cobblemon.ui.info.{label}"))), x + 8.0, ry, 1.0, 1.0, true, None);
        text(d, big(value), x + 53.0, ry, 1.0, 1.0, true, None);
    }
    let desc = tr(format!("cobblemon.ability.{ability}.desc"));
    for (i, line) in host.text_split(&desc, 234).unwrap_or_default().into_iter().take(3).enumerate() {
        text(d, line, x + 8.0, y + 94.5 + 5.5 * i as f32, 0.5, 1.0, true, None);
    }
    text(d, tr("cobblemon.ui.info.experience_points".into()), x + 72.5, y + 125.0, 0.5, 1.0, true, None);
    text(d, tr("cobblemon.ui.info.to_next_level".into()), x + 72.5, y + 137.0, 0.5, 1.0, true, None);
    right_text(d, m["exp"].to_string(), x + 127.0, y + 125.0);
    // As InfoWidget computes it: the whole level's span, not what is left of it.
    let span = m["expNext"].as_u64().unwrap_or(0).saturating_sub(m["expLevel"].as_u64().unwrap_or(0));
    right_text(d, span.to_string(), x + 127.0, y + 137.0);
    d.fill([x + 72.0, y + 131.0, exp_ratio(m) * 55.0, 1.0], argb(EXP_RGB, 1.0));
}

/// MovesWidget with its MoveSlotWidgets.
fn moves(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, selected: Option<usize>, x: f32, y: f32, mouse: [f32; 2]) {
    blit(d, "summary/summary_moves_base", [0.0, 0.0, 134.0, 148.0], [x, y, 134.0, 148.0], 0xFFFFFFFF);
    let empty = vec![];
    let list = m["moves"].as_array().unwrap_or(&empty);
    for (i, mv) in list.iter().enumerate().take(4) {
        let r = [x + 13.0, y + 6.0 + 25.0 * i as f32, 108.0, 22.0];
        move_slot(d, mv, r, hovered(mouse, r), true);
        // ReorderMoveButtons: 8x6 arrows at half scale left of the slot, the hover texture below.
        for up in [true, false] {
            let b = reorder_rect(r, up);
            let tex = if up { "summary/summary_move_reorder_up" } else { "summary/summary_move_reorder_down" };
            blit(d, tex, [0.0, if hovered(mouse, b) { 6.0 } else { 0.0 }, 8.0, 6.0], b, 0xFFFFFFFF);
        }
        if selected == Some(i) {
            blit(d, "summary/summary_move_selected_overlay", [0.0, 0.0, 110.0, 24.0], [r[0] - 1.0, r[1] - 1.0, 110.0, 24.0], 0xFFFFFFFF);
        }
    }

    let half = |d: &mut dyn DrawContext, t: &str, icon: &str, row: f32| {
        blit(d, &format!("summary/summary_moves_icon_{icon}"), [0.0, 0.0, 10.0, 10.0], [x + 7.0, y + 114.5 + row, 5.0, 5.0], 0xFFFFFFFF);
        text(d, Text::translate(format!("cobblemon.ui.{t}"), vec![]), x + 14.0, y + 115.0 + row, 0.5, 1.0, true, None);
    };
    half(d, "power", "power", 0.0);
    half(d, "accuracy", "accuracy", 11.0);
    half(d, "effect", "effect", 22.0);
    let mv = selected.and_then(|i| list.get(i));
    let power = mv.and_then(|v| v["power"].as_u64()).filter(|&p| p > 0).map_or("—".into(), |p| p.to_string());
    let acc = mv.and_then(|v| v["accuracy"].as_u64()).filter(|&a| a > 0).map_or("—".into(), |a| format!("{a}%"));
    right_text(d, power, x + 62.5, y + 115.0);
    right_text(d, acc, x + 62.5, y + 126.0);
    let effect = mv.map_or("—".into(), |v| super::summary_tabs::effect_chance(v["effect"].as_f64().unwrap_or(0.0)));
    right_text(d, effect, x + 62.5, y + 137.0);
    if let Some(id) = mv.and_then(|v| v["id"].as_str()) {
        let desc = Text::translate(format!("cobblemon.move.{id}.desc"), vec![]);
        if d.push_clip([x + 69.0, y + 113.0, 60.0, 30.0]).is_ok() {
            for (i, line) in host.text_split(&desc, 120).unwrap_or_default().into_iter().enumerate() {
                text(d, line, x + 69.0, y + 113.0 + 5.0 * i as f32, 0.5, 1.0, true, None);
            }
            let _ = d.pop_clip();
        }
    }
}

/// ReorderMoveButton's place for the move slot at `r`.
fn reorder_rect(r: [f32; 4], up: bool) -> [f32; 4] {
    [r[0] - 11.5, r[1] + if up { 6.0 } else { 13.0 }, 4.0, 3.0]
}

/// MovesWidget.reorderMove: the move one place up or down, wrapping around.
fn reorder_target(i: usize, len: usize, up: bool) -> usize {
    if up { (i + len - 1) % len } else { (i + 1) % len }
}

/// MoveSlotButton (also the summary's MoveSlotWidget) for a client-view move at `r` (108x22).
pub(crate) fn move_slot(d: &mut dyn DrawContext, mv: &Value, r: [f32; 4], hover: bool, enabled: bool) {
    let big = |t: Text, c: Option<&str>| t.with_style(style(true, true, c));
    let alpha = if enabled { 1.0 } else { 0.7 };
    let kind = mv["type"].as_str().unwrap_or("normal");
    let hue = TYPES[type_index(kind)].1;
    let v = if hover && enabled { 22.0 } else { 0.0 };
    let base = if enabled { "summary/summary_move" } else { "summary/summary_move_disabled" };
    blit(d, base, [0.0, v, 108.0, 22.0], r, argb(hue, 1.0));
    blit(d, "summary/summary_move_overlay", [0.0, 0.0, 108.0, 22.0], r, 0xFFFFFFFF);
    blit(d, "summary/summary_move_overlay_bar", [0.0, 0.0, 47.0, 8.0], [r[0] + 60.0, r[1] + 13.0, 47.0, 8.0], 0xFFFFFFFF);
    let (pp, max) = (mv["pp"].as_u64().unwrap_or(0), mv["maxpp"].as_u64().unwrap_or(0));
    let color = if pp == 0 { Some("red") } else if pp * 2 <= max { Some("gold") } else { None };
    let s = format!("{pp}/{max}");
    let w = d.text_width(&s) + s.len() as f32;
    text(d, big(Text::literal(s), color), r[0] + 93.0, r[1] + 13.0, 1.0, alpha, true, Some(w));
    let cat = match mv["category"].as_str() {
        Some("physical") => 0.0,
        Some("special") => 1.0,
        _ => 2.0,
    };
    blit(d, "categories", [0.0, 16.0 * cat, 24.0, 16.0], [r[0] + 66.0, r[1] + 13.5, 12.0, 8.0], argb(0xFFFFFF, alpha));
    blit(d, "types", [36.0 * type_index(kind) as f32, 0.0, 36.0, 36.0], [r[0] + 2.0, r[1] + 2.0, 18.0, 18.0], argb(0xFFFFFF, alpha));
    let id = mv["id"].as_str().unwrap_or("");
    text(d, big(Text::translate(format!("cobblemon.move.{id}"), vec![]), None), r[0] + 28.0, r[1] + 2.0, 1.0, alpha, true, None);
}

/// A click on the summary; true when it hit something.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|p| {
        let Some(s) = p.summary.as_ref() else { return false };
        let (x, y) = origin(s.size);
        let (tab, slot) = (s.tab, s.slot);
        // NicknameEntryWidget: a click on the name focuses it; any other click unfocuses it, which saves.
        if hovered(mouse, [x + 12.0, y + 14.5, 50.0, 10.0]) {
            let s = p.summary.as_mut().unwrap();
            if s.nick.is_none() {
                s.nick = Some(s.shown_name.chars().take(super::MAX_NAME_LENGTH).collect());
            }
            return true;
        }
        commit_nick(p);
        // ModelWidget(playCryOnClick): a click on the portrait plays the cry animation.
        if let Some(m) = p.mons.get(slot).filter(|_| hovered(mouse, [x + 6.0, y + 32.0, 66.0, 66.0])) {
            crate::render::gui_cry(m["species"].as_str().unwrap_or(""));
        }
        if let Some(m) = p.mons.get(slot) {
            let s = p.summary.as_mut().unwrap();
            if let Some(close) = crate::evolution::client::click(m, tab, x, y, mouse) {
                s.close |= close;
                return true;
            }
        }
        // heldItemVisibilityButton: flips heldItemVisible here and tells the server (SetItemHiddenPacket).
        if hovered(mouse, [x + 3.0, y + 104.0, 16.0, 16.0]) {
            let Some(m) = p.mons.get_mut(slot) else { return false };
            if !m["heldItem"].as_str().unwrap_or("").is_empty() {
                let visible = m["heldItemVisible"].as_bool() == Some(false);
                m["heldItemVisible"] = Value::Bool(visible);
                let msg = format!("item_visible {} {visible}", m["uuid"].as_str().unwrap_or(""));
                p.outbox.push(msg);
                p.sounds.push("gui.click");
                return true;
            }
        }
        // MarkingButton: each click moves its marking to the next state (off, 1, 2).
        if let Some(i) = (0..6).find(|&i| hovered(mouse, super::summary_tabs::marking_rect(x, y, i))) {
            let Some(m) = p.mons.get(slot) else { return false };
            let own = super::summary_tabs::markings_of(m);
            let s = p.summary.as_mut().unwrap();
            let states = s.markings.get_or_insert(own);
            states[i] = (states[i] + 1) % 3;
            p.sounds.push("gui.click");
            return true;
        }
        if let Some(i) = (0..TABS.len()).find(|&i| hovered(mouse, tab_rect(x, y, i))) {
            if i != tab && tab == 3 {
                save_mark(p);
            }
            let s = p.summary.as_mut().unwrap();
            s.tab = i;
            s.selected_move = None;
            s.ride_style = 0;
            s.other_page = 0;
            p.sounds.push("gui.click");
            return true;
        }
        // PartyWidget.mouseClicked: the swap button toggles swapping; while on, a slot with a Pokémon is picked up.
        if !p.summary.as_ref().unwrap().side {
            let s = p.summary.as_mut().unwrap();
            if hovered(mouse, [x + 216.0 + 80.0, y + 24.0 - 9.0, 26.0, 14.0]) {
                s.swap = !s.swap;
                s.swap_source = None;
                p.sounds.push("gui.click");
                return true;
            }
            if s.swap {
                if let Some(i) = slot_at(x, y, mouse).filter(|&i| at_slot(&p.mons, i).is_some()) {
                    s.swap_source = Some(i);
                    p.sounds.push("pc.grab");
                }
                if slot_at(x, y, mouse).is_some() {
                    return true;
                }
            }
        }
        if let Some(i) = (0..super::PARTY_SIZE).find(|&i| hovered(mouse, slot_rect(x, y, i))).and_then(|i| at_slot(&p.mons, i)).map(|f| f.0) {
            if i != slot {
                save_mark(p);
                save_markings(p);
                p.sounds.push("gui.click");
            }
            let s = p.summary.as_mut().unwrap();
            s.slot = i;
            s.selected_move = None;
            s.ride_style = 0;
            s.other_page = 0;
            return true;
        }
        let sounds = &mut p.sounds;
        let s = p.summary.as_mut().unwrap();
        if hovered(mouse, [x + EXIT[0], y + EXIT[1], EXIT[2], EXIT[3]]) {
            s.close = true;
            sounds.push("gui.click");
            return true;
        }
        let (wx, wy) = (x + 77.0, y + 12.0);
        match tab {
            1 => {
                let Some(m) = p.mons.get(slot) else { return false };
                let len = m["moves"].as_array().map_or(0, |a| a.len().min(4));
                let hit = (0..len).flat_map(|i| [(i, true), (i, false)]).find(|&(i, up)| hovered(mouse, reorder_rect(move_rect(x, y, i), up)));
                if let Some((i, up)) = hit {
                    s.selected_move = None;
                    p.outbox.push(format!("move_swap {} {i} {}", m["uuid"].as_str().unwrap_or(""), reorder_target(i, len, up)));
                    sounds.push("gui.click");
                    return true;
                }
                if let Some(i) = (0..4).find(|&i| hovered(mouse, move_rect(x, y, i))) {
                    s.selected_move = if s.selected_move == Some(i) { None } else { Some(i) };
                    return true;
                }
            }
            2 => {
                let Some(m) = p.mons.get(slot) else { return false };
                let mut hit = false;
                if let Some(i) = super::summary_tabs::stat_tab_at(m, wx, wy, mouse) {
                    if i != s.stat_tab {
                        sounds.push("gui.click");
                    }
                    s.stat_tab = i;
                    hit = true;
                }
                // StatWidget.mouseClicked: on the Ride page, the middle cycles through the riding behaviours.
                let options = super::summary_tabs::stat_options(m);
                let styles = super::summary_tabs::ride_styles(m);
                if options[s.stat_tab.min(options.len() - 1)] == "ride" && styles > 1 && super::summary_tabs::center_hovered(wx, wy, mouse) {
                    s.ride_style = (s.ride_style.min(styles - 1) + 1) % styles;
                    sounds.push("gui.click");
                    hit = true;
                }
                if options[s.stat_tab.min(options.len() - 1)] == "other" {
                    if let Some(next) = super::summary_tabs::other_arrow_at(m, wx, wy, mouse) {
                        let pages = super::summary_tabs::other_pages(m);
                        s.other_page = (s.other_page.min(pages - 1) + if next { 1 } else { pages - 1 }) % pages;
                        sounds.push("gui.click");
                        hit = true;
                    }
                }
                if hit {
                    return true;
                }
            }
            3 => {
                let Some(m) = p.mons.get(slot) else { return false };
                let current = s.selected_mark.clone().unwrap_or_else(|| m["activeMark"].as_str().filter(|a| !a.is_empty()).map(String::from));
                // MarksWidget.mouseClicked: the big icon clears the selection; a slot with a mark selects it.
                if current.is_some() && super::summary_tabs::selected_icon_hovered(wx, wy, mouse) {
                    s.selected_mark = Some(None);
                    sounds.push("gui.click");
                    return true;
                }
                if let Some(mk) = super::summary_tabs::mark_at(m, wx, wy, s.mark_scroll, mouse) {
                    s.selected_mark = Some(Some(mk.id.to_string()));
                    sounds.push("gui.click");
                    return true;
                }
            }
            _ => {}
        }
        false
    })
}
