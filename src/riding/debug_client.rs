//! RidingStatsDebugGUI and RideSettingsEditorGUI (client/gui/debug/riding): the debug key asks the server, which
//! answers with the ride's stats, ranges and settings (debug.rs); Save sends them back. Same layout as the Kotlin:
//! style button, five sliders and Save on the left, min/max boxes and Save on the right, then Edit Ride Settings.
use std::sync::Mutex;

use mod_api::client::widgets::{Button, Outcome, TextField, WidgetId, Widgets};
use mod_api::{ClientHost, DrawContext, GuiDraw, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, Text};
use serde_json::{json, Value};

use super::debug::{REQUEST, UPDATE};
use crate::battle::ui::text;

const MOD: &str = "cobblemon";
const STYLES: [&str; 3] = ["LAND", "LIQUID", "AIR"];
const STATS: [(&str, &str); 5] = [("SPEED", "Speed"), ("ACCELERATION", "Acceleration"), ("SKILL", "Skill"), ("JUMP", "Jump"), ("STAMINA", "Stamina")];
const ROWS: [f32; 5] = [60.0, 90.0, 120.0, 150.0, 180.0];
/// EditBox's default text colour; the settings boxes' saved, invalid and changed colours.
const GREY: u32 = 0xFFE0E0E0;
const GREEN: u32 = 0xFF55FF55;
const RED: u32 = 0xFFFF5555;
const WHITE: u32 = 0xFFFFFFFF;

/// SettingsSlider: `value` 0..1 over min..max.
#[derive(Clone, Copy, Default)]
struct Slider {
    value: f64,
    min: f32,
    max: f32,
}

impl Slider {
    fn current(&self) -> i32 {
        (self.value * (self.max - self.min) as f64 + self.min as f64) as i32
    }
}

#[derive(Default)]
struct State {
    snap: Value,
    style: usize,
    /// RideSettingsEditorGUI is showing.
    settings: bool,
    w: Widgets,
    ids: Vec<WidgetId>,
    /// The settings page's (name, last saved value), in `ids[2..]` order.
    saved: Vec<(String, String)>,
    sliders: [Slider; 5],
    drag: Option<usize>,
    size: [f32; 2],
    outbox: Vec<String>,
    open: bool,
    ticks: u32,
}

static S: Mutex<Option<State>> = Mutex::new(None);

pub fn is_open() -> bool {
    S.lock().unwrap().is_some()
}

/// The key (toggleridingstatsgui): the server checks the ride, debug keys and permission.
pub fn request(host: &mut dyn ClientHost) {
    let _ = host.send_payload_to_server(&PayloadId(REQUEST.into()), PayloadBytes(b"{\"kind\":\"open\"}".to_vec()));
}

pub struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(snap) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        let style = STYLES.iter().position(|s| snap["style"] == *s).unwrap_or(0);
        *S.lock().unwrap() = Some(State { snap, style, open: true, ..Default::default() });
        Ok(())
    }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    if std::mem::take(&mut s.open) {
        host.mod_screen_open(MOD);
    } else {
        s.ticks += 1;
        if s.ticks > 2 && host.mod_screen() != Some(MOD) {
            *g = None;
            return;
        }
    }
    for m in std::mem::take(&mut s.outbox) {
        let _ = host.send_payload_to_server(&PayloadId(UPDATE.into()), PayloadBytes(m.into_bytes()));
    }
}

fn style_data(s: &State) -> &Value {
    &s.snap["styles"][STYLES[s.style]]
}

/// getRidingStatRange: 0..0 when the ride lacks the style.
fn range(s: &State, stat: &str) -> [i64; 2] {
    let r = &style_data(s)["ranges"][stat];
    [r[0].as_i64().unwrap_or(0), r[1].as_i64().unwrap_or(0)]
}

/// init(): the widgets for the page at this width (the boxes start empty, as a re-init leaves them).
fn build(s: &mut State, w: f32) {
    s.w = Widgets::new();
    s.ids.clear();
    let b = |s: &mut State, r: [f32; 4], label: &str| {
        let id = s.w.add_button(Button::new(r, Text::literal(label)));
        s.ids.push(id);
    };
    if s.settings {
        b(s, [10.0, 10.0, 40.0, 20.0], "Back");
        b(s, [410.0, 10.0, 40.0, 20.0], "Save");
        s.saved = style_data(s)["settings"].as_array().into_iter().flatten().map(|p| (p[0].as_str().unwrap_or("").to_string(), p[1].as_str().unwrap_or("").to_string())).collect();
        for (i, (_, v)) in s.saved.clone().iter().enumerate() {
            let mut f = TextField::new([130.0, 40.0 + 25.0 * i as f32, 300.0, 20.0], 256);
            f.set_value(v);
            f.text_color = GREEN;
            let id = s.w.add_text_field(f);
            s.ids.push(id);
        }
        return;
    }
    // ids: style, save, (min, max) x5, save ranges, edit settings.
    b(s, [10.0, 10.0, w - 20.0, 20.0], "");
    b(s, [10.0, 210.0, 200.0, 20.0], "Save");
    for y in ROWS {
        for x in [w - 210.0, w - 100.0] {
            let id = s.w.add_text_field(TextField::new([x, y, 90.0, 30.0], 32));
            s.ids.push(id);
        }
    }
    b(s, [w - 210.0, 220.0, 200.0, 20.0], "Save");
    b(s, [10.0, 240.0, 200.0, 20.0], "Edit Ride Settings");
    refresh(s);
}

