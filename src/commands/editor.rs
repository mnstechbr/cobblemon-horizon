//! The editor screens and debug keys (client): NPCEditorScreen (name and aspects inputs, NPCRenderWidget,
//! ConfigVariableList, Save and Behaviours buttons), BehaviourEditorScreen (two BehaviourOptionsLists of presets,
//! Save) and DebugKeybindings, on the shared "cobblemon" mod screen, at Cobblemon's coordinates and textures
//! (textures/gui/npc). tools.rs opens and closes them; Save sends SaveNPCPacket / SetEntityBehaviourPacket.
//! Edit boxes are vanilla EditBoxes (edit_box.rs); the lists clip their rows and draw the vanilla scroller.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    ClientHost, DrawContext, IPayloadContext, IPayloadHandler, InputKeyEvent, KeyAction, PayloadBytes,
    PayloadHandleError, PayloadId, SoundPlay, Text,
};
use serde_json::{json, Value};

use super::behaviours_data::BEHAVIOURS;
use super::edit_box::{measure, EditBox};
use super::tools::{SAVE_NPC, SET_BEHAVIOURS};
use crate::battle::ui::{blit, hovered, text};

const MOD: &str = "cobblemon";
const WHITE: u32 = 0xFFFFFFFF;
const BASE: [f32; 2] = [360.0, 220.0];
/// NPCEditorButton.HEIGHT, BORDER_WIDTH and BUTTON_PADDING.
const BUTTON_H: f32 = 16.0;
const BORDER: f32 = 2.0;
const PADDING: f32 = 6.0;
/// ConfigVariableList: WIDTH, HEIGHT, SLOT_WIDTH, SLOT_HEIGHT.
const LIST_W: f32 = 211.0;
const LIST_H: f32 = 160.0;
const SLOT_W: f32 = 196.0;
const SLOT_H: f32 = 33.0;
/// BehaviourOptionsList: width, height, item height; BehaviourOptionSlot: SLOT_WIDTH, BUTTON_WIDTH, ICON_WIDTH.
const OPT_W: f32 = 165.0;
const OPT_H: f32 = 143.0;
const OPT_ROW: f32 = 21.0;
const OPT_SLOT: f32 = 140.0;
const OPT_BUTTON: f32 = 16.0;
const ICON: f32 = 15.0;

struct Var {
    name: String,
    display: String,
    description: String,
    kind: String,
    text: EditBox,
    on: bool,
}

struct NpcEd {
    id: u32,
    dto: Value,
    /// The name as received (a lang key or plain text), shown resolved once the client has translated it.
    raw_name: Option<String>,
    name: EditBox,
    aspects: EditBox,
    vars: Vec<Var>,
    scroll: f32,
}

struct BehEd {
    entity: u32,
    applied: Vec<String>,
    unadded: Vec<String>,
    added: Vec<String>,
    /// Scroll of the inactive and the active list.
    scroll: [f32; 2],
}

enum Ed {
    Npc(NpcEd),
    Behaviour(BehEd),
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Name,
    Aspects,
    Var(usize),
}

#[derive(Clone, PartialEq)]
enum Act {
    Focus(Focus),
    Toggle(usize),
    SaveNpc,
    OpenBehaviours,
    Move(String, bool),
    SaveBehaviours,
}

