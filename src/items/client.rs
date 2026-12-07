//! Client screens for items: InteractWheelGUI (held item, cosmetic item, ride and shoulder options) and PartySelectGUI with
//! its PartySlotButtons, and MoveSelectGUI with its MoveSlotButtons, at Cobblemon's coordinates. All live in the
//! shared "cobblemon" mod screen. A move-selecting item's party pick goes on to MoveSelectGUI, whose back button
//! returns to the party (OpenPartyMoveCallbackHandler).
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, Identifier, PayloadBytes, PayloadHandleError, PayloadId, Text};
use serde_json::Value;

use crate::battle::ui::{argb, blit, depletable_red_green, hovered, style, text};
use crate::party::client::{gender, mon_model, move_slot, slot_frame};

const MOD: &str = "cobblemon";
const WHITE: u32 = 0xFFFFFFFF;

enum Screen {
    /// createPokemonInteractGui: held item (N), cosmetic item (NE), ride (W), shoulder (NW).
    Wheel { entity: u32, enabled: bool, ride: bool, cosmetic: bool, shoulder: bool },
    /// `pick_move`: a pick opens that Pokémon's MoveSelectGUI instead of answering the server.
    Select { mons: Vec<Value>, pick_move: bool },
    /// `slot`: the party pick that led here (None: the server already knows the Pokémon); `back` reopens it.
    Moves { moves: Vec<Value>, slot: Option<usize>, back: Option<Vec<Value>> },
}

#[derive(Default)]
struct State {
    screen: Option<Screen>,
    /// Set by a payload handler; client_tick opens the mod screen.
    opening: bool,
    size: [f32; 2],
    ticks: u32,
    close: bool,
    outbox: Vec<String>,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

fn show(screen: Screen) {
    with(|s| *s = State { screen: Some(screen), opening: true, outbox: std::mem::take(&mut s.outbox), ..Default::default() });
}

pub struct WheelHandler;

impl IPayloadHandler for WheelHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        if let Some(entity) = v["entity"].as_u64() {
            let b = |k: &str| v[k].as_bool().unwrap_or(false);
            show(Screen::Wheel { entity: entity as u32, enabled: b("enabled"), ride: b("ride"), cosmetic: b("cosmetic"), shoulder: b("shoulder") });
        }
        Ok(())
    }
}

pub struct SelectHandler;

impl IPayloadHandler for SelectHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        if let Some(mons) = v["mons"].as_array() {
            show(Screen::Select { mons: mons.clone(), pick_move: v["pickMove"].as_bool().unwrap_or(false) });
        }
        Ok(())
    }
}

pub struct MovesHandler;

impl IPayloadHandler for MovesHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        if let Some(moves) = v["moves"].as_array() {
            show(Screen::Moves { moves: moves.clone(), slot: None, back: None });
        }
        Ok(())
    }
}

pub fn open() -> bool {
    with(|s| s.screen.is_some())
}

