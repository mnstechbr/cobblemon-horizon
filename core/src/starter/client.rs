//! Client side of starters: ClientGeneralPlayerData's starter flags, PartyOverlay's starter toast,
//! CobblemonPartyLockedKeyBinding (the summary key with an empty party) and StarterSelectionScreen with its
//! CategoryList, at Cobblemon's coordinates, in the shared "cobblemon" mod screen.
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, InputKeyEvent, KeyAction, PayloadBytes, PayloadHandleError, PayloadId, SoundPlay, Text};
use serde_json::Value;

use super::{Category, CATEGORIES};
use crate::battle::ui::{blit, hovered, style, text, TYPES};
use crate::party::client::{model_widget, slot_frame, SUMMARY};

const MOD: &str = "cobblemon";
const WHITE: u32 = 0xFFFFFFFF;
const BASE: [f32; 2] = [239.0, 197.0];
/// CategoryList: listX/Y offsets, pane size, MARGIN, HEADER_HEIGHT, BUTTON_SEPERATION, CONTAINER_BUTTON_SIZE.
const LIST: [f32; 4] = [134.0, 27.0, 97.0, 145.0];
const MARGIN: f32 = 4.0;
const HEADER: f32 = 7.0;
const SEP: f32 = 3.0;
const BUTTON: f32 = 25.0;
const CHOOSE: [f32; 4] = [13.0, 180.0, 106.0, 14.0];
const EXIT: [f32; 4] = [210.0, 181.0, 16.0, 12.0];
const SCROLLER_HEIGHT: f32 = 32.0;

#[derive(Default)]
struct Screen {
    category: usize,
    selection: usize,
    scroll: f32,
    /// VariableObjectSelectionScrollbar.scrollHoldOffset while the scroller is held.
    hold: Option<f32>,
    ticks: u32,
    size: [f32; 2],
    close: bool,
}

#[derive(Default)]
struct State {
    prompt: bool,
    locked: bool,
    selected: bool,
    /// CobblemonClient.checkedStarterScreen.
    checked: bool,
    skipped_shown: bool,
    /// ClientGeneralPlayerData.partySelectTutorialDone, and PartyTutorialToasts.toastAttached.
    party_tutorial: bool,
    tutorial_toast: bool,
    screen: Option<Screen>,
    opening: bool,
    outbox: Vec<String>,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

pub struct SyncHandler;

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let b = |k: &str| v[k].as_bool().unwrap_or(false);
        with(|s| {
            (s.prompt, s.locked, s.selected, s.party_tutorial) = (b("prompt"), b("locked"), b("selected"), b("party_tutorial"));
            // Sent on login: PartyTutorialToasts.reset.
            s.tutorial_toast = false;
            if b("open") {
                s.checked = true;
                s.screen = Some(Screen::default());
                s.opening = true;
            }
        });
        Ok(())
    }
}