#[derive(Default)]
struct State {
    ed: Option<Ed>,
    focus: Option<Focus>,
    /// What the last draw laid out, for clicks.
    hits: Vec<([f32; 4], Act)>,
    open: bool,
    close: bool,
    ticks: u32,
    outbox: Vec<(&'static str, String)>,
    click: bool,
    /// The screen size at the last draw, for scrolling.
    size: [f32; 2],
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

pub fn is_open() -> bool {
    with(|s| s.ed.is_some())
}

fn lang(key: &str) -> Text {
    Text::translate(key, vec![])
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// BehaviourOptionsList's filter: visible, and made for this entity's type (CobblemonBehaviour.canBeApplied;
/// `cobblemon:pokemon` is every species' entity here).
fn applicable(id: &str, kind: &str) -> bool {
    let Some(b) = BEHAVIOURS.iter().find(|b| b.0 == id) else { return false };
    let pokemon = kind.strip_prefix("cobblemon:").is_some_and(|s| crate::party::species(s).is_some());
    b.3 && b.4.is_none_or(|t| t == kind || t == "cobblemon:pokemon" && pokemon)
}

fn behaviour_editor(host: &dyn ClientHost, entity: u32, applied: Vec<String>) -> BehEd {
    let kind = host.entity(entity).and_then(|e| e.kind(host)).map(|k| k.id(host).to_string()).unwrap_or_default();
    let unadded = BEHAVIOURS.iter().filter(|b| applicable(b.0, &kind) && !applied.iter().any(|a| a == b.0)).map(|b| b.0.to_string()).collect();
    let added = applied.iter().filter(|a| applicable(a, &kind)).cloned().collect();
    BehEd { entity, applied, unadded, added, scroll: [0.0; 2] }
}

fn npc_editor(dto: Value) -> NpcEd {
    let values = dto["variables"].clone();
    // ConfigVariableList: sorted by category (none here, so the class order stays), each with its value or default.
    let vars = dto["registeredVariables"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            let name = v["variableName"].as_str().unwrap_or("").to_string();
            let text = values[&name].as_str().or(v["defaultValue"].as_str()).unwrap_or("").to_string();
            let on = text.parse::<f64>().ok() == Some(1.0) || text == "true";
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let number = s("type") == "NUMBER";
            Var { display: s("displayName"), description: s("description"), kind: s("type"), name, text: EditBox::new(&text, 250, number, SLOT_W - 8.0), on }
        })
        .collect();
    NpcEd {
        id: dto["id"].as_u64().unwrap_or(0) as u32,
        raw_name: dto["name"].as_str().map(String::from),
        name: EditBox::new("", 32, false, 192.0),
        aspects: EditBox::new(&strs(&dto["aspects"]).join(", "), 72, false, 116.0),
        vars,
        scroll: 0.0,
        dto,
    }
}

pub struct OpenNpcHandler;

impl IPayloadHandler for OpenNpcHandler {
    /// OpenNPCEditorHandler: setScreen(NPCEditorScreen).
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(dto) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        with(|s| {
            s.open = s.ed.is_none();
            s.ed = Some(Ed::Npc(npc_editor(dto)));
            (s.focus, s.ticks, s.close) = (None, 0, false);
        });
        Ok(())
    }
}

pub struct CloseHandler;

impl IPayloadHandler for CloseHandler {
    /// CloseNPCEditorHandler (the NPC editor only), or closeContainer (`any`: whichever editor is open).
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let any = serde_json::from_slice::<Value>(&payload.0).is_ok_and(|v| v["any"] == true);
        with(|s| {
            if matches!(s.ed, Some(Ed::Npc(_))) || any && s.ed.is_some() {
                s.ed = None;
                s.close = true;
            }
        });
        Ok(())
    }
}

/// The behaviour editor's entity and applied presets, kept until the next client tick (it needs the entity's type).
static PENDING_BEHAVIOURS: Mutex<Option<(u32, Vec<String>)>> = Mutex::new(None);

pub struct OpenBehavioursHandler;

impl IPayloadHandler for OpenBehavioursHandler {
    /// OpenBehaviourEditorHandler: setScreen(BehaviourEditorScreen) when the entity is known here.
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(v) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        let Some(id) = v["id"].as_u64() else { return Ok(()) };
        *PENDING_BEHAVIOURS.lock().unwrap() = Some((id as u32, strs(&v["behaviours"])));
        Ok(())
    }
}

pub fn client_tick(host: &mut dyn ClientHost) {
    if let Some((id, applied)) = PENDING_BEHAVIOURS.lock().unwrap().take() {
        if host.entity(id).is_some() {
            let ed = behaviour_editor(&*host, id, applied);
            with(|s| {
                s.open = s.ed.is_none();
                s.ed = Some(Ed::Behaviour(ed));
                (s.focus, s.ticks) = (None, 0);
            });
        }
    }
    let raw = with(|s| match &mut s.ed {
        Some(Ed::Npc(n)) => n.raw_name.take(),
        _ => None,
    });
    if let Some(raw) = raw {
        let name = host.text_string(&Text::translate(raw.clone(), vec![])).unwrap_or(raw);
        with(|s| {
            if let Some(Ed::Npc(n)) = &mut s.ed {
                n.name = EditBox::new(&name, 32, false, 192.0);
            }
        });
    }
    let (open, close, out, click) = with(|s| {
        let out = std::mem::take(&mut s.outbox);
        let click = std::mem::take(&mut s.click);
        let open = std::mem::take(&mut s.open);
        let close = std::mem::take(&mut s.close);
        if s.ed.is_some() {
            s.ticks += 1;
            // Escape closed the screen (or another one took it).
            if s.ticks > 2 && !open && host.mod_screen() != Some(MOD) {
                s.ed = None;
            }
        }
        (open, close, out, click)
    });
    if open && host.mod_screen() != Some(MOD) {
        host.mod_screen_open(MOD);
    }
    if close && host.mod_screen() == Some(MOD) {
        host.mod_screen_close(MOD);
    }
    for (channel, m) in out {
        let _ = host.send_payload_to_server(&PayloadId(channel.into()), PayloadBytes(m.into_bytes()));
    }
    if click {
        // NPCEditorButton.playDownSound: CobblemonSounds.GUI_CLICK.
        host.play_local_sound(&SoundPlay::ui("cobblemon:gui.click"), 0);
    }
}

// ---- drawing ----

fn width(host: &dyn ClientHost, t: &Text) -> f32 {
    host.text_width(t).map_or(0.0, |w| w as f32)
}

