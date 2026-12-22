//! DialogueScreen: the box with the page's lines (revealed by the speaker's gibber), the speaker's name and portrait,
//! the options, the text field or the timer bar, on the shared "cobblemon" mod screen. Opened by
//! dialogue::OPENED, closed by dialogue::CLOSED; a click on the box skips a page without options, closing the
//! screen sends dialogue::ESCAPE.
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{
    ClientHost, DrawContext, GuiDraw, GuiEntity, GuiEntityLook, GuiEntityView, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId,
    SoundPlay, Text,
};
use serde_json::Value;

use crate::battle::ui::{argb, blit, hovered, text};

const MOD: &str = "cobblemon";
const BOX_W: f32 = 196.0;
const BOX_H: f32 = 74.0;
const PORTRAIT_W: f32 = 38.0;
const PORTRAIT_H: f32 = 36.0;
const NAME_H: f32 = 17.0;
const BAR_W: f32 = 186.0;
const BAR_H: f32 = 4.0;
const OPTION_H: f32 = 21.0;
const OPTION_NARROW: f32 = 96.0;
const OPTION_WIDE: f32 = 196.0;
const TEXT_INPUT_H: f32 = 21.0;
const SPACING: f32 = 4.0;
const LINE_W: f32 = 168.0;
const LINE_H: f32 = 12.0;
const TEXT_MAX: usize = 100;

#[derive(Default)]
struct Gui {
    dto: Value,
    speakers: Value,
    dialogue_background: Value,
    page_start: Option<Instant>,
    /// Characters of the lines revealed so far (gibberIndex), and when the last gibber sound played.
    gibber_index: usize,
    gibber_done: bool,
    last_gibber: f64,
    typed: String,
    open: bool,
    pending_open: bool,
    pending_close: bool,
    /// The server closed it (no escape to send).
    server_closed: bool,
    ticks: u32,
    waiting: bool,
    /// The screen size at the last draw, for clicks.
    size: [f32; 2],
    outbox: Vec<(&'static str, String)>,
    sounds: Vec<SoundPlay>,
}

static GUI: Mutex<Option<Gui>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Gui) -> R) -> R {
    f(GUI.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Gui::default))
}

pub fn is_open() -> bool {
    with(|g| g.open)
}

pub struct OpenedHandler;

impl IPayloadHandler for OpenedHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(v) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        with(|g| {
            let same = g.open && g.dto["id"] == v["id"];
            if v["init"] == true || !same {
                g.speakers = v["speakers"].clone();
                g.dialogue_background = v["dialogue"].clone();
                g.pending_open = !g.open;
            }
            g.dto = v;
            (g.page_start, g.gibber_index, g.gibber_done, g.last_gibber, g.waiting) = (Some(Instant::now()), 0, false, -1.0, false);
            g.typed.clear();
            g.pending_close = false;
        });
        Ok(())
    }
}

pub struct ClosedHandler;

impl IPayloadHandler for ClosedHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        with(|g| {
            if g.dto["id"] == v["id"] {
                g.pending_close = true;
                g.pending_open = false;
            }
        });
        Ok(())
    }
}

/// Opens and closes the screen as told, notices Escape, sends inputs and plays sounds.
pub fn client_tick(host: &mut dyn ClientHost) {
    let (open_now, close_now, escaped, out, sounds) = with(|g| {
        let open_now = std::mem::take(&mut g.pending_open);
        if open_now {
            (g.open, g.ticks, g.server_closed) = (true, 0, false);
        } else if g.open {
            g.ticks += 1;
        }
        let close_now = std::mem::take(&mut g.pending_close);
        let gone = g.open && !open_now && g.ticks > 2 && host.mod_screen() != Some(MOD);
        let escaped = gone && !close_now && g.dto["leagueCard"] != true;
        if close_now || gone {
            g.open = false;
        }
        (open_now, close_now, escaped, std::mem::take(&mut g.outbox), std::mem::take(&mut g.sounds))
    });
    if open_now && host.playing() {
        host.mod_screen_open(MOD);
    }
    if close_now && host.mod_screen() == Some(MOD) {
        host.mod_screen_close(MOD);
    }
    let mut out = out;
    if escaped {
        out.push((super::dialogue::ESCAPE, String::new()));
    }
    for (channel, m) in out {
        let _ = host.send_payload_to_server(&PayloadId(channel.into()), PayloadBytes(m.into_bytes()));
    }
    for s in sounds {
        host.play_local_sound(&s, 0);
    }
}