/// CobblemonClient.onLogout: checkedStarterScreen, overlay.resetAttachedToast and PartyTutorialToasts.reset.
pub fn logout() {
    with(|s| (s.checked, s.tutorial_toast) = (false, false));
    *TOAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn open() -> bool {
    with(|s| s.screen.is_some())
}

/// The bound summary key as vanilla names it: letters show as their uppercase character.
fn summary_key(host: &dyn ClientHost) -> Text {
    let k = host.mod_key(MOD, SUMMARY).map_or("key.keyboard.m".into(), |(k, _)| k);
    match k.strip_prefix("key.keyboard.") {
        Some(c) if c.chars().count() == 1 => Text::literal(c.to_uppercase()),
        _ => Text::translate(k, vec![]),
    }
}

/// A key's InputConstants.Key.displayName as text component JSON: printable keys as their uppercase character.
fn key_json(host: &dyn ClientHost, id: &str, default: &str) -> serde_json::Value {
    let k = host.mod_key(MOD, id).map_or(default.into(), |(k, _)| k);
    match k.strip_prefix("key.keyboard.") {
        Some(c) if c.chars().count() == 1 => serde_json::json!(c.to_uppercase()),
        _ => serde_json::json!({"translate": k}),
    }
}

// ---- PartyTutorialToasts ----

fn party_tutorial_toast(host: &dyn ClientHost, hide: bool) {
    use crate::party::client::{DOWN, UP};
    // Up/down as arrows while bound to the arrow keys.
    let arrow = |id: &str, key: &str, arrow: &str| {
        if host.mod_key(MOD, id).is_none_or(|(k, _)| k == key) { serde_json::json!(arrow) } else { key_json(host, id, key) }
    };
    crate::toast::show(&serde_json::json!({
        "id": "party_tutorial", "icons": if hide { vec![] } else { vec!["cobblemon:pokedex_red"] }, "frame": crate::toast::FRAME, "p": -1.0, "c": 0, "hide": hide,
        "title": {"translate": "cobblemon.ui.party.party_select_title", "color": "red"},
        "desc": {"translate": "cobblemon.ui.party.party_select_description", "color": "dark_gray", "with": [
            arrow(UP, "key.keyboard.up", "↑"), arrow(DOWN, "key.keyboard.down", "↓"),
            key_json(host, crate::battle::ui::KEY, "key.keyboard.r"),
        ]},
    }));
}

/// PartyTutorialToasts.onOverlayRender.
pub fn party_overlay_drawn(host: &dyn ClientHost, party_size: usize) {
    if party_size > 1 && with(|s| !s.party_tutorial && !std::mem::replace(&mut s.tutorial_toast, true)) {
        party_tutorial_toast(host, false);
    }
}

/// PartyTutorialToasts.onArrowKeySwitchedSlot: PartyTutorialPacket and the toast hidden.
pub fn party_slot_switched(host: &dyn ClientHost, party_size: usize) {
    if party_size < 2 || with(|s| s.party_tutorial) {
        return;
    }
    let attached = with(|s| { s.outbox.push("party_tutorial".into()); s.tutorial_toast });
    if attached {
        party_tutorial_toast(host, true);
    }
}

/// CobblemonPartyLockedKeyBinding.hasPartyMembers for the summary key; StarterSelectionScreen.keyPressed closes on it.
pub fn input_key(host: &mut dyn ClientHost, ev: &mut InputKeyEvent<'_>) {
    if !matches!(ev.action, KeyAction::Press) || host.mod_key(MOD, SUMMARY).is_none_or(|(k, _)| k != ev.key) {
        return;
    }
    if open() {
        with(|s| s.screen.as_mut().map(|sc| sc.close = true));
        return;
    }
    if !host.playing() || crate::battle::ui::battle_active() {
        return;
    }
    let have = !crate::party::client::mons().is_empty();
    let (locked, selected, shown) = with(|s| (s.locked, s.selected, s.skipped_shown));
    if !selected && !have {
        if locked {
            let _ = host.chat_line(Text::translate("cobblemon.ui.starter.cannotchoose", vec![]).with_style(style(false, false, Some("red"))));
        } else {
            with(|s| s.outbox.push("request".into()));
        }
    } else if !locked && !selected && have && !shown {
        let t = Text::translate("cobblemon.ui.starter.skippedchoosing", vec![summary_key(host)]).with_style(style(false, false, Some("yellow")));
        let _ = host.chat_line(t);
        with(|s| s.skipped_shown = true);
    }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let (open, close, out) = with(|s| {
        let out = std::mem::take(&mut s.outbox);
        let Some(sc) = &mut s.screen else { return (false, false, out) };
        sc.ticks += 1;
        let open = std::mem::take(&mut s.opening);
        if sc.ticks > 2 && host.mod_screen() != Some(MOD) {
            s.screen = None;
            return (false, false, out);
        }
        let close = sc.close;
        if close {
            s.screen = None;
        }
        (open, close, out)
    });
    if open {
        host.mod_screen_open(MOD);
    }
    if close {
        host.mod_screen_close(MOD);
    }
    for msg in out {
        let _ = host.send_payload_to_server(&PayloadId(super::ACTION.into()), PayloadBytes(msg.into_bytes()));
    }
}

fn click_sound(host: &dyn ClientHost) {
    host.play_local_sound(&SoundPlay::ui("cobblemon:gui.click"), 0);
}

fn width(host: &dyn ClientHost, d: &dyn DrawContext, t: &Text, bold: bool) -> f32 {
    host.text_string(t).map_or(0.0, |s| d.text_width(&s) + if bold { s.chars().count() as f32 } else { 0.0 })
}

fn bold(t: Text, large: bool) -> Text {
    t.with_style(style(true, large, None))
}

fn species(props: &str) -> &str {
    props.split_whitespace().next().unwrap_or("")
}

// ---- toast ------------------------------------------------------------------------------------------------------

/// The toast's slide (ToastManager.ToastInstance): whether it wants to show, when its animation started (ms), and
/// how much of it was visible at the last frame.
static TOAST: Mutex<Option<(bool, u64, f32)>> = Mutex::new(None);
/// ToastInstance.SLIDE_ANIMATION_DURATION_MS.
const SLIDE_MS: u64 = 600;

/// ToastInstance.calculateVisiblePortion: squared progress of the slide, reversed while hiding.
fn visible_portion(showing: bool, elapsed_ms: u64) -> f32 {
    let f = (elapsed_ms as f32 / SLIDE_MS as f32).clamp(0.0, 1.0);
    let f = f * f;
    if showing { f } else { 1.0 - f }
}

/// ToastInstance.update: the portion to draw now (None once hidden and slid out). A change of visibility restarts the
/// slide from where it is and plays ui.toast.in / ui.toast.out, as Toast.Visibility.playSound.
fn toast_portion(host: &dyn ClientHost, want: bool) -> Option<f32> {
    let now = host.millis();
    let mut t = TOAST.lock().unwrap_or_else(|e| e.into_inner());
    let sound = |s: &str| { host.play_local_sound(&SoundPlay::ui(s), 0); };
    match *t {
        None if !want => return None,
        None => { *t = Some((true, now, 0.0)); sound("minecraft:ui.toast.in"); }
        Some((showing, _, portion)) if showing != want => {
            *t = Some((want, now.saturating_sub(((1.0 - portion) * SLIDE_MS as f32) as u64), portion));
            sound(if want { "minecraft:ui.toast.in" } else { "minecraft:ui.toast.out" });
        }
        _ => {}
    }
    let Some((showing, start, _)) = *t else { return None };
    let elapsed = now.saturating_sub(start);
    if !showing && elapsed > SLIDE_MS {
        *t = None;
        return None;
    }
    let portion = visible_portion(showing, elapsed);
    *t = Some((showing, start, portion));
    Some(portion)
}

/// PartyOverlay's starterToast (a CobblemonToast with the advancement frame): shown while the party is empty until the
/// starter screen was checked, sliding in and out at the top right as the vanilla toast manager moves it.
pub fn draw_toast(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    if !host.playing() {
        return;
    }
    // A party member arriving (a capture instead of the screen) dismisses it for good, as PartyOverlay does.
    let empty = crate::party::client::mons().is_empty();
    let show = with(|s| {
        s.checked |= !empty;
        s.prompt && !s.locked && !s.selected && !s.checked
    });
    if !show && TOAST.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
        return;
    }
    let key = summary_key(host);
    let desc = Text::translate("cobblemon.ui.starter.choose_starter_description", vec![key.clone()]).with_style(style(false, false, Some("dark_gray")));
    let lines = host.text_split(&desc, 125).unwrap_or_default();
    let h = 32.0 + lines.len().saturating_sub(1) as f32 * 10.0;
    // addToast: it waits for a free slot in the ToastManager's queue.
    let Some(y) = crate::toast::slot("starter", (h / 32.0).ceil() as usize) else { return };
    let Some(portion) = toast_portion(host, show) else { return };
    let [w, _] = d.size();
    // ToastManager: translate(guiWidth - toast.width() * visiblePortion, slot * 32)
    let x = w - 160.0 * portion;
    if !d.sprite("gui/sprites/toast/advancement", [0.0, 0.0, 160.0, 32.0], [x, y, 160.0, h], None) {
        eprintln!("[cobblemon] no toast sprite");
    }
    let title = Text::translate("cobblemon.ui.starter.choose_starter_title", vec![key]).with_style(style(false, false, Some("red")));
    text(d, title, x + 30.0, y + 7.0, 1.0, 1.0, false, None);
    for (i, line) in lines.into_iter().enumerate() {
        text(d, line, x + 30.0, y + 18.0 + 9.0 * i as f32, 1.0, 1.0, false, None);
    }
    crate::items::client::item_icon(host, d, "cobblemon:poke_ball", [x + 8.0, y + 8.0], 16.0);
}