/// NPCEditorButton.renderWidget: borders and base (lower half when hovered), the label centred, or
/// "options.on/off.composed" for a cycle button.
fn button(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], r: [f32; 4], label: Option<Text>, cycle: Option<bool>, look: &str) {
    let v = if hovered(mouse, r) { BUTTON_H } else { 0.0 };
    let border = format!("npc/button_border{look}");
    blit(d, &border, [0.0, v, BORDER, BUTTON_H], [r[0], r[1], BORDER, BUTTON_H], WHITE);
    blit(d, &format!("npc/button_base{look}"), [0.0, v, 1.0, BUTTON_H], [r[0] + BORDER, r[1], r[2] - BORDER * 2.0, BUTTON_H], WHITE);
    blit(d, &border, [1.0, v, BORDER, BUTTON_H], [r[0] + r[2] - BORDER, r[1], BORDER, BUTTON_H], WHITE);
    if let Some(label) = label {
        let label = match cycle {
            Some(on) => Text::translate(if on { "options.on.composed" } else { "options.off.composed" }, vec![label]),
            None => label,
        };
        let w = width(host, &label);
        let over = hovered(mouse, r);
        let mut label_x = r[0] + (r[2] / 2.0).floor();
        // A label wider than the button slides opposite the mouse while hovered, from where the hover began.
        static START: Mutex<Option<HashMap<[i32; 2], f32>>> = Mutex::new(None);
        let key = [r[0] as i32, r[1] as i32];
        let mut g = START.lock().unwrap();
        let starts = g.get_or_insert_with(HashMap::new);
        if w > r[2] - 2.0 && over {
            let start = *starts.entry(key).or_insert(mouse[0]);
            let delta = ((start - mouse[0]) / 2.0).trunc();
            let half = ((w - r[2]) / 2.0).trunc();
            label_x = (label_x + delta).clamp(label_x - half - 4.0, label_x + half + 5.0);
        } else {
            starts.remove(&key);
        }
        drop(g);
        let _ = d.push_clip([r[0] + 1.0, r[1] + 1.0, r[2] - 2.0, BUTTON_H - 3.0]);
        text(d, label, label_x, r[1] + 4.0, 1.0, 1.0, true, Some(w));
        let _ = d.pop_clip();
    }
}

/// A button's width from its label (label width + padding on both sides).
fn button_w(host: &dyn ClientHost, label: &Text) -> f32 {
    width(host, label) + PADDING * 2.0
}

fn origin(d: &dyn DrawContext) -> [f32; 2] {
    let [w, h] = d.size();
    [(w / 2.0).floor() - BASE[0] / 2.0, (h / 2.0).floor() - BASE[1] / 2.0]
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    with(|s| {
        let mut hits = vec![];
        let mut tip = None;
        match &mut s.ed {
            Some(Ed::Npc(n)) => draw_npc(host, d, mouse, n, s.focus, &mut hits, &mut tip),
            Some(Ed::Behaviour(b)) => draw_behaviours(host, d, mouse, b, &mut hits, &mut tip),
            None => {}
        }
        s.hits = hits;
        s.size = d.size();
        if let Some(t) = tip {
            let _ = d.gui_tooltip(&[t], mouse);
        }
    });
}

fn npc_preview(l: f32, t: f32) -> crate::render::GuiPlace {
    use crate::render::{GuiPlace, GuiFrame, ProfileKind};
    let (x, y) = (l + 12.0, t + 35.0);
    GuiPlace {
        clip: [x, y, x + 116.0, y + 112.0],
        at: [x + 58.0, y + 140.0],
        frame: GuiFrame::Profile { scale: 120.0, rot: [5.0, -32.0, 0.0], kind: ProfileKind::Profile, pose: "PORTRAIT" },
        animate: true,
    }
}

#[test]
fn npc_widget_matches_java_anchor() {
    let p = npc_preview(10.0, 20.0);
    assert_eq!(p.clip, [22.0, 55.0, 138.0, 167.0]);
    assert_eq!(p.at, [80.0, 195.0]);
}