pub fn client_tick(host: &mut dyn ClientHost) {
    super::display::client_tick(host);
    super::tm_machine::client_tick(host);
    let (open, close, out) = with(|s| {
        let out = std::mem::take(&mut s.outbox);
        if s.screen.is_none() {
            return (false, false, out);
        }
        s.ticks += 1;
        let open = std::mem::take(&mut s.opening);
        // Escape closed it (the first ticks wait for the screen to open).
        if s.ticks > 2 && host.mod_screen() != Some(MOD) {
            s.screen = None;
            return (false, false, out);
        }
        let close = std::mem::take(&mut s.close);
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

/// An item's icon from its id, `size` pixels square; nothing for "" or an unknown id.
pub(crate) fn item_icon(host: &dyn ClientHost, d: &mut dyn DrawContext, id: &str, at: [f32; 2], size: f32) {
    if id.is_empty() || id == "minecraft:air" {
        return; // heldItem.isEmpty
    }
    if let Some(key) = Identifier::parse(id).ok().and_then(|i| host.item_key(&i)) {
        d.item(key, at, size);
    }
}

// ---- InteractWheelGUI -----------------------------------------------------------------------------------------

/// The eight buttons: offset from the wheel's corner, size, texture suffix. The Pokémon wheel uses N, NE, W and NW.
pub(crate) const BUTTONS: [([f32; 2], [f32; 2], &str); 8] = [
    ([55.0, 0.0], [60.0, 27.0], "north"),
    ([109.0, 12.0], [49.0, 49.0], "northeast"),
    ([143.0, 55.0], [27.0, 60.0], "east"),
    ([109.0, 109.0], [49.0, 49.0], "southeast"),
    ([55.0, 143.0], [60.0, 27.0], "south"),
    ([12.0, 109.0], [49.0, 49.0], "southwest"),
    ([0.0, 55.0], [27.0, 60.0], "west"),
    ([12.0, 12.0], [49.0, 49.0], "northwest"),
];

pub(crate) fn wheel_origin([w, h]: [f32; 2]) -> (f32, f32) {
    ((w - 170.0) / 2.0, (h - 170.0) / 2.0)
}

fn north_rect(size: [f32; 2]) -> [f32; 4] {
    let (x, y) = wheel_origin(size);
    [x + 55.0, y, 60.0, 27.0]
}

/// A wheel button's rect by its index in BUTTONS.
fn button_rect(size: [f32; 2], i: usize) -> [f32; 4] {
    let (x, y) = wheel_origin(size);
    let ([ox, oy], [w, h], _) = BUTTONS[i];
    [x + ox, y + oy, w, h]
}

/// An option's icon at InteractWheelButton.getIconPosition (half scale), greyed when disabled, with its tooltip.
fn wheel_option(d: &mut dyn DrawContext, r: [f32; 4], icon_off: [f32; 2], icon: &str, tooltip: &str, on: bool, mouse: [f32; 2]) {
    let tint = if on { WHITE } else { argb(0xFFFFFF, 0.2) };
    blit(d, &format!("interact/interact_wheel_icon_{icon}"), [0.0, 0.0, 32.0, 32.0], [r[0] + icon_off[0], r[1] + icon_off[1], 16.0, 16.0], tint);
    if on && hovered(mouse, r) {
        let _ = d.gui_tooltip(&[Text::translate(tooltip, vec![])], mouse);
    }
}

fn draw_wheel(d: &mut dyn DrawContext, enabled: bool, ride: bool, cosmetic: bool, shoulder: bool, mouse: [f32; 2], size: [f32; 2]) {
    let (x, y) = wheel_origin(size);
    blit(d, "interact/interact_wheel_base", [0.0, 0.0, 170.0, 170.0], [x, y, 170.0, 170.0], WHITE);
    for (i, ([ox, oy], [w, h], dir)) in BUTTONS.iter().enumerate() {
        let r = [x + ox, y + oy, *w, *h];
        let on = (i == 0 && enabled) || (i == 1 && cosmetic) || (i == 6 && ride) || (i == 7 && shoulder);
        let v = if on && hovered(mouse, r) { *h } else { 0.0 };
        blit(d, &format!("interact/interact_wheel_button_{dir}"), [0.0, v, *w, *h], r, if on { WHITE } else { argb(0xFFFFFF, 0.4) });
    }
    crate::riding::client::wheel_draw(d, x, y, ride, mouse);
    wheel_option(d, button_rect(size, 1), [18.5, 14.5], "cosmetic_item", "cobblemon.ui.interact.give.cosmetic_item", cosmetic, mouse);
    wheel_option(d, button_rect(size, 7), [14.5, 14.5], "shoulder", "cobblemon.ui.interact.mount.shoulder", shoulder, mouse);
    let n = north_rect(size);
    let icon_tint = if enabled { WHITE } else { argb(0xFFFFFF, 0.2) };
    blit(d, "interact/interact_wheel_icon_held_item", [0.0, 0.0, 32.0, 32.0], [n[0] + 22.0, n[1] + 5.5, 16.0, 16.0], icon_tint);
    if enabled && hovered(mouse, n) {
        let _ = d.gui_tooltip(&[Text::translate("cobblemon.ui.interact.give.item", vec![])], mouse);
    }
}

// ---- PartySelectGUI -------------------------------------------------------------------------------------------

fn select_origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - 163.0) / 2.0).floor(), ((h - 132.0) / 2.0).floor())
}

fn slot_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    let (mut sx, mut sy) = (x + 11.0, y + 23.0);
    if i > 0 {
        let odd = i % 2 == 1;
        sx += if odd { 74.0 } else { 0.0 };
        sy += 31.0 * ((i - i % 2) / 2) as f32 - if odd { 8.0 } else { 0.0 };
    }
    [sx, sy, 69.0, 27.0]
}

fn exit_rect(x: f32, y: f32) -> [f32; 4] {
    [x + 134.0, y + 116.0, 26.0, 13.0]
}

fn num(m: &Value, k: &str) -> f32 {
    m[k].as_f64().unwrap_or(0.0) as f32
}