// ---- StarterSelectionScreen -----------------------------------------------------------------------------------

fn origin(size: [f32; 2]) -> (f32, f32) {
    (((size[0] - BASE[0]) / 2.0).floor(), ((size[1] - BASE[1]) / 2.0).floor())
}

/// Buttons in a category: its Pokémon plus the random one.
fn items(c: &Category) -> usize {
    c.pokemon.len() + c.random as usize
}

/// CategoryList.createEntries: each entry's height (every category is followed by a MARGIN separator).
fn entry_height(c: &Category) -> f32 {
    let rows = ((c.pokemon.len() - if c.random { 0 } else { 1 }) / 3 + 1) as f32;
    BUTTON * rows + SEP * (rows + 1.0) + HEADER + 3.0
}

fn list_height() -> f32 {
    MARGIN + CATEGORIES.iter().map(|c| entry_height(c) + MARGIN).sum::<f32>()
}

fn max_scroll() -> f32 {
    (list_height() - LIST[3]).max(0.0)
}

/// Each category's top relative to the list, before scrolling.
fn entry_tops() -> Vec<f32> {
    let mut y = MARGIN;
    CATEGORIES.iter().map(|c| { let top = y; y += entry_height(c) + MARGIN; top }).collect()
}

fn button_rect(lx: f32, top: f32, i: usize) -> [f32; 4] {
    let (row, col) = ((i / 3) as f32, (i % 3) as f32);
    [lx + MARGIN + 5.0 + col * (BUTTON + 2.0), top + HEADER + 1.0 + SEP + row * (SEP + BUTTON), BUTTON, BUTTON]
}