fn draw_npc(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], n: &mut NpcEd, focus: Option<Focus>, hits: &mut Vec<([f32; 4], Act)>, tip: &mut Option<Text>) {
    let [l, t] = origin(d);
    blit(d, "npc/base", [0.0, 0.0, BASE[0], BASE[1]], [l, t, BASE[0], BASE[1]], WHITE);
    // NPCRenderWidget (116 x 112).
    if let Some(resource) = n.dto["resourceIdentifier"].as_str() {
        let aspects: Vec<String> = n.aspects.value.split(',').map(|a| a.trim().to_string()).collect();
        crate::npc::render::gui_npc(d, resource, &aspects, npc_preview(l, t));
    }
    // The name: SimpleNPCTextInputWidget(left + 12, top + 9, 192 x 22), an unbordered EditBox inset by TEXT_PADDING.
    let [name_r, asp_r] = boxes(l, t);
    n.name.draw(host, d, name_r[0], name_r[1], focus == Some(Focus::Name));
    hits.push((name_r, Act::Focus(Focus::Name)));
    draw_wrapped(host, d, &n.aspects, asp_r, focus == Some(Focus::Aspects));
    hits.push((asp_r, Act::Focus(Focus::Aspects)));
    // The entity id, zero padded to 12, right-justified.
    let id = format!("{:0>12}", n.id);
    let w = d.text_width(&id);
    text(d, Text::literal(id), l + 348.0 - w, t + 9.0, 1.0, 1.0, true, None);
    // Save (right-aligned at left + 348) and Behaviours.
    let save = lang("cobblemon.ui.generic.save");
    let sw = button_w(host, &save);
    let save_r = [l + 348.0 - sw, t + 201.0, sw, BUTTON_H];
    button(host, d, mouse, save_r, Some(save), None, "");
    hits.push((save_r, Act::SaveNpc));
    let beh = lang("cobblemon.ui.entity.behaviour_editor");
    let beh_r = [l + 12.0, t + 201.0, button_w(host, &beh), BUTTON_H];
    button(host, d, mouse, beh_r, Some(beh), None, "");
    hits.push((beh_r, Act::OpenBehaviours));
    // ConfigVariableList at (left + 134, top + 35): rows of 33 from 4 below its top, x = rowLeft - 4.
    let list = [l + 134.0, t + 35.0, LIST_W, LIST_H];
    let x = list[0] + (LIST_W / 2.0).floor() - (SLOT_W / 2.0).floor() + 2.0 - 4.0;
    // AbstractSelectionList.renderListItems: rows touching the list, cut to it.
    let _ = d.push_clip(list);
    // A click or hover outside the list does not reach a row half out of it.
    let inside = hovered(mouse, list);
    for (i, v) in n.vars.iter_mut().enumerate() {
        let y = list[1] + 4.0 + i as f32 * SLOT_H - n.scroll;
        if y + SLOT_H < list[1] || y > list[1] + LIST_H {
            continue;
        }
        let label = Text::translate(v.display.clone(), vec![]);
        if v.kind == "BOOLEAN" {
            let r = [x, y + 9.0, SLOT_W, BUTTON_H];
            button(host, d, mouse, r, Some(label), Some(v.on), "");
            if inside {
                hits.push((r, Act::Toggle(i)));
            }
            if inside && hovered(mouse, r) {
                *tip = Some(Text::translate(v.description.clone(), vec![]));
            }
        } else {
            text(d, label, x, y + 4.0, 1.0, 1.0, true, None);
            blit(d, "npc/text_input_base", [0.0, 0.0, 1.0, 1.0], [x, y + 16.0, 1.0, 12.0], WHITE);
            blit(d, "npc/text_input_base", [0.0, 0.0, 1.0, 1.0], [x + 1.0, y + 15.0, SLOT_W - 2.0, 14.0], WHITE);
            blit(d, "npc/text_input_base", [0.0, 0.0, 1.0, 1.0], [x + SLOT_W - 1.0, y + 16.0, 1.0, 12.0], WHITE);
            v.text.draw(host, d, x + 4.0, y + 18.0, focus == Some(Focus::Var(i)));
            // The EditBox at (x + 4, y + 18), SLOT_WIDTH - 8 by SLOT_HEIGHT - 16; the tooltip over the input base.
            if inside {
                hits.push(([x + 4.0, y + 18.0, SLOT_W - 8.0, SLOT_H - 16.0], Act::Focus(Focus::Var(i))));
            }
            if inside && hovered(mouse, [x, y + 15.0, SLOT_W, 14.0]) {
                *tip = Some(Text::translate(v.description.clone(), vec![]));
            }
        }
    }
    let _ = d.pop_clip();
    scrollbar(d, list, n.vars.len() as f32 * SLOT_H, n.scroll, list[0] + LIST_W - 3.0);
}

/// The name and aspects boxes (SimpleNPCTextInputWidget at posX + TEXT_PADDING).
fn boxes(l: f32, t: f32) -> [[f32; 4]; 2] {
    [[l + 16.0, t + 9.0, 192.0, 22.0], [l + 16.0, t + 155.0, 116.0, 40.0]]
}

/// AbstractSelectionList's scroller, 6 wide at `x`, when getMaxScroll (rows + 4 - height) is above 0.
pub(crate) fn scrollbar(d: &mut dyn DrawContext, list: [f32; 4], rows: f32, scroll: f32, x: f32) {
    let h = list[3];
    let max = (rows - (h - 4.0)).max(0.0);
    if max <= 0.0 {
        return;
    }
    let len = (h * h / rows).floor().clamp(32.0, h - 8.0);
    let top = (scroll.floor() * (h - len) / max).floor().max(0.0);
    let _ = d.sprite("gui/sprites/widget/scroller_background", [0.0, 0.0, 6.0, 32.0], [x, list[1], 6.0, h], None);
    let _ = d.sprite("gui/sprites/widget/scroller", [0.0, 0.0, 6.0, 32.0], [x, list[1] + top, 6.0, len], None);
}