fn input_kind(g: &Gui) -> &str {
    g.dto["input"]["type"].as_str().unwrap_or("none")
}

fn send_input(g: &mut Gui, value: &str) {
    let id = g.dto["input"]["inputId"].as_str().unwrap_or("").to_string();
    g.outbox.push((super::dialogue::INPUT, format!("{id}\n{value}")));
    g.waiting = true;
}

/// The speaker's gibber, else the page's.
fn gibber(g: &Gui) -> Value {
    let page = &g.dto["page"];
    let s = page["speaker"].as_str().map_or(&Value::Null, |s| &g.speakers[s]["gibber"]);
    if page["gibber"].is_object() { page["gibber"].clone() } else { s.clone() }
}

fn tr(host: &dyn ClientHost, s: &str) -> String {
    host.text_string(&Text::translate(s, vec![])).unwrap_or_else(|_| s.to_string())
}

/// Word wrap to `width` pixels (Font.split).
fn wrap(d: &dyn DrawContext, s: &str, width: f32) -> Vec<String> {
    let mut out = vec![];
    for para in s.split('\n') {
        let mut cur = String::new();
        for word in para.split(' ') {
            let candidate = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if d.text_width(&candidate) > width && !cur.is_empty() {
                out.push(std::mem::replace(&mut cur, word.to_string()));
            } else {
                cur = candidate;
            }
        }
        out.push(cur);
    }
    out
}

fn rects(d: &dyn DrawContext, g: &Gui) -> (f32, f32, f32, Vec<[f32; 4]>) {
    let [w, h] = d.size();
    let cx = w / 2.0;
    let box_y = (h / 2.0 - BOX_H / 2.0 - 30.0).floor();
    let n = g.dto["input"]["options"].as_array().map_or(0, Vec::len);
    let vertical = g.dto["input"]["vertical"] == true;
    let (hs, vs) = if vertical { (0.0, SPACING + OPTION_H) } else { (SPACING + OPTION_NARROW, 0.0) };
    let start_x = cx - (n.saturating_sub(1) as f32 * hs) / 2.0;
    let start_y = box_y + BOX_H + 7.0;
    let ow = if vertical { OPTION_WIDE } else { OPTION_NARROW };
    let opts = (0..n).map(|i| [(start_x + i as f32 * hs).floor() - ow / 2.0, start_y + i as f32 * vs, ow, OPTION_H]).collect();
    (cx, (cx - BOX_W / 2.0).floor(), box_y, opts)
}

/// `cobblemon:textures/gui/x.png` -> the gui texture `x` blit takes.
fn gui_tex(t: &Value) -> Option<String> {
    let s = t.as_str()?;
    Some(s.split_once(':').map_or(s, |(_, p)| p).trim_start_matches("textures/gui/").trim_end_matches(".png").to_string())
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    with(|g| draw_gui(host, d, mouse, g));
}