/// mouseX in startX..(startX + size): Kotlin's inclusive ranges.
fn in_rect(m: [f32; 2], r: [f32; 4]) -> bool {
    m[0] >= r[0] && m[1] >= r[1] && m[0] <= r[0] + r[2] && m[1] <= r[1] + r[3]
}

fn unknown(d: &mut dyn DrawContext, x: f32, y: f32, scale: f32) {
    blit(d, "pokedex/platform_unknown", [0.0, 0.0, 390.0, 444.0], [x, y, 390.0 * scale, 444.0 * scale], WHITE);
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let Some((category, selection, scroll, ticks)) = with(|s| s.screen.as_mut().map(|sc| {
        sc.size = size;
        (sc.category, sc.selection, sc.scroll, sc.ticks)
    })) else { return };
    let (x, y) = origin(size);
    let cat = &CATEGORIES[category];
    let current = cat.pokemon.get(selection).map(|p| species(p));
    let data = current.and_then(crate::party::species);

    blit(d, "starterselection/background", [0.0, 0.0, 118.0, 100.0], [x + 6.0, y + 17.0, 118.0, 100.0], WHITE);
    // A frame every 3 ticks, 16 frames.
    let frame = ((ticks / 3) % 16) as f32;
    blit(d, "starterselection/background_poke_ball", [0.0, frame * 109.0, 109.0, 109.0], [x + 10.5, y + 12.5, 109.0, 109.0], WHITE);
    blit(d, "starterselection/platform_base", [0.0, 0.0, 113.0, 32.0], [x + 8.5, y + 88.0, 113.0, 32.0], WHITE);
    if let Some(t) = data.and_then(|s| s.types.first()) {
        blit(d, &format!("starterselection/starter_platform_base_{t}"), [0.0, 0.0, 113.0, 30.0], [x + 8.5, y + 82.0, 113.0, 30.0], WHITE);
    }
    blit(d, "pokedex/platform_shadow", [0.0, 0.0, 90.0, 20.0], [x + 43.0, y + 93.5, 45.0, 10.0], WHITE);
    match current {
        // ModelWidget(x + 6, y + 17, 118 x 100, baseScale 2.7, offsetY -12).
        Some(sp) => {
            crate::render::gui_pokemon(d, sp, &[], 0xFFFFFF, model_widget([x + 6.0, y + 17.0, 118.0, 100.0], 2.7, 35.0, -12.0));
        }
        None => unknown(d, x + 36.0, y + 36.0, 0.15),
    }
    blit(d, "starterselection/base", [0.0, 0.0, 239.0, 197.0], [x, y, 239.0, 197.0], WHITE);

    // TypeIcon(x + 65, y + 120, centeredX), and the single-type spacer.
    if let Some(s) = data {
        let icon = |d: &mut dyn DrawContext, t: &str, ix: f32| {
            let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0) as f32;
            blit(d, "types", [36.0 * i, 0.0, 36.0, 36.0], [ix, y + 120.0, 18.0, 18.0], WHITE);
        };
        let off = 9.0 + if s.types.len() > 1 { 7.5 } else { 0.0 };
        if let Some(t) = s.types.get(1) {
            icon(d, t, x + 65.0 + 15.0 - off);
        }
        if let Some(t) = s.types.first() {
            icon(d, t, x + 65.0 - off);
        }
        if s.types.len() == 1 {
            blit(d, "starterselection/type_spacer_single", [0.0, 0.0, 36.0, 12.0], [x + 47.0, y + 123.0, 36.0, 12.0], WHITE);
        }
    }

    crate::items::client::item_icon(host, d, "cobblemon:poke_ball", [x + 4.0, y + 3.0], 8.0);
    let name = match current {
        Some(sp) => Text::translate(format!("cobblemon.species.{sp}.name"), vec![]),
        None => Text::translate("cobblemon.ui.starter.random", vec![]),
    };
    text(d, bold(name, true), x + 14.0, y + 2.0, 1.0, 1.0, true, None);
    let dex = data.map_or("#????".into(), |s| format!("#{:04}", s.dex));
    text(d, bold(Text::literal(dex), true), x + 79.0, y + 1.0, 1.0, 1.0, true, None);
    let title = bold(Text::translate("cobblemon.ui.starter.title", vec![]), true);
    let tw = width(host, d, &title, true);
    text(d, title, x + 172.0, y + 11.0, 1.0, 1.0, true, Some(tw));

    let desc = match current {
        Some(sp) => Text::translate(format!("cobblemon.species.{sp}.desc"), vec![]),
        None => Text::translate("cobblemon.ui.starter.random_description", vec![]),
    };
    for (i, line) in host.text_split(&desc, 228).unwrap_or_default().into_iter().take(5).enumerate() {
        text(d, line, x + 8.0, y + 143.0 + 5.5 * i as f32, 0.5, 1.0, true, None);
    }

    let [bx, by, bw, bh] = CHOOSE;
    let choose = [x + bx, y + by, bw, bh];
    let v = if hovered(mouse, choose) { bh } else { 0.0 };
    blit(d, "starterselection/choose_button", [0.0, v, bw, bh], choose, WHITE);
    let label = bold(Text::translate("cobblemon.ui.starter.choosebutton", vec![]), true);
    let lw = width(host, d, &label, true);
    text(d, label, x + bx + bw / 2.0, y + by + bh / 2.0 - 5.0, 1.0, 1.0, true, Some(lw));
    // shortcut: the exit button's hover texture (starterselection_exit.png) is missing from Cobblemon's own resources
    // too, so nothing is drawn there; the click still closes.

    draw_list(host, d, mouse, x + LIST[0], y + LIST[1], category, selection, scroll);
}