/// Font.splitter.splitLines: word wrap to `width` pixels, a word wider than a line broken where it overflows. The
/// lines keep every char (the break's space ends its line), so their lengths add up to the text's.
fn wrap(w: &dyn Fn(&str) -> f32, s: &str, width: f32) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for ch in s.chars() {
        let next = format!("{cur}{ch}");
        if ch != ' ' && w(next.trim_end()) > width && !cur.is_empty() {
            match cur.rfind(' ').map(|i| i + 1).filter(|&i| i < cur.len()) {
                Some(i) => {
                    let rest = cur.split_off(i);
                    out.push(std::mem::replace(&mut cur, rest));
                }
                None => out.push(std::mem::take(&mut cur)),
            }
        }
        cur.push(ch);
    }
    out.push(cur);
    out
}

/// SimpleNPCTextInputWidget with wrap: the lines 10 pixels apart in 0xDDDDDD, "_" after the text when the caret is
/// at its end, else a bar at the caret.
fn draw_wrapped(host: &dyn ClientHost, d: &mut dyn DrawContext, b: &EditBox, r: [f32; 4], focused: bool) {
    let w = measure(host);
    let len = b.value.chars().count();
    let show = focused && b.blink();
    let input = format!("{}{}", b.value, if focused && b.cursor() == len && show { "_" } else { "" });
    let (mut acc, mut line_at, mut row, mut pos) = (0, String::new(), 0, 0);
    let mut found = false;
    let mut ops = vec![];
    for (i, line) in wrap(&w, &input, r[2] - 8.0).into_iter().enumerate() {
        let n = line.chars().count();
        acc += n;
        if !found && acc > b.cursor() {
            (found, row, pos) = (true, i, b.cursor() - (acc - n));
            line_at = line.clone();
        }
        ops.push(mod_api::GuiDraw::Text { text: Text::literal(line), x: r[0] as i32, y: (r[1] + i as f32 * 10.0 + 1.0) as i32, color: 0xFFDDDDDD, shadow: true });
    }
    if show && len > 0 && b.cursor() != len {
        let x = (r[0] + w(&line_at.chars().take(pos).collect::<String>())) as i32;
        let y = (r[1] + row as f32 * 10.0 + 1.0) as i32;
        ops.push(mod_api::GuiDraw::Fill { x0: x - 1, y0: y, x1: x, y1: y + 9, color: 0xFFD0D0D0 });
    }
    let _ = d.gui_paint(&ops);
}

/// SimpleNPCTextInputWidget.mouseClicked with wrap: EditBox.onClick, then the caret to the clicked char of the
/// clicked line (11 pixels a line), less one.
fn click_wrapped(w: &dyn Fn(&str) -> f32, b: &mut EditBox, r: [f32; 4], mouse: [f32; 2], shift: bool) {
    b.click(w, mouse[0] - r[0], shift);
    let lines = wrap(w, &b.value.clone(), r[2] - 8.0);
    let idx = ((mouse[1] - r[1]) / 11.0).floor();
    if idx < 0.0 || idx as usize >= lines.len() {
        return;
    }
    let idx = idx as usize;
    let mut sub = String::new();
    for ch in lines[idx].chars() {
        sub.push(ch);
        if mouse[0] - r[0] <= w(&sub) {
            break;
        }
    }
    let before: usize = lines[..idx].iter().map(|l| l.chars().count()).sum();
    b.move_to(w, (before + sub.chars().count()).saturating_sub(1), shift);
}