/// refresh(): the style button's label and each slider's raw value over its range.
fn refresh(s: &mut State) {
    if let Some(b) = s.w.button_mut(s.ids[0]) {
        b.label = Text::literal(format!("Riding Style: {}", STYLES[s.style]));
    }
    for (i, (stat, _)) in STATS.iter().enumerate() {
        let [lo, hi] = range(s, stat);
        let raw = style_data(s)["raw"][stat].as_f64().unwrap_or(0.0) as i32 as f32;
        let (min, max) = (lo as f32, hi as f32);
        s.sliders[i] = Slider { value: ((raw.clamp(min, max.max(min)) - min) / (max - min)) as f64, min, max };
    }
}

fn slider_rect(i: usize) -> [f32; 4] {
    [10.0, ROWS[i], 200.0, 20.0]
}

fn inside(m: [f32; 2], r: [f32; 4]) -> bool {
    m[0] >= r[0] && m[0] < r[0] + r[2] && m[1] >= r[1] && m[1] < r[1] + r[3]
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    let size = d.size();
    if s.size != size || s.ids.is_empty() {
        s.size = size;
        build(s, size[0]);
    }
    let w = size[0];
    let _ = d.gui_paint(&[GuiDraw::Fill { x0: 0, y0: 0, x1: size[0] as i32, y1: size[1] as i32, color: 0x64000000 }]);
    let _ = s.w.draw(d, host, mouse);
    if s.settings {
        for (i, (name, _)) in s.saved.iter().enumerate() {
            text(d, Text::literal(name.as_str()), 25.0, 45.0 + 25.0 * i as f32, 1.0, 1.0, false, None);
        }
        return;
    }
    // AbstractSliderButton: the track, the 8-wide handle and the centred "Label: value".
    for (i, (_, label)) in STATS.iter().enumerate() {
        let r = slider_rect(i);
        let sl = s.sliders[i];
        let handle = if inside(mouse, r) || s.drag == Some(i) { "widget/slider_handle_highlighted" } else { "widget/slider_handle" };
        // Sprites through gui_paint: gui_nine_slice draws nothing for these widget sprites.
        let sprite = |sprite: &'static str, x: f32, w: f32| GuiDraw::Sprite { sprite: sprite.into(), x: x as i32, y: r[1] as i32, w: w as i32, h: r[3] as i32, region: None, color: 0xFFFFFFFF, blend: mod_api::client::hud_layout::Blend::Textured };
        let _ = d.gui_paint(&[sprite("widget/slider", r[0], r[2]), sprite(handle, r[0] + (sl.value.max(0.0) * (r[2] - 8.0) as f64) as i32 as f32, 8.0)]);
        let t = Text::literal(format!("{label}: {}", sl.current()));
        let tw = host.text_width(&t).unwrap_or(0) as f32;
        text(d, t, r[0] + r[2] / 2.0, r[1] + 6.0, 1.0, 1.0, true, Some(tw));
    }
    // setHint: shown while a box is empty and unfocused.
    for (i, (stat, label)) in STATS.iter().enumerate() {
        let [lo, hi] = range(s, stat);
        for (k, hint) in [format!("Min: {lo}"), format!("Max: {hi}")].into_iter().enumerate() {
            let id = s.ids[2 + i * 2 + k];
            let Some(f) = s.w.text_field(id) else { continue };
            if f.value().is_empty() && s.w.focused() != Some(id) {
                let _ = d.gui_paint(&[GuiDraw::Text { text: Text::literal(hint), x: f.rect[0] as i32 + 4, y: (f.rect[1] + (f.rect[3] - 8.0) / 2.0) as i32, color: GREY, shadow: true }]);
            }
        }
        text(d, Text::literal(*label), w - 285.0, ROWS[i] + 10.0, 1.0, 1.0, false, None);
    }
    text(d, Text::literal("Pokemon Stats Editor"), 10.0, 40.0, 1.0, 1.0, false, None);
    text(d, Text::literal("Species Stat Range Editor"), w - 210.0, 40.0, 1.0, 1.0, false, None);
}

/// setValueFromMouse.
fn set_slider(s: &mut State, i: usize, x: f32) {
    let r = slider_rect(i);
    s.sliders[i].value = ((x - (r[0] + 4.0)) / (r[2] - 8.0)).clamp(0.0, 1.0) as f64;
}