fn draw_select(host: &dyn ClientHost, d: &mut dyn DrawContext, mons: &[Value], mouse: [f32; 2], size: [f32; 2]) {
    let (x, y) = select_origin(size);
    blit(d, "interact/party_select", [0.0, 0.0, 163.0, 132.0], [x, y, 163.0, 132.0], WHITE);
    let title = Text::translate("cobblemon.ui.party", vec![]).with_style(style(true, true, None));
    let tw = d.text_width("Party");
    text(d, title, x + 37.0, y + 1.5, 1.0, 1.0, true, Some(tw));
    blit(d, "interact/party_select_spacer", [0.0, 0.0, 79.0, 12.0], [x + 86.5, y + 111.0, 39.5, 6.0], WHITE);
    let e = exit_rect(x, y);
    blit(d, "common/back_button", [0.0, if hovered(mouse, e) { 13.0 } else { 0.0 }, 26.0, 13.0], e, WHITE);
    blit(d, "common/back_button_icon", [0.0, 0.0, 21.0, 11.0], [e[0] + 7.0, e[1] + 4.0, 10.5, 5.5], WHITE);

    for (i, m) in mons.iter().enumerate().take(6) {
        let r = slot_rect(x, y, i);
        let [sx, sy, ..] = r;
        let enabled = m["enabled"].as_bool().unwrap_or(false);
        let fainted = num(m, "hp") <= 0.0;
        let tex = if fainted { "interact/party_select_slot_fainted" } else { "interact/party_select_slot" };
        let v = if !enabled { 54.0 } else if hovered(mouse, r) { 27.0 } else { 0.0 };
        blit(d, tex, [0.0, v, 69.0, 27.0], r, WHITE);
        let alpha = if enabled { 1.0 } else { 0.7 };
        if let Some(status) = m["status"].as_str().filter(|s| !s.is_empty()) {
            blit(d, &format!("interact/party_select_status_{status}"), [0.0, 0.0, 37.0, 5.0], [sx + 27.0, sy + 22.0, 37.0, 5.0], WHITE);
            let label = Text::translate(format!("cobblemon.ui.status.{status}"), vec![]).with_style(style(true, false, None));
            text(d, label, sx + 32.5, sy + 22.5, 0.5, alpha, true, None);
        }
        let species = m["species"].as_str().unwrap_or("");
        // PartySlotButton: from (13, -2) at 10, not cut off, animated while hovered
        let place = crate::render::GuiPlace { clip: [sx - 6.0, sy - 24.0, sx + 32.0, sy + 27.0], at: [sx + 13.0, sy - 2.0], frame: slot_frame(10.0), animate: hovered(mouse, r) };
        mon_model(d, m, place);
        blit(d, "ball/poke_ball", [0.0, 0.0, 18.0, 22.0], [sx - 2.0, sy - 3.0, 9.0, 11.0], WHITE);
        let lv = Text::translate("cobblemon.ui.lv.number", vec![Text::literal(m["level"].to_string())]);
        text(d, lv, sx + 24.0, sy + 6.5, 0.5, alpha, true, None);
        text(d, Text::translate(format!("cobblemon.species.{species}.name"), vec![]), sx + 24.0, sy + 12.5, 0.5, alpha, true, None);
        if let Some((.., icon)) = gender(m) {
            blit(d, icon, [0.0, 0.0, 5.0, 7.0], [sx + 60.5, sy + 12.5, 2.5, 3.5], WHITE);
        }
        let (hp, max) = (num(m, "hp"), num(m, "maxhp").max(1.0));
        let ratio = (hp / max).clamp(0.0, 1.0);
        let (rd, gr) = depletable_red_green(ratio);
        let c = (((rd * 0.8 * 255.0) as u32) << 16) | (((gr * 0.8 * 255.0) as u32) << 8) | (0.27 * 255.0) as u32;
        d.fill([sx + 1.0, sy + 20.0, 65.0 * ratio, 1.0], argb(c, 1.0));
        let hp_text = format!("{}/{}", hp as u32, max as u32);
        let w = d.text_width(&hp_text);
        text(d, Text::literal(hp_text), sx + 14.0, sy + 22.5, 0.5, alpha, true, Some(w));
        item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [sx + 14.0, sy + 9.5], 8.0);
    }
}

// ---- MoveSelectGUI --------------------------------------------------------------------------------------------

fn moves_origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - 122.0) / 2.0).floor(), ((h - 133.0) / 2.0).floor())
}

fn move_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + 7.0, y + 7.0 + 25.0 * i as f32, 108.0, 22.0]
}

fn moves_exit_rect(x: f32, y: f32) -> [f32; 4] {
    [x + 92.0, y + 115.0, 26.0, 13.0]
}