#[allow(clippy::too_many_arguments)]
fn draw_list(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], lx: f32, ly: f32, category: usize, selection: usize, scroll: f32) {
    let [_, _, lw, lh] = LIST;
    if d.push_clip([lx, ly, lw, lh]).is_err() {
        return;
    }
    let in_list = in_rect(mouse, [lx, ly, lw, lh]);
    for ((ci, c), top) in CATEGORIES.iter().enumerate().zip(entry_tops()) {
        let top = ly + top - scroll.floor();
        let h = entry_height(c);
        if top >= ly + lh || top + h <= ly {
            continue;
        }
        let cx = lx + MARGIN;
        blit(d, "starterselection/selection_container_header", [0.0, 0.0, 89.0, 7.0], [cx, top, 89.0, HEADER], WHITE);
        let label = bold(Text::translate(format!("cobblemon.starterselection.category.{}", c.key), vec![]), false);
        let w = width(host, d, &label, true);
        text(d, label, cx + 44.5, top + 2.0, 0.5, 1.0, true, Some(w));
        let rows = ((items(c) - 1) / 3 + 1) as f32;
        let inner = BUTTON * rows + SEP * (rows + 1.0);
        blit(d, "starterselection/selection_container_edge", [0.0, 0.0, 89.0, 1.0], [cx, top + HEADER, 89.0, 1.0], WHITE);
        blit(d, "starterselection/selection_container", [0.0, 0.0, 89.0, 1.0], [cx, top + HEADER + 1.0, 89.0, inner], WHITE);
        blit(d, "starterselection/selection_container_edge", [0.0, 0.0, 89.0, 1.0], [cx, top + HEADER + 1.0 + inner, 89.0, 1.0], WHITE);
        blit(d, "starterselection/selection_container_footer", [0.0, 0.0, 89.0, 1.0], [cx, top + HEADER + 2.0 + inner, 89.0, 1.0], WHITE);
        for i in 0..items(c) {
            let r = button_rect(lx, top, i);
            let tex = if ci == category && i == selection { "starter_selection_active" } else { "starter_selection" };
            let v = if in_list && in_rect(mouse, r) { BUTTON } else { 0.0 };
            blit(d, &format!("starterselection/{tex}"), [0.0, v, BUTTON, BUTTON], r, WHITE);
            match c.pokemon.get(i) {
                // from the button's top middle 6 up at 3.5 * 4.5, still; cut off by the list
                Some(p) => {
                    let clip = [r[0] - 6.0, (r[1] - 30.0).max(ly), r[0] + BUTTON + 6.0, (r[1] + BUTTON).min(ly + lh)];
                    let place = crate::render::GuiPlace { clip, at: [r[0] + BUTTON / 2.0, r[1] - 6.0], frame: slot_frame(3.5 * 4.5), animate: false };
                    crate::render::gui_pokemon(d, species(p), &[], 0xFFFFFF, place);
                }
                None => unknown(d, r[0] + 4.5, r[1] + 3.5, 0.04),
            }
        }
    }
    let _ = d.pop_clip();
    // VariableObjectSelectionScrollbar at listX + 97, shown when the list overflows.
    let max = max_scroll();
    if max > 0.0 {
        let sx = lx + lw;
        let _ = d.sprite("gui/sprites/widget/scroller_background", [0.0, 0.0, 6.0, 32.0], [sx, ly, 3.0, lh], None);
        let pos = scroll / max * (lh - SCROLLER_HEIGHT);
        let _ = d.sprite("gui/sprites/widget/scroller", [0.0, 0.0, 6.0, 32.0], [sx, ly + pos, 3.0, SCROLLER_HEIGHT], None);
    }
}