fn draw_gui(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], g: &mut Gui) {
    g.size = d.size();
    if g.dto["leagueCard"] == true {
        if let Some(api) = super::provider() { (api.draw)(host, d, &g.dto, mouse); }
        return;
    }
    let (cx, box_x, box_y, opts) = rects(d, g);
    let page = g.dto["page"].clone();
    let elapsed = g.page_start.map_or(0.0, |s| s.elapsed().as_secs_f64());

    // the lines, revealed by the gibber (DialogueScreen.playGibberSpeak)
    let lines: Vec<String> = page["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|l| tr(host, l)).collect();
    let all: String = lines.join(", ");
    let gib = gibber(g);
    let gradual = gib["graduallyShowText"] == true;
    if gib.is_object() && !g.gibber_done {
        let interval = gib["interval"].as_f64().unwrap_or(0.1).max(0.01);
        let step = gib["step"].as_u64().unwrap_or(4) as usize;
        if elapsed - g.last_gibber >= interval || g.last_gibber < 0.0 {
            g.last_gibber = elapsed;
            g.gibber_index += step;
            let sounds: Vec<&str> = gib["sounds"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            if let Some(s) = sounds.get(crate::party::rand(sounds.len() as u32) as usize) {
                let r = |lo: &str, hi: &str, def: f64| {
                    let (a, b) = (gib[lo].as_f64().unwrap_or(def), gib[hi].as_f64().unwrap_or(def));
                    (a + (b - a) * crate::party::rand(1000) as f64 / 1000.0) as f32
                };
                g.sounds.push(SoundPlay::ui(s).with_pitch(r("minPitch", "maxPitch", 1.0)).with_volume(r("minVolume", "maxVolume", 1.0)));
            }
            if g.gibber_index >= all.chars().count() {
                g.gibber_done = true;
            }
        }
    }
    let shown = if gradual && !g.gibber_done { g.gibber_index } else { usize::MAX };

    // the box
    let bg = gui_tex(&page["background"]).or_else(|| gui_tex(&g.dialogue_background)).unwrap_or_else(|| "dialogue/dialogue_box".into());
    blit(d, &bg, [0.0, 0.0, BOX_W, BOX_H], [box_x, box_y, BOX_W, BOX_H], 0xFFFFFFFF);
    let color = page["textColor"].as_str().and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok()).unwrap_or(0x4C4C4C);
    let mut left = shown;
    let mut y = box_y + 7.0;
    for line in &lines {
        for row in wrap(d, line, LINE_W) {
            if left == 0 {
                break;
            }
            let visible: String = row.chars().take(left).collect();
            left = left.saturating_sub(row.chars().count());
            let _ = d.gui_paint(&[GuiDraw::Text { text: Text::literal(visible), x: (box_x + 14.0) as i32, y: y as i32, color: argb(color, 1.0), shadow: false }]);
            y += LINE_H;
        }
    }

    // the speaker: name and portrait
    let speaker = page["speaker"].as_str().map(|s| g.speakers[s].clone()).unwrap_or(Value::Null);
    if let Some(name) = speaker["name"].as_str() {
        let ny = box_y - NAME_H + 1.0;
        blit(d, "dialogue/dialogue_name", [0.0, 0.0, BOX_W, NAME_H], [box_x, ny, BOX_W, NAME_H], 0xFFFFFFFF);
        let name = tr(host, name);
        let w = d.text_width(&name);
        text(d, Text::literal(name), cx, ny + 5.0, 1.0, 1.0, true, Some(w));
    }
    let face = &speaker["face"];
    if face.is_object() {
        let left_side = face["left"] != false;
        let x = box_x - PORTRAIT_W;
        let py = box_y - NAME_H + 1.0;
        let px = if left_side { x + 1.0 } else { x + BOX_W + PORTRAIT_W - 1.0 };
        blit(d, "dialogue/dialogue_portrait_background", [0.0, 0.0, PORTRAIT_W, PORTRAIT_H], [px, py, PORTRAIT_W, PORTRAIT_H], 0xFFFFFFFF);
        portrait(host, d, face, [px + 3.0, py + 3.0, px + PORTRAIT_W - 3.0, py + PORTRAIT_H - 3.0], left_side);
        let frame = if left_side { "dialogue/dialogue_portrait_left" } else { "dialogue/dialogue_portrait_right" };
        blit(d, frame, [0.0, 0.0, PORTRAIT_W, PORTRAIT_H], [px, py, PORTRAIT_W, PORTRAIT_H], 0xFFFFFFFF);
        let ax = px + if left_side { PORTRAIT_W - 6.0 } else { 0.0 };
        blit(d, "dialogue/dialogue_box", [BOX_W, if left_side { 11.0 } else { 0.0 }, 6.0, 11.0], [ax, py + PORTRAIT_H - 6.0, 6.0, 11.0], 0xFFFFFFFF);
    }

    if gradual && !g.gibber_done {
        return; // renderInput: inputs wait for the text
    }
    let input = g.dto["input"].clone();
    // timer bar
    let deadline = input["deadline"].as_f64().unwrap_or(0.0);
    if deadline > 0.0 && input["showTimer"] == true {
        let (bx, by) = ((cx - BAR_W / 2.0).floor(), box_y + BOX_H - 1.0);
        blit(d, "dialogue/dialogue_timer_bar", [0.0, 0.0, BAR_W, BAR_H], [bx, by, BAR_W, BAR_H], 0xFFFFFFFF);
        let ratio = (1.0 - elapsed / deadline).clamp(0.0, 1.0) as f32;
        d.fill([bx + 4.0, by + 1.0, bx + 4.0 + (BAR_W - 8.0) * ratio, by + BAR_H - 1.0], argb(0xFFD040, 1.0));
    }
    match input_kind(g) {
        "option" => {
            let vertical = input["vertical"] == true;
            let tex = if vertical { "dialogue/dialogue_button_full" } else { "dialogue/dialogue_button" };
            for (o, r) in input["options"].as_array().into_iter().flatten().zip(&opts) {
                let selectable = o["selectable"] != false;
                let row = if !selectable { 2.0 } else if hovered(mouse, *r) && !g.waiting { 1.0 } else { 0.0 };
                blit(d, tex, [0.0, OPTION_H * row, r[2], OPTION_H], *r, 0xFFFFFFFF);
                let label = tr(host, o["text"].as_str().unwrap_or(""));
                let w = d.text_width(&label);
                let c = if selectable { 0xFFFFFF } else { 0x8D8D8D };
                let _ = d.gui_paint(&[GuiDraw::Text { text: Text::literal(label), x: (r[0] + (r[2] - w) / 2.0) as i32, y: (r[1] + 7.0) as i32, color: argb(c, 1.0), shadow: true }]);
            }
        }
        "text" => {
            let r = [box_x, box_y + BOX_H + 7.0, BOX_W, TEXT_INPUT_H];
            blit(d, "dialogue/dialogue_text_input", [0.0, 0.0, BOX_W, TEXT_INPUT_H], r, 0xFFFFFFFF);
            let cursor = if (elapsed * 2.0) as u64 % 2 == 0 { "_" } else { "" };
            let _ = d.gui_paint(&[GuiDraw::Text { text: Text::literal(format!("{}{cursor}", g.typed)), x: (r[0] + 6.0) as i32, y: (r[1] + 7.0) as i32, color: argb(0xFFFFFF, 1.0), shadow: true }]);
        }
        _ => {}
    }
}

/// RenderableFace: the speaker's model in the portrait frame. NPC and Pokémon faces (artificial or a referenced entity)
/// are drawPosablePortrait at 13 from the portrait widget's top middle, reversed on the right, through its scissor;
/// a player face is the entity itself.
fn portrait(host: &dyn ClientHost, d: &mut dyn DrawContext, face: &Value, rect: [f32; 4], left: bool) {
    let strings = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect() };
    let place = crate::render::GuiPlace { clip: rect, at: [(rect[0] + rect[2]) / 2.0, rect[1] - 3.0], frame: crate::render::GuiFrame::Portrait { scale: 13.0, reversed: !left }, animate: true };
    match face["type"].as_str() {
        Some("artificial") => {
            let id = face["identifier"].as_str().unwrap_or("");
            if face["modelType"] == "npc" {
                super::render::gui_npc(d, &super::res(id), &strings(&face["aspects"]), place);
            } else {
                crate::render::gui_pokemon(d, id.split(':').next_back().unwrap_or(id), &strings(&face["aspects"]), 0xFFFFFF, place);
            }
        }
        Some("reference") => {
            let Some(id) = face["entity"].as_u64().map(|i| i as u32) else { return };
            if let Some((resource, aspects)) = super::render::look_of(id) {
                super::render::gui_npc(d, &resource, &aspects, place);
            } else if crate::render::known(id) {
                let Some(kind) = host.entity(id).and_then(|e| e.kind(host)).map(|k| k.id(host).to_string()) else { return };
                let aspects = crate::render::drawn_aspects().into_iter().find(|a| a.0 == id).map(|a| a.1).unwrap_or_default();
                crate::render::gui_pokemon(d, kind.split(':').next_back().unwrap_or(&kind), &aspects, 0xFFFFFF, place);
            } else if let Some(e) = host.entity(id) {
                let look = GuiEntityLook::Turned { yaw: if left { 25.0 } else { -25.0 }, pitch: 0.0 };
                let _ = d.entity(&GuiEntity::Existing(e), GuiEntityView::new(rect, 40.0, 0.62, look));
            }
        }
        Some("player") => {
            let Some(p) = face["uuid"].as_str().and_then(|u| u128::from_str_radix(u, 16).ok()).and_then(|u| host.player(u)) else { return };
            let look = GuiEntityLook::Turned { yaw: if left { 25.0 } else { -25.0 }, pitch: 0.0 };
            let _ = d.entity(&GuiEntity::Existing(p.entity()), GuiEntityView::new(rect, 40.0, 0.62, look));
        }
        _ => {}
    }
}