pub fn click(host: &dyn ClientHost, mouse: [f32; 2], mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if !s.settings {
        if let Some(i) = (0..5).find(|&i| inside(mouse, slider_rect(i))) {
            s.w.set_focus(host, None);
            set_slider(s, i, mouse[0]);
            s.drag = Some(i);
            return true;
        }
    }
    let o = s.w.mouse_pressed(host, mouse, 0, mods);
    outcome(s, o);
    true
}

pub fn drag(mouse: [f32; 2]) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    let Some(i) = s.drag else { return false };
    set_slider(s, i, mouse[0]);
    true
}

pub fn release() {
    if let Some(s) = S.lock().unwrap().as_mut() {
        s.drag = None;
        s.w.mouse_released(0);
    }
}

pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if key == "key.keyboard.escape" {
        return false;
    }
    let o = s.w.key_pressed(host, key, mods);
    outcome(s, o);
    true
}

pub fn char_typed(host: &dyn ClientHost, ch: char) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    let o = s.w.char_typed(host, ch);
    outcome(s, o);
    true
}

fn value(s: &State, id: WidgetId) -> String {
    s.w.text_field(id).map(|f| f.value().to_owned()).unwrap_or_default()
}

fn valid(expr: &str) -> bool {
    crate::molang::parse(expr).is_ok()
}

fn outcome(s: &mut State, o: Outcome) {
    let style = STYLES[s.style];
    let has_style = !style_data(s).is_null();
    match o {
        // The settings boxes: red when invalid, green when saved, white when changed.
        Outcome::Changed(id) if s.settings => {
            let Some(i) = s.ids.iter().position(|&x| x == id).filter(|&i| i >= 2) else { return };
            let v = value(s, id);
            let color = if !valid(&v) { RED } else if v == s.saved[i - 2].1 { GREEN } else { WHITE };
            if let Some(f) = s.w.text_field_mut(id) {
                f.text_color = color;
            }
        }
        Outcome::Pressed(id) if s.settings && id == s.ids[0] => {
            s.settings = false;
            s.ids.clear();
        }
        // saveRideSettings: every valid box.
        Outcome::Pressed(id) if s.settings && id == s.ids[1] => {
            for i in 0..s.saved.len() {
                let v = value(s, s.ids[i + 2]);
                if !valid(&v) {
                    continue;
                }
                s.saved[i].1 = v.clone();
                s.outbox.push(json!({"kind": "setting", "style": style, "name": s.saved[i].0, "expr": v}).to_string());
                if let Some(f) = s.w.text_field_mut(s.ids[i + 2]) {
                    f.text_color = GREEN;
                }
            }
            let saved: Vec<Value> = s.saved.iter().map(|(n, v)| json!([n, v])).collect();
            if has_style {
                s.snap["styles"][style]["settings"] = json!(saved);
            }
        }
        Outcome::Pressed(_) if s.settings => {}
        Outcome::Pressed(id) if id == s.ids[0] => {
            s.style = (s.style + 1) % 3;
            refresh(s);
        }
        // saveStats: overrideRideStat for each slider.
        Outcome::Pressed(id) if id == s.ids[1] => {
            let stats: serde_json::Map<String, Value> = STATS.iter().enumerate().map(|(i, (st, _))| (st.to_string(), json!(s.sliders[i].current()))).collect();
            if has_style {
                for (k, v) in &stats {
                    s.snap["styles"][style]["raw"][k] = v.clone();
                }
            }
            s.outbox.push(json!({"kind": "stats", "style": style, "stats": stats}).to_string());
            refresh(s);
        }
        // saveStatRanges: a blank or bad box keeps its bound; only min < max is kept.
        Outcome::Pressed(id) if id == s.ids[12] => {
            let mut ranges = serde_json::Map::new();
            for (i, (st, _)) in STATS.iter().enumerate() {
                let r = range(s, st);
                let lo = value(s, s.ids[2 + i * 2]).parse::<i64>().unwrap_or(r[0]);
                let hi = value(s, s.ids[3 + i * 2]).parse::<i64>().unwrap_or(r[1]);
                ranges.insert(st.to_string(), json!([lo, hi]));
                if lo < hi && has_style {
                    s.snap["styles"][style]["ranges"][st] = json!([lo, hi]);
                }
            }
            s.outbox.push(json!({"kind": "ranges", "style": style, "ranges": ranges}).to_string());
            refresh(s);
        }
        // Edit Ride Settings: only for a style the ride has.
        Outcome::Pressed(id) if id == s.ids[13] && has_style => {
            s.settings = true;
            s.ids.clear();
        }
        _ => {}
    }
}

#[cfg(test)]
#[test]
fn slider_maps_range() {
    let s = Slider { value: 0.5, min: 10.0, max: 20.0 };
    assert_eq!(s.current(), 15);
    // 0..0: NaN → 0, as Kotlin's toInt.
    assert_eq!(Slider { value: f64::NAN, min: 0.0, max: 0.0 }.current(), 0);
}