fn draw_behaviours(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], b: &BehEd, hits: &mut Vec<([f32; 4], Act)>, tip: &mut Option<Text>) {
    let [x, y] = origin(d);
    blit(d, "npc/base_behaviour", [0.0, 0.0, BASE[0], BASE[1]], [x, y, BASE[0], BASE[1]], WHITE);
    let name = host.entity(b.entity).and_then(|e| e.name(host)).unwrap_or_default();
    text(d, Text::translate("cobblemon.ui.entity.behaviour_editor.label", vec![Text::literal(name)]), x + 12.0, y + 9.0, 1.0, 1.0, true, None);
    for (key, cx) in [("cobblemon.ui.entity.behaviour_editor.label.inactive", 94.0), ("cobblemon.ui.entity.behaviour_editor.label.active", 265.0)] {
        let t = lang(key);
        let w = width(host, &t);
        text(d, t, x + cx, y + 38.0, 1.0, 1.0, true, Some(w));
    }
    for (side, (left, ids)) in [(x + 12.0, &b.unadded), (x + 183.0, &b.added)].into_iter().enumerate() {
        let adding = side == 0;
        let list = [left, y + 52.0, OPT_W, OPT_H];
        let many = ids.len() > 6;
        let _ = d.push_clip(list);
        for (i, id) in ids.iter().enumerate() {
            let top = list[1] + 4.0 + i as f32 * OPT_ROW - b.scroll[side];
            if top + OPT_ROW < list[1] || top > list[1] + OPT_H {
                continue;
            }
            let Some(beh) = BEHAVIOURS.iter().find(|x| x.0 == id) else { continue };
            // The inactive list's rows have the button on the right; the active list's on the left.
            let right = adding;
            let apply_x = left + 5.0 + if right { OPT_SLOT - if many { 7.0 } else { 1.0 } } else { 0.0 };
            let apply_r = [apply_x, top + 1.0, OPT_BUTTON, BUTTON_H];
            button(host, d, mouse, apply_r, None, None, "");
            blit(d, "npc/icon_move", [0.0, if right { 0.0 } else { ICON }, ICON, ICON], [apply_x + 4.5, top + 5.5, ICON / 2.0, ICON / 2.0], WHITE);
            let row_r = [left + 5.0 + if right { 0.0 } else { OPT_BUTTON - 1.0 }, top + 1.0, OPT_SLOT - if many { 6.0 } else { 0.0 }, BUTTON_H];
            button(host, d, mouse, row_r, Some(lang(beh.1)), None, if right { "_disabled" } else { "_inactive" });
            // A click or hover outside the list does not reach a row half out of it.
            if hovered(mouse, list) {
                hits.push((apply_r, Act::Move(id.clone(), adding)));
                if hovered(mouse, [left, top, OPT_W, OPT_ROW]) {
                    *tip = Some(lang(beh.2));
                }
            }
        }
        let _ = d.pop_clip();
        scrollbar(d, list, ids.len() as f32 * OPT_ROW, b.scroll[side], left + OPT_W - 6.0);
    }
    let save = lang("cobblemon.ui.generic.save");
    let sw = button_w(host, &save);
    let save_r = [x + 348.0 - sw, y + 201.0, sw, BUTTON_H];
    button(host, d, mouse, save_r, Some(save), None, "");
    hits.push((save_r, Act::SaveBehaviours));
}

// ---- input ----

/// A left click: the widget under the mouse takes the focus (a click on nothing keeps it, as
/// ContainerEventHandler.mouseClicked); an edit box puts its caret at the click (shift extends the selection).
pub fn click(host: &dyn ClientHost, mouse: [f32; 2], mods: u32) -> bool {
    with(|s| {
        if s.ed.is_none() {
            return false;
        }
        let Some((r, act)) = s.hits.iter().find(|(r, _)| hovered(mouse, *r)).cloned() else { return true };
        s.focus = None;
        if !matches!(act, Act::Focus(_)) {
            s.click = true;
        }
        match act {
            Act::Focus(f) => {
                s.focus = Some(f);
                let size = s.size;
                let shift = mods & 1 != 0;
                let w = measure(host);
                if let Some(Ed::Npc(n)) = &mut s.ed {
                    let asp_r = boxes((size[0] / 2.0).floor() - BASE[0] / 2.0, (size[1] / 2.0).floor() - BASE[1] / 2.0)[1];
                    match f {
                        Focus::Name => n.name.click(&w, mouse[0] - r[0], shift),
                        Focus::Aspects => click_wrapped(&w, &mut n.aspects, asp_r, mouse, shift),
                        Focus::Var(i) => {
                            if let Some(v) = n.vars.get_mut(i) {
                                v.text.click(&w, mouse[0] - r[0], shift);
                            }
                        }
                    }
                }
                field(s, |b| b.focus());
            }
            Act::Toggle(i) => {
                if let Some(Ed::Npc(n)) = &mut s.ed {
                    if let Some(v) = n.vars.get_mut(i) {
                        v.on = !v.on;
                        v.text.value = if v.on { "1" } else { "0" }.into();
                    }
                }
            }
            Act::SaveNpc => {
                if let Some(Ed::Npc(n)) = &s.ed {
                    s.outbox.push((SAVE_NPC, save_npc_json(n).to_string()));
                }
                s.ed = None;
                s.close = true;
            }
            // NPCEditorScreen's Behaviours button: setScreen(BehaviourEditorScreen(entity, dto.behaviours)).
            Act::OpenBehaviours => {
                if let Some(Ed::Npc(n)) = &s.ed {
                    *PENDING_BEHAVIOURS.lock().unwrap() = Some((n.id, strs(&n.dto["behaviours"])));
                }
            }
            // BehaviourEditorScreen.add / remove: the preset moves to the end of the other list.
            Act::Move(id, adding) => {
                if let Some(Ed::Behaviour(b)) = &mut s.ed {
                    if adding {
                        b.applied.push(id.clone());
                        b.unadded.retain(|x| *x != id);
                        b.added.push(id);
                    } else {
                        b.applied.retain(|x| *x != id);
                        b.added.retain(|x| *x != id);
                        b.unadded.push(id);
                    }
                    // removeEntry: back to the top when 6 rows or fewer are left.
                    for (side, n) in [b.unadded.len(), b.added.len()].into_iter().enumerate() {
                        if n < 7 {
                            b.scroll[side] = 0.0;
                        }
                    }
                }
            }
            // The server answers with the NPC editor again, or closes the screen.
            Act::SaveBehaviours => {
                if let Some(Ed::Behaviour(b)) = &s.ed {
                    s.outbox.push((SET_BEHAVIOURS, json!({"id": b.entity, "behaviours": b.applied}).to_string()));
                }
            }
        }
        true
    })
}