/// A click on the open screen; true when it hit something.
pub fn click(host: &dyn ClientHost, mouse: [f32; 2]) -> bool {
    let hit = with(|s| {
        let Some(sc) = &mut s.screen else { return None };
        let (x, y) = origin(sc.size);
        let [bx, by, bw, bh] = CHOOSE;
        if hovered(mouse, [x + bx, y + by, bw, bh]) {
            let c = &CATEGORIES[sc.category];
            sc.close = true;
            let msg = format!("select {} {}", c.name, sc.selection);
            s.outbox.push(msg);
            return Some(true);
        }
        let [ex, ey, ew, eh] = EXIT;
        if hovered(mouse, [x + ex, y + ey, ew, eh]) {
            sc.close = true;
            return Some(true);
        }
        let (lx, ly) = (x + LIST[0], y + LIST[1]);
        // VariableObjectSelectionScrollbar.mouseClicked: off the scroller jumps it under the mouse; then it is held.
        let (sx, lh, max) = (lx + LIST[2], LIST[3], max_scroll());
        sc.hold = None;
        if max > 0.0 && (sx..=sx + 3.0).contains(&mouse[0].floor()) && (ly..=ly + lh).contains(&mouse[1].floor()) {
            let mut pos = sc.scroll / max * (lh - SCROLLER_HEIGHT);
            if !(ly + pos..=ly + pos + SCROLLER_HEIGHT).contains(&mouse[1]) {
                sc.scroll = ((mouse[1] - ly - SCROLLER_HEIGHT / 2.0) / (lh - SCROLLER_HEIGHT)).clamp(0.0, 1.0) * max;
                pos = sc.scroll / max * (lh - SCROLLER_HEIGHT);
            }
            sc.hold = Some(mouse[1] - ly - pos);
            return Some(false);
        }
        if !in_rect(mouse, [lx, ly, LIST[2], LIST[3]]) {
            return None;
        }
        for ((ci, c), top) in CATEGORIES.iter().enumerate().zip(entry_tops()) {
            let top = ly + top - sc.scroll.floor();
            if let Some(i) = (0..items(c)).find(|&i| in_rect(mouse, button_rect(lx, top, i))) {
                (sc.category, sc.selection) = (ci, i);
                return Some(true);
            }
        }
        None
    });
    // The scroller plays no sound (playDownSound is empty).
    if hit == Some(true) {
        click_sound(host);
    }
    hit.is_some()
}