/// A click on the box skips a page without options; a click on an option chooses it.
pub fn click(mouse: [f32; 2]) -> bool {
    with(|g| {
        if !g.open || g.waiting {
            return true;
        }
        if g.dto["leagueCard"] == true {
            if !super::provider().is_some_and(|api| (api.click)(&mut g.dto, g.size, mouse)) {
                g.pending_close = true;
            }
            return true;
        }
        let [w, h] = g.size;
        let cx = w / 2.0;
        let box_y = (h / 2.0 - BOX_H / 2.0 - 30.0).floor();
        let box_x = (cx - BOX_W / 2.0).floor();
        let gib = gibber(g);
        if hovered(mouse, [box_x, box_y, BOX_W, BOX_H]) {
            if gib["graduallyShowText"] == true && !g.gibber_done {
                if gib["allowSkip"] != false {
                    g.gibber_done = true;
                }
                return true;
            }
            let kind = input_kind(g).to_string();
            if g.dto["input"]["allowSkip"] != false && (kind == "none" || kind == "auto_continue") {
                send_input(g, "skip!");
            }
            return true;
        }
        if input_kind(g) == "option" && (gib["graduallyShowText"] != true || g.gibber_done) {
            let n = g.dto["input"]["options"].as_array().map_or(0, Vec::len);
            let vertical = g.dto["input"]["vertical"] == true;
            let (hs, vs) = if vertical { (0.0, SPACING + OPTION_H) } else { (SPACING + OPTION_NARROW, 0.0) };
            let ow = if vertical { OPTION_WIDE } else { OPTION_NARROW };
            let start_x = cx - (n.saturating_sub(1) as f32 * hs) / 2.0;
            for i in 0..n {
                let r = [(start_x + i as f32 * hs).floor() - ow / 2.0, box_y + BOX_H + 7.0 + i as f32 * vs, ow, OPTION_H];
                let o = g.dto["input"]["options"][i].clone();
                if hovered(mouse, r) && o["selectable"] != false {
                    g.sounds.push(SoundPlay::ui("cobblemon:gui.click"));
                    send_input(g, o["value"].as_str().unwrap_or(""));
                    return true;
                }
            }
        }
        true
    })
}

/// Typing into the text field; Enter sends it. Keeps the inventory key from closing the screen.
pub fn key(key: &str) -> bool {
    with(|g| {
        if !g.open {
            return false;
        }
        match key {
            "key.keyboard.escape" => false,
            "key.keyboard.backspace" if input_kind(g) == "text" => {
                g.typed.pop();
                true
            }
            "key.keyboard.enter" | "key.keyboard.keypad.enter" if input_kind(g) == "text" && !g.waiting => {
                let t = std::mem::take(&mut g.typed);
                send_input(g, &t);
                true
            }
            _ => true,
        }
    })
}

pub fn char_typed(ch: char) -> bool {
    with(|g| {
        if !g.open || input_kind(g) != "text" || ch.is_control() {
            return false;
        }
        if g.typed.chars().count() < TEXT_MAX {
            g.typed.push(ch);
        }
        true
    })
}