/// SaveNPCPacket: the DTO's edited fields. The aspects are split on commas and trimmed (an empty field is one
/// empty aspect, as Kotlin's split).
fn save_npc_json(n: &NpcEd) -> Value {
    let aspects: Vec<String> = n.aspects.value.split(',').map(|a| a.trim().to_string()).collect();
    let mut vars = n.dto["variables"].as_object().cloned().unwrap_or_default();
    for v in &n.vars {
        vars.insert(v.name.clone(), Value::String(v.text.value.clone()));
    }
    json!({"id": n.id, "name": n.name.value, "aspects": aspects, "variables": vars})
}

pub fn scroll(mouse: [f32; 2], dy: f64) -> bool {
    with(|s| {
        let size = s.size;
        let [l, t] = [(size[0] / 2.0).floor() - BASE[0] / 2.0, (size[1] / 2.0).floor() - BASE[1] / 2.0];
        let step = dy as f32 * 10.0;
        match &mut s.ed {
            Some(Ed::Npc(n)) => {
                let max = (n.vars.len() as f32 * SLOT_H + 4.0 - LIST_H).max(0.0);
                if hovered(mouse, [l + 134.0, t + 35.0, LIST_W, LIST_H]) {
                    n.scroll = (n.scroll - step).clamp(0.0, max);
                }
                true
            }
            Some(Ed::Behaviour(b)) => {
                for (side, (left, len)) in [(l + 12.0, b.unadded.len()), (l + 183.0, b.added.len())].into_iter().enumerate() {
                    if hovered(mouse, [left, t + 52.0, OPT_W, OPT_H]) {
                        let max = (len as f32 * OPT_ROW + 4.0 - OPT_H).max(0.0);
                        b.scroll[side] = (b.scroll[side] - step).clamp(0.0, max);
                    }
                }
                true
            }
            None => false,
        }
    })
}

/// Screen.keyPressed's Tab (Shift+Tab back): the focus moves through the edit boxes in screen order (name,
/// aspects, then the list's text rows), wrapping, and the list scrolls the focused row into view (ensureVisible).
fn tab(s: &mut State, back: bool) {
    let Some(Ed::Npc(n)) = &mut s.ed else { return };
    let mut order = vec![Focus::Name, Focus::Aspects];
    order.extend(n.vars.iter().enumerate().filter(|(_, v)| v.kind != "BOOLEAN").map(|(i, _)| Focus::Var(i)));
    let at = s.focus.and_then(|f| order.iter().position(|o| *o == f));
    let next = match (at, back) {
        (None, false) => 0,
        (None, true) => order.len() - 1,
        (Some(i), false) => (i + 1) % order.len(),
        (Some(i), true) => (i + order.len() - 1) % order.len(),
    };
    let f = order[next];
    if let Focus::Var(i) = f {
        let top = 4.0 + i as f32 * SLOT_H;
        let max = (n.vars.len() as f32 * SLOT_H + 4.0 - LIST_H).max(0.0);
        n.scroll = n.scroll.clamp((top + SLOT_H - LIST_H).max(0.0), top).min(max);
    }
    s.focus = Some(f);
    field(s, |b| b.focus());
}

/// The focused edit box.
fn field<R>(s: &mut State, f: impl FnOnce(&mut EditBox) -> R) -> Option<R> {
    let focus = s.focus?;
    let Some(Ed::Npc(n)) = &mut s.ed else { return None };
    match focus {
        Focus::Name => Some(f(&mut n.name)),
        Focus::Aspects => Some(f(&mut n.aspects)),
        Focus::Var(i) => n.vars.get_mut(i).map(|v| f(&mut v.text)),
    }
}

/// Keys go to the focused edit box; every other key is kept from the game but Escape, which leaves the screen.
pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    with(|s| {
        if s.ed.is_none() || key == "key.keyboard.escape" {
            return false;
        }
        if key == "key.keyboard.tab" {
            tab(s, mods & 1 != 0);
            return true;
        }
        field(s, |b| b.key(host, key, mods));
        true
    })
}