/// VariableObjectSelectionScrollbar.mouseDragged: the scroller follows the mouse, keeping where it was held.
pub fn drag(mouse: [f32; 2]) -> bool {
    with(|s| {
        let Some(sc) = &mut s.screen else { return false };
        let Some(off) = sc.hold else { return false };
        let ly = origin(sc.size).1 + LIST[1];
        sc.scroll = ((mouse[1] - ly - off) / (LIST[3] - SCROLLER_HEIGHT)).clamp(0.0, 1.0) * max_scroll();
        true
    })
}

/// VariableObjectSelectionList.mouseScrolled: listHeight / children / 2 a notch (children counts the separators).
pub fn scroll(amount: f64) {
    let children = (CATEGORIES.len() * 2 + 1) as f32;
    let step = (list_height() as i32 / children as i32 / 2) as f32;
    with(|s| {
        if let Some(sc) = &mut s.screen {
            sc.scroll = (sc.scroll - amount as f32 * step).clamp(0.0, max_scroll());
        }
    });
}

#[cfg(test)]
#[test]
fn list_layout() {
    assert!(CATEGORIES.iter().all(|c| entry_height(c) == 41.0));
    assert_eq!(list_height(), 4.0 + 11.0 * 45.0);
    assert_eq!(button_rect(0.0, 0.0, 4), [36.0, 39.0, 25.0, 25.0]);
    assert_eq!(max_scroll(), 499.0 - 145.0);
}

#[cfg(test)]
#[test]
fn toast_slide() {
    assert_eq!(visible_portion(true, 0), 0.0);
    assert_eq!(visible_portion(true, 300), 0.25);
    assert_eq!(visible_portion(true, 900), 1.0);
    assert_eq!(visible_portion(false, 300), 0.75);
    assert_eq!(visible_portion(false, 600), 0.0);
}