fn draw_moves(d: &mut dyn DrawContext, moves: &[Value], mouse: [f32; 2], size: [f32; 2]) {
    let (x, y) = moves_origin(size);
    blit(d, "interact/move_select", [0.0, 0.0, 122.0, 133.0], [x, y, 122.0, 133.0], WHITE);
    for (i, mv) in moves.iter().enumerate().take(4) {
        let r = move_rect(x, y, i);
        move_slot(d, mv, r, hovered(mouse, r), mv["enabled"].as_bool().unwrap_or(false));
    }
    let e = moves_exit_rect(x, y);
    blit(d, "common/back_button", [0.0, if hovered(mouse, e) { 13.0 } else { 0.0 }, 26.0, 13.0], e, WHITE);
    blit(d, "common/back_button_icon", [0.0, 0.0, 21.0, 11.0], [e[0] + 7.0, e[1] + 4.0, 10.5, 5.5], WHITE);
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    s.size = size;
    match &s.screen {
        Some(Screen::Wheel { enabled, ride, cosmetic, shoulder, .. }) => draw_wheel(d, *enabled, *ride, *cosmetic, *shoulder, mouse, size),
        Some(Screen::Select { mons, .. }) => draw_select(host, d, mons, mouse, size),
        Some(Screen::Moves { moves, .. }) => draw_moves(d, moves, mouse, size),
        None => {}
    }
}

/// A click on the open screen; true when it hit something.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|s| {
        let size = s.size;
        // A screen to switch to (party pick → its moves, move select back → the party).
        let mut next = None;
        let msg = match &s.screen {
            Some(Screen::Wheel { entity, enabled, ride, cosmetic, shoulder }) => {
                let (x, y) = wheel_origin(size);
                for (i, on, action) in [(1, *cosmetic, "cosmetic"), (7, *shoulder, "shoulder")] {
                    if hovered(mouse, button_rect(size, i)) {
                        if on {
                            s.outbox.push(format!("{action} {entity}"));
                            s.close = true;
                        }
                        return true;
                    }
                }
                if hovered(mouse, crate::riding::client::wheel_rect(x, y)) {
                    if !ride {
                        return true;
                    }
                    s.outbox.push(format!("ride {entity}"));
                    s.close = true;
                    return true;
                }
                if !hovered(mouse, north_rect(size)) {
                    return false;
                }
                if !enabled {
                    return true;
                }
                Some(format!("held {entity}"))
            }
            Some(Screen::Select { mons, pick_move }) => {
                let (x, y) = select_origin(size);
                if hovered(mouse, exit_rect(x, y)) {
                    s.close = true;
                    return true;
                }
                let Some(i) = (0..mons.len().min(6)).find(|&i| hovered(mouse, slot_rect(x, y, i))) else { return false };
                if !mons[i]["enabled"].as_bool().unwrap_or(false) {
                    return true;
                }
                if *pick_move {
                    let moves = mons[i]["moves"].as_array().cloned().unwrap_or_default();
                    next = Some(Screen::Moves { moves, slot: Some(i), back: Some(mons.clone()) });
                    None // the server hears of the party pick with the move (`move <slot> <move>`)
                } else {
                    Some(format!("select {i}"))
                }
            }
            Some(Screen::Moves { moves, slot, back }) => {
                let (x, y) = moves_origin(size);
                if hovered(mouse, moves_exit_rect(x, y)) {
                    match back {
                        Some(mons) => next = Some(Screen::Select { mons: mons.clone(), pick_move: true }),
                        None => {
                            s.close = true;
                            return true;
                        }
                    }
                    None
                } else {
                    let Some(i) = (0..moves.len().min(4)).find(|&i| hovered(mouse, move_rect(x, y, i))) else { return false };
                    if !moves[i]["enabled"].as_bool().unwrap_or(false) {
                        return true;
                    }
                    Some(format!("move {} {i}", slot.map_or("-".to_string(), |n| n.to_string())))
                }
            }
            None => return false,
        };
        s.outbox.extend(msg);
        match next {
            Some(screen) => s.screen = Some(screen),
            None => s.close = true,
        }
        true
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn party_select_slots() {
        assert_eq!(super::slot_rect(0.0, 0.0, 0)[..2], [11.0, 23.0]);
        assert_eq!(super::slot_rect(0.0, 0.0, 1)[..2], [85.0, 15.0]);
        assert_eq!(super::slot_rect(0.0, 0.0, 2)[..2], [11.0, 54.0]);
        assert_eq!(super::slot_rect(0.0, 0.0, 5)[..2], [85.0, 77.0]);
    }
}