pub fn char_typed(host: &dyn ClientHost, ch: char) -> bool {
    with(|s| {
        if s.ed.is_none() || ch.is_control() {
            return false;
        }
        field(s, |b| b.typed(host, ch));
        true
    })
}

// ---- DebugKeybindings ----

/// The debug keys (KeybindCategories.COBBLEMON_DEBUG_CATEGORY) and their default keys; both translate-left and
/// translate-right are on J, as in 1.8.4.
pub const DEBUG_KEYS: [(&str, &str); 8] = [
    ("scaleportraitup", "key.keyboard.equal"),
    ("scaleportraitdown", "key.keyboard.minus"),
    ("translateportraitleft", "key.keyboard.j"),
    ("translateportraitright", "key.keyboard.j"),
    ("translateportraitup", "key.keyboard.i"),
    ("translateportraitdown", "key.keyboard.k"),
    ("printmodelsettings", "key.keyboard.period"),
    ("toggleridingstatsgui", "key.keyboard.semicolon"),
];

/// CobblemonKeyBinds queues the debug keys when config.enableDebugKeys is on.
pub fn register_keys(r: &mut dyn mod_api::Registrar, cx: &mod_api::RegistrationContext) {
    if !crate::config::register_debug_keys(cx) {
        return;
    }
    for (id, key) in DEBUG_KEYS {
        r.register_key_mapping(mod_api::KeyRegistration::new(id, key).label(&format!("key.cobblemon.{id}")).category("key.cobblemon.categories.cobblemon.debug"));
    }
}

/// DebugKeybindings.onPress: the selected party Pokémon's portrait scale (±0.01) and translation (±0.01 a step),
/// and printing them.
/// They start at the poser file's values and the portraits draw with them (render::edit_portrait).
/// toggleridingstatsgui asks for RidingStatsDebugGUI (riding::debug_client).
pub fn input_key(host: &mut dyn ClientHost, ev: &mut InputKeyEvent<'_>) {
    if !matches!(ev.action, KeyAction::Press) || !host.playing() || !crate::config::get().enableDebugKeys {
        return;
    }
    let pressed: Vec<&str> = DEBUG_KEYS.iter().filter(|(id, _)| host.mod_key(MOD, id).is_some_and(|(k, _)| k == ev.key)).map(|(id, _)| *id).collect();
    if pressed.contains(&"toggleridingstatsgui") {
        crate::riding::debug_client::request(host);
    }
    if pressed.is_empty() {
        return;
    }
    let mons = crate::party::client::mons();
    let Some(m) = mons.get(crate::party::client::selected()) else { return };
    let species = m["species"].as_str().unwrap_or("").to_string();
    let mut lines = vec![];
    crate::render::edit_portrait(&species, |(scale, t)| {
        for id in pressed {
            match id {
                "scaleportraitup" => *scale += 0.01,
                "scaleportraitdown" => *scale -= 0.01,
                "translateportraitup" => t[1] -= 0.01,
                "translateportraitdown" => t[1] += 0.01,
                "translateportraitleft" => t[0] -= 0.01,
                "translateportraitright" => t[0] += 0.01,
                "printmodelsettings" => {
                    lines.push(format!("Portrait Translation: ({:?}, {:?}, {:?})", t[0], t[1], t[2]));
                    lines.push(format!("Portrait Scale: {scale:?}"));
                    eprintln!("override var portraitTranslation = Vec3d({:?}, {:?}, {:?})", t[0], t[1], t[2]);
                    eprintln!("override var portraitScale = {scale:?}F");
                }
                _ => {}
            }
        }
    });
    for l in lines {
        let _ = host.chat_line(Text::literal(l));
    }
}

#[cfg(test)]
#[test]
fn editor_rules() {
    assert!(applicable("cobblemon:wanders", "cobblemon:npc"));
    assert!(applicable("cobblemon:pokemon_sleeps", "cobblemon:bulbasaur"));
    assert!(!applicable("cobblemon:pokemon_sleeps", "cobblemon:npc"));
    assert!(!applicable("cobblemon:npc_core", "cobblemon:npc"));
    let w = |s: &str| s.chars().count() as f32 * 6.0;
    assert_eq!(wrap(&w, "ab cd", 18.0), ["ab ", "cd"]);
    assert_eq!(wrap(&w, "abcdef", 18.0), ["abc", "def"]);
    let n = npc_editor(json!({"id": 7, "name": "Red", "aspects": ["a", "b"], "variables": {"x": "2"},
        "registeredVariables": [{"variableName": "x", "type": "NUMBER", "defaultValue": "5"}, {"variableName": "y", "type": "BOOLEAN", "defaultValue": "true"}]}));
    assert_eq!((n.aspects.value.as_str(), n.vars[0].text.value.as_str(), n.vars[1].on), ("a, b", "2", true));
    let saved = save_npc_json(&n);
    assert_eq!(saved["aspects"], json!(["a", "b"]));
    assert_eq!(saved["variables"]["y"], "true");
}
