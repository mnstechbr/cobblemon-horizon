//! PCGUI and StorageWidget at Cobblemon's coordinates: the preview with its info box, the box with its wallpaper,
//! box navigation, the party panel, grab/drop/shift-click moves and release with confirmation. Opened from a pasture
//! (PasturePCGUIConfiguration) the party panel is the PastureWidget and a click on a box Pokémon puts it out to pasture.
//! The options button opens the box options with the wallpaper picker (WallpapersScrollingWidget); the info box
//! switches between info, IVs and EVs; the wallpaper and pasture lists have draggable scrollbars.
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, SoundPlay, Text};
use serde_json::Value;

use crate::battle::ui::{blit, hovered, style, text, TYPES};
use crate::commands::edit_box::EditBox;
use crate::party;
use crate::party::client::{at_slot, gender, model_widget, mon_model, mons as party_mons, slot_frame};

const MOD: &str = "cobblemon";
const BASE: [f32; 2] = [349.0, 205.0];
const SLOT: f32 = 25.0;
const STAT_KEYS: [&str; 6] = ["hp", "atk", "def", "sp_atk", "sp_def", "speed"];
const WALLPAPER: &str = "pc/wallpaper/basic/wallpaper_basic_05";

/// A box's wallpaper texture (`cobblemon:textures/gui/pc/wallpaper/....png`) as a gui sprite; the default
/// (PCBoxWallpaperRepository.defaultWallpaper) for PCBox's own default and anything outside the wallpaper folder.
fn wallpaper_sprite(texture: &str) -> String {
    texture
        .strip_prefix("cobblemon:textures/gui/")
        .and_then(|t| t.strip_suffix(".png"))
        .filter(|t| t.starts_with("pc/wallpaper/"))
        .unwrap_or(WALLPAPER)
        .to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Pos {
    Party(usize),
    Box(usize, usize),
}

impl Pos {
    fn wire(self) -> String {
        match self {
            Pos::Party(i) => format!("p{i}"),
            Pos::Box(b, s) => format!("b{b}.{s}"),
        }
    }
}

/// A scrollbar being dragged (AbstractSelectionList.scrolling).
#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Wallpapers,
    Pasture,
}

#[derive(Default)]
struct Gui {
    boxes: Vec<Value>,
    /// (box or None for the last one, silent) from OpenPCPacket, waiting for the next client tick.
    pending: Option<(Option<usize>, bool)>,
    open: bool,
    silent: bool,
    close: bool,
    shown: usize,
    grabbed: Option<Pos>,
    preview: Option<Value>,
    confirm: bool,
    stat_view: usize,
    ticks: u32,
    size: [f32; 2],
    outbox: Vec<String>,
    sounds: Vec<&'static str>,
    /// OpenPasturePacket's limit and tethered list while opened from a pasture.
    pasture: Option<Value>,
    list_scroll: f32,
    mouse: [f32; 2],
    /// displayOptions, and the wallpaper picker shown (configuration.showParty off).
    options: bool,
    picker: bool,
    /// PCBoxWallpaperRepository.availableWallpapers as the server allows them, and PCGUI.unseenWallpapers; by name.
    wallpapers: Vec<String>,
    unseen: Vec<String>,
    unseen_sent: Vec<String>,
    wallpaper_scroll: f32,
    drag: Option<Drag>,
    /// FilterWidget and BoxNameWidget (TextWidgets); the box name's box is Some while it is focused.
    filter: Option<EditBox>,
    filter_focused: bool,
    name: Option<EditBox>,
    /// The server's answer to the last `search` (query, per piece the uuids its own data passes), and Search's
    /// passed/failed cache by uuid.
    hits: Option<(String, Vec<Vec<String>>)>,
    passed: std::collections::HashMap<String, bool>,
}

static G: Mutex<Option<Gui>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Gui) -> R) -> R {
    f(G.lock().unwrap().get_or_insert_default())
}

pub fn is_open() -> bool {
    with(|g| g.open)
}

pub struct SyncHandler;

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(v) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        with(|g| {
            // InitializePCPacket: the box count (boxes keep their contents until their SetPCBoxPacket).
            if let Some(n) = v["init"].as_u64() {
                g.boxes.resize(n as usize, serde_json::json!({"name": null, "wallpaper": null, "slots": {}}));
                g.pasture = Some(v["pasture"].clone()).filter(|p| p.is_object());
            }
            if let Some(b) = v["set"].as_u64().and_then(|i| g.boxes.get_mut(i as usize)) {
                *b = v["box"].clone();
            }
            let names = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>());
            if let Some(w) = names("wallpapers") {
                g.wallpapers = w;
            }
            if let Some(u) = names("unseen") {
                g.unseen_sent = u;
            }
            if v["open"] == true {
                g.pending = Some((v["box"].as_u64().map(|b| b as usize), v["silent"] == true));
            }
            if let Some(q) = v["search"].as_str() {
                let hits = v["hits"].as_array().map_or(vec![], |a| a.iter().map(|h| names_of(h)).collect());
                g.hits = Some((q.to_string(), hits));
                g.passed.clear();
            }
            if v["close"] == true && g.open {
                g.close = true;
            }
        });
        Ok(())
    }
}

fn names_of(v: &Value) -> Vec<String> {
    v.as_array().map_or(vec![], |a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
}

/// TextWidget's bounds (91x14) for the filter (126, 183) and the box name (126, 12).
const FILTER: [f32; 4] = [126.0, 183.0, 91.0, 14.0];
const BOX_NAME: [f32; 4] = [126.0, 12.0, 91.0, 14.0];

/// FilterWidget.iconHovered: the half-scale icon 9 left of the box, inclusive edges.
fn filter_icon(x: f32, y: f32) -> [f32; 4] {
    [x + FILTER[0] - 9.0, y + FILTER[1] + 3.0, 8.0, 8.0]
}

fn filter_value(g: &Gui) -> &str {
    g.filter.as_ref().map_or("", |f| f.value.as_str())
}

/// Search.passes: every piece passes (inverted with "!"); a word passes on the translated species name, the display
/// name, or the server's answer for the Pokémon's own data (keywords, PokemonProperties). Cached by uuid per search.
fn passes(host: &dyn ClientHost, g: &mut Gui, m: &Value) -> bool {
    let pieces = super::search_pieces(filter_value(g));
    if pieces.is_empty() {
        return true;
    }
    let uuid = m["uuid"].as_str().unwrap_or("").to_string();
    if let Some(&p) = g.passed.get(&uuid) {
        return p;
    }
    let lower = |t: &Text| host.text_string(t).unwrap_or_default().to_lowercase();
    let species = lower(&Text::translate(format!("cobblemon.species.{}.name", m["species"].as_str().unwrap_or("")), vec![]));
    let name = lower(&crate::party::client::display_name(m));
    let hits = g.hits.as_ref().filter(|(q, _)| q == filter_value(g)).map(|(_, h)| h);
    let keyword = |f: &str| matches!(f, "holding" | "helditem" | "held_item" | "fainted" | "legendary" | "mythical" | "ultrabeast" | "ultra_beast");
    let ok = pieces.iter().enumerate().all(|(i, (inverted, f))| {
        let hit = hits.and_then(|h| h.get(i)).is_some_and(|h| h.contains(&uuid));
        let pass = f.is_empty() || hit || !keyword(f) && (species.contains(f.as_str()) || name.contains(f.as_str()));
        pass != *inverted
    });
    if hits.is_some() {
        g.passed.insert(uuid, ok);
    }
    ok
}

/// TextWidget.mouseClicked's caret: past the bold large text's end, else the char under the pointer.
fn place_caret(host: &dyn ClientHost, b: &mut EditBox, start: f32, mouse_x: f32) {
    let w = |s: &str| host.text_width(&big(Text::literal(s))).map_or(0.0, |w| w as f32);
    let dx = mouse_x - start;
    let i = if dx > w(&b.value) {
        b.value.chars().count()
    } else {
        let mut sub = String::new();
        for ch in b.value.chars() {
            sub.push(ch);
            if dx <= w(&sub) {
                break;
            }
        }
        sub.chars().count().saturating_sub(1)
    };
    let shift = host.is_key_down("key.keyboard.left.shift") || host.is_key_down("key.keyboard.right.shift");
    b.move_to(&w, i, shift);
}

/// TextWidget's startPosX: the text centred in the 91 wide box, in whole pixels.
fn text_start(host: &dyn ClientHost, bx: f32, t: &Text) -> f32 {
    let w = host.text_width(&big(t.clone())).unwrap_or(0) as f32;
    bx + 45.0 - (w / 2.0).floor()
}

/// TextWidget.applyTextCursor: the value with a blinking "_" at the end while focused, else the placeholder when empty.
fn shown_text(b: Option<&EditBox>, focused: bool, placeholder: Text) -> Text {
    let value = b.map_or("", |b| b.value.as_str());
    if focused {
        let caret = b.is_some_and(|b| b.cursor() == value.chars().count() && b.blink());
        Text::literal(format!("{value}{}", if caret { "_" } else { "" }))
    } else if value.is_empty() {
        placeholder
    } else {
        Text::literal(value)
    }
}

/// TextWidget.renderCursor: the caret bar inside the text, measured on `over`'s first chars.
fn caret_bar(host: &dyn ClientHost, d: &mut dyn DrawContext, b: &EditBox, start: f32, top: f32, over: &str) {
    if b.blink() && !b.value.is_empty() && b.cursor() != b.value.chars().count() {
        let prefix: String = over.chars().take(b.cursor()).collect();
        let w = host.text_width(&big(Text::literal(prefix))).unwrap_or(0) as f32;
        d.fill([start + w - 1.0, top + 2.0, 1.0, 9.0], 0xFFD0D0D0);
    }
}

/// BoxNameWidget.unfocused: RequestRenamePCBoxPacket, and the name shown at once (none when blank).
fn unfocus_name(g: &mut Gui) {
    if let Some(b) = g.name.take() {
        g.outbox.push(format!("rename {} {}", g.shown, b.value));
        if let Some(bx) = g.boxes.get_mut(g.shown) {
            bx["name"] = if b.value.trim().is_empty() { Value::Null } else { Value::String(b.value) };
        }
    }
}

/// The filter's responder: a new Search (and its server half).
fn filter_changed(g: &mut Gui, before: &str) {
    if filter_value(g) != before {
        g.passed.clear();
        if !super::search_pieces(filter_value(g)).is_empty() {
            g.outbox.push(format!("search {}", filter_value(g)));
        }
    }
}

/// Opens the screen when the server said so, notices it closed (Escape, or out of reach), sends the queued moves.
pub fn client_tick(host: &mut dyn ClientHost) {
    let (open_now, close_now, closed, out, sounds) = with(|g| {
        let mut open_now = false;
        if let Some((b, silent)) = g.pending.take() {
            if let Some(b) = b {
                g.shown = b;
            }
            g.shown = g.shown.min(g.boxes.len().saturating_sub(1));
            *g = Gui {
                boxes: std::mem::take(&mut g.boxes),
                pasture: g.pasture.take(),
                shown: g.shown,
                open: true,
                silent,
                unseen: g.unseen_sent.clone(),
                unseen_sent: std::mem::take(&mut g.unseen_sent),
                wallpapers: std::mem::take(&mut g.wallpapers),
                ..Default::default()
            };
            open_now = true;
        } else if g.open {
            g.ticks += 1;
        }
        let close_now = std::mem::take(&mut g.close);
        let closed = g.open && !open_now && (close_now || g.ticks > 2 && host.mod_screen() != Some(MOD));
        if closed {
            g.open = false;
            if !g.silent {
                g.sounds.push("pc.off");
            }
        }
        (open_now, close_now, closed, std::mem::take(&mut g.outbox), std::mem::take(&mut g.sounds))
    });
    if open_now && host.playing() {
        host.mod_screen_open(MOD);
    }
    if close_now && host.mod_screen() == Some(MOD) {
        host.mod_screen_close(MOD);
    }
    let mut out = out;
    if closed {
        out.push("close".into());
    }
    for m in out {
        let _ = host.send_payload_to_server(&PayloadId(super::ACTION.into()), PayloadBytes(m.into_bytes()));
    }
    for s in sounds {
        // "name@pitch" for a sound not at pitch 1 (FilterWidget's icon click).
        let (s, pitch) = s.split_once('@').map_or((s, 1.0), |(s, p)| (s, p.parse().unwrap_or(1.0)));
        host.play_local_sound(&SoundPlay::ui(&format!("cobblemon:{s}")).with_pitch(pitch), 0);
    }
}

fn origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - BASE[0]) / 2.0).floor(), ((h - BASE[1]) / 2.0).floor())
}

/// A box slot; the box options push the grid 5 pixels down (StorageWidget.setupStorageSlots).
fn box_slot(x: f32, y: f32, s: usize, options: bool) -> [f32; 4] {
    let (sx, sy) = (x + 85.0, y + 27.0 + if options { 5.0 } else { 0.0 });
    [sx + 7.0 + (s % 6) as f32 * 27.0, sy + 11.0 + (s / 6) as f32 * 27.0, SLOT, SLOT]
}

/// StorageWidget's party slots: the lead alone, then pairs with the right one 8 lower.
fn party_slot(x: f32, y: f32, i: usize) -> [f32; 4] {
    let (mut px, mut py) = (x + 85.0 + 193.0, y + 27.0 + 8.0);
    if i > 0 {
        let odd = i % 2 == 1;
        let row = (i - odd as usize) / 2;
        px += if odd { 31.0 } else { 0.0 };
        py += 31.0 * row as f32 + if odd { 8.0 } else { 0.0 };
    }
    [px, py, SLOT, SLOT]
}

const RELEASE: [f32; 4] = [85.0 + 194.0, 27.0 + 124.0, 58.0, 16.0];
const YES: [f32; 4] = [85.0 + 190.0, 27.0 + 131.0, 30.0, 13.0];
const NO: [f32; 4] = [85.0 + 226.0, 27.0 + 131.0, 30.0, 13.0];
const EXIT: [f32; 4] = [320.0, 186.0, 26.0, 13.0];
const BACK: [f32; 4] = [117.0, 16.0, 7.0, 7.0];
const NEXT: [f32; 4] = [220.0, 16.0, 7.0, 7.0];
const INFO_ARROW: [f32; 4] = [1.0, 157.0, 10.0, 16.0];
const INFO_BOX: [f32; 4] = [9.0, 128.0, 63.0, 69.0];
const STORAGE: [f32; 4] = [85.0, 27.0, 174.0, 155.0];
/// IconButtons at half scale: the options toggle and the wallpaper settings button.
const OPTIONS: [f32; 4] = [218.0, 186.0, 8.0, 8.0];
const SET_WALLPAPER: [f32; 4] = [242.0, 31.0, 10.0, 10.0];
/// The sort IconButtons (PokemonSortMode order), 12 apart from (92, 31).
fn sort_button(i: usize) -> [f32; 4] {
    [92.0 + 12.0 * i as f32, 31.0, 10.0, 10.0]
}
/// WallpapersScrollingWidget: 68x146 at (274, 29), rows of 50+4 from rowLeft = left + 4, 56 wide.
const PICKER: [f32; 4] = [274.0, 29.0, 68.0, 146.0];
const WP_ROW: f32 = 54.0;

fn at(x: f32, y: f32, r: [f32; 4]) -> [f32; 4] {
    [x + r[0], y + r[1], r[2], r[3]]
}

fn get(g: &Gui, party: &[Value], p: Pos) -> Option<Value> {
    match p {
        Pos::Party(i) => at_slot(party, i).map(|f| f.1.clone()),
        Pos::Box(b, s) => g.boxes.get(b).map(|bx| &bx["slots"][s.to_string()]).filter(|v| !v.is_null()).cloned(),
    }
}

/// StorageWidget.canDeleteSelected.
fn can_release(g: &Gui, party: &[Value]) -> bool {
    match g.grabbed {
        Some(Pos::Party(_)) => party.len() > 1,
        Some(_) => true,
        None => false,
    }
}

/// The unscaled width of `t` as drawn; bold adds a pixel a glyph.
fn width(host: &dyn ClientHost, d: &dyn DrawContext, t: &Text, bold: bool) -> f32 {
    host.text_string(t).map_or(0.0, |s| d.text_width(&s) + if bold { s.chars().count() as f32 } else { 0.0 })
}

fn big(t: Text) -> Text {
    t.with_style(style(true, true, None))
}

fn bold(t: Text) -> Text {
    t.with_style(style(true, false, None))
}

fn type_small(d: &mut dyn DrawContext, t: &str, x: f32, y: f32) {
    let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0) as f32;
    blit(d, "types_small", [18.0 * i, 0.0, 18.0, 18.0], [x, y, 9.0, 9.0], 0xFFFFFFFF);
}

/// StorageSlot.renderSlot at `x, y`.
fn slot(d: &mut dyn DrawContext, m: &Value, x: f32, y: f32, pointer: Option<f32>, animate: bool) {
    let clip = [x - 2.0, y + 2.0, x + SLOT + 4.0, y + SLOT + 4.0];
    mon_model(d, m, crate::render::GuiPlace { clip, at: [x + SLOT / 2.0, y + 1.0], frame: slot_frame(2.5 * 4.5), animate });
    text(d, Text::translate("cobblemon.ui.lv.number", vec![Text::literal(m["level"].to_string())]), x + 1.0, y + 1.0, 0.5, 1.0, true, None);
    let icon = match m["gender"].as_str() {
        Some("M") => Some("pc/gender_icon_male"),
        Some("F") => Some("pc/gender_icon_female"),
        _ => None,
    };
    if let Some(icon) = icon {
        blit(d, icon, [0.0, 0.0, 6.0, 8.0], [x + 21.0, y + 1.0, 3.0, 4.0], 0xFFFFFFFF);
    }
    if let Some(off) = pointer {
        blit(d, "pc/pc_pointer", [0.0, 0.0, 11.0, 8.0], [x + 10.0, y - 3.0 - off * 0.5, 5.5, 4.0], 0xFFFFFFFF);
    }
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut party = party_mons();
    let mut guard = G.lock().unwrap();
    let Some(g) = guard.as_mut() else { return };
    g.size = d.size();
    g.mouse = mouse;
    // PasturePCGUIConfiguration.showParty = false.
    if g.pasture.is_some() {
        party.clear();
    }
    let (x, y) = origin(g.size);
    let white = 0xFFFFFFFF;
    // pc pointer bob: one pixel every 3 ticks, turning every 6.
    let bob = [0.0, 1.0, 2.0, 1.0][(g.ticks / 3 % 4) as usize];
    let loaded = g.ticks >= 10;

    // Preview: what the mouse is over, else what is held (setPreviewPokemon).
    // An open wallpaper picker hides the party (configuration.showParty = false).
    let party_shown = if g.picker { 0 } else { party::PARTY_SIZE };
    let hover = (0..party_shown).map(Pos::Party).find(|&p| hovered(mouse, rect(x, y, p, g.options)))
        .or_else(|| (0..super::PER_BOX).map(|s| Pos::Box(g.shown, s)).find(|&p| hovered(mouse, rect(x, y, p, g.options))));
    if g.grabbed.is_none() {
        if let Some(m) = hover.and_then(|p| get(g, &party, p)) {
            g.preview = Some(m);
        }
    }
    let preview = g.preview.clone().filter(|m| passes(host, g, m));

    blit(d, "summary/portrait_background", [0.0, 0.0, 66.0, 66.0], [x + 6.0, y + 27.0, 66.0, 66.0], white);
    if let Some(m) = &preview {
        mon_model(d, m, model_widget([x + 6.0, y + 27.0, 66.0, 66.0], 2.0, 325.0, -10.0));
    }
    blit(d, "pc/pc_base", [0.0, 0.0, BASE[0], BASE[1]], [x, y, BASE[0], BASE[1]], white);
    let info = if g.stat_view > 0 { "pc/info_box_stats" } else { "pc/info_box" };
    blit(d, info, [0.0, 0.0, 63.0, 69.0], [x + 9.0, y + 128.0, 63.0, 69.0], white);
    let label_x = x + 9.0 + 31.5;
    let centred = |d: &mut dyn DrawContext, t: Text, cx: f32, ty: f32, shadow: bool| {
        let w = width(host, d, &t, !shadow);
        text(d, t, cx, ty, 0.5, 1.0, shadow, Some(w));
    };
    match g.stat_view {
        0 => {
            for (k, ty) in [("ui.info.nature", 129.5), ("ui.info.ability", 146.5), ("ui.moves", 163.5)] {
                centred(d, bold(Text::translate(format!("cobblemon.{k}"), vec![])), label_x, y + ty, false);
            }
        }
        // STAT_IV, STAT_EV.
        v => {
            let k = if v == 1 { "ivs" } else { "evs" };
            centred(d, bold(Text::translate(format!("cobblemon.ui.stats.{k}"), vec![])), label_x, y + 129.5, false)
        }
    }
    let blit_btn = |d: &mut dyn DrawContext, tex: &str, r: [f32; 4]| {
        blit(d, tex, [0.0, if hovered(mouse, r) { r[3] } else { 0.0 }, r[2], r[3]], r, white);
    };
    blit_btn(d, "pc/info_arrow", at(x, y, INFO_ARROW));

    if let Some(m) = &preview {
        if m["hp"].as_f64().unwrap_or(1.0) <= 0.0 {
            blit(d, "battle/battle_status_fnt", [35.0, 0.0, 39.0, 7.0], [x + 34.0, y + 1.0, 39.0, 7.0], white);
            blit(d, "summary/status_trim", [0.0, 0.0, 3.0, 6.0], [x + 34.0, y + 2.0, 3.0, 6.0], white);
            text(d, big(Text::translate("cobblemon.ui.status.fnt", vec![])), x + 39.0, y, 1.0, 1.0, false, None);
        }
        text(d, big(Text::translate("cobblemon.ui.lv", vec![])), x + 6.0, y + 1.5, 1.0, 1.0, true, None);
        text(d, big(Text::literal(m["level"].to_string())), x + 19.0, y + 1.5, 1.0, 1.0, true, None);
        blit(d, &crate::party::client::ball_tex(m), [0.0, 0.0, 18.0, 22.0], [x + 3.5, y + 12.0, 8.0, 9.8], white);
        text(d, big(crate::party::client::display_name(m)), x + 12.0, y + 11.5, 1.0, 1.0, true, None);
        if let Some((sym, col, _)) = gender(m) {
            text(d, Text::literal(sym).with_style(style(true, true, Some(col))), x + 69.0, y + 11.5, 1.0, 1.0, true, None);
        }
        let types: Vec<&str> = m["types"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
        let spacer = if types.len() > 1 { "pc/type_spacer_double" } else { "pc/type_spacer_single" };
        blit(d, spacer, [0.0, 0.0, 126.0, 12.0], [x + 9.0, y + 118.5, 63.0, 6.0], white);
        let off = 4.5 + if types.len() > 1 { 5.0 } else { 0.0 };
        if let Some(t) = types.get(1) {
            type_small(d, t, x + 40.5 + 10.0 - off, y + 117.0);
        }
        if let Some(t) = types.first() {
            type_small(d, t, x + 40.5 - off, y + 117.0);
        }
        if g.stat_view == 0 {
            let nature = m["nature"].as_str().unwrap_or("");
            centred(d, Text::translate(format!("cobblemon.nature.{nature}"), vec![]), label_x, y + 137.0, true);
            let ability = m["ability"].as_str().unwrap_or("");
            centred(d, Text::translate(format!("cobblemon.ability.{ability}"), vec![]), label_x, y + 154.0, true);
            let moves = m["moves"].as_array().cloned().unwrap_or_default();
            for i in 0..4 {
                let t = moves.get(i).and_then(|mv| mv["id"].as_str())
                    .map_or(Text::literal("—"), |id| Text::translate(format!("cobblemon.move.{id}"), vec![]));
                centred(d, t, label_x, y + 170.5 + 7.0 * i as f32, true);
            }
        } else {
            for (i, k) in STAT_KEYS.iter().enumerate() {
                let ty = y + 139.0 + 10.0 * i as f32;
                text(d, Text::translate(format!("cobblemon.ui.stats.{k}"), vec![]), x + 13.0, ty, 0.5, 1.0, true, None);
                let k = if g.stat_view == 1 { "ivs" } else { "evs" };
                let v = m[k][i].as_u64().unwrap_or(0);
                // PCGUI: a hyper trained IV shows its effective value in italics.
                let t = match m["hyperIvs"][i].as_u64().filter(|&h| g.stat_view == 1 && h != v) {
                    Some(h) => Text::literal(h.to_string()).with_style({ let mut st = mod_api::text::TextStyle::default(); st.italic = Some(true); st }),
                    None => Text::literal(v.to_string()),
                };
                centred(d, t, x + 65.0, ty, true);
            }
        }
    } else {
        blit(d, "pc/type_spacer", [0.0, 0.0, 128.0, 12.0], [x + 7.0, y + 118.5, 64.0, 6.0], white);
    }
    blit(d, "pc/pc_spacer_top", [0.0, 0.0, 342.0, 14.0], [x + 86.5, y + 13.0, 171.0, 7.0], white);
    blit(d, "pc/pc_spacer_bottom", [0.0, 0.0, 342.0, 14.0], [x + 86.5, y + 189.0, 171.0, 7.0], white);
    blit(d, "pc/pc_spacer_right", [0.0, 0.0, 64.0, 24.0], [x + 275.5, y + 184.0, 32.0, 12.0], white);

    // Exit, box arrows, box name.
    let e = at(x, y, EXIT);
    blit_btn(d, "common/back_button", e);
    blit(d, "common/back_button_icon", [0.0, 0.0, 21.0, 11.0], [e[0] + 7.0, e[1] + 4.0, 10.5, 5.5], white);
    for (tex, r) in [("pc/pc_arrow_previous", BACK), ("pc/pc_arrow_next", NEXT)] {
        let r = at(x, y, r);
        blit(d, tex, [0.0, if hovered(mouse, r) { 14.0 } else { 0.0 }, 14.0, 14.0], r, white);
    }
    let bx = g.boxes.get(g.shown).cloned().unwrap_or_default();
    // BoxNameWidget.
    let label = bx["name"].as_str().map_or_else(
        || Text::translate("cobblemon.ui.pc.box.title", vec![Text::literal((g.shown + 1).to_string())]),
        Text::literal,
    );
    let name_focused = g.name.is_some();
    let start = text_start(host, x + BOX_NAME[0], &if name_focused { Text::literal(g.name.as_ref().map_or("", |b| b.value.as_str())) } else { label.clone() });
    text(d, big(shown_text(g.name.as_ref(), name_focused, label.clone())), start, y + BOX_NAME[1] + 3.0, 1.0, 1.0, false, None);
    if let Some(b) = &g.name {
        caret_bar(host, d, b, start, y + BOX_NAME[1], &host.text_string(&label).unwrap_or_default());
    }
    // FilterWidget.
    let f = g.filter.as_ref();
    let icon_hov = { let r = filter_icon(x, y); mouse[0] >= r[0] && mouse[1] >= r[1] && mouse[0] <= r[0] + r[2] && mouse[1] <= r[1] + r[3] };
    let v = if g.filter_focused || !filter_value(g).is_empty() || icon_hov { 16.0 } else { 0.0 };
    blit(d, "pc/pc_icon_filter", [0.0, v, 16.0, 16.0], filter_icon(x, y), white);
    let placeholder = Text::translate("cobblemon.ui.pc.filter", vec![]);
    let start = text_start(host, x + FILTER[0], &if !g.filter_focused && filter_value(g).is_empty() { placeholder.clone() } else { Text::literal(filter_value(g)) });
    let input = shown_text(f, g.filter_focused, placeholder);
    let input_s = host.text_string(&input).unwrap_or_default();
    text(d, big(input), start, y + FILTER[1] + 2.0, 1.0, 1.0, false, None);
    if let Some(b) = f.filter(|_| g.filter_focused) {
        caret_bar(host, d, b, start, y + FILTER[1], &input_s);
    }

    // StorageWidget: party panel, release, wallpaper, grid, slots.
    let (sx, sy) = (x + 85.0, y + 27.0);
    if let Some(pv) = &g.pasture {
        draw_pasture(host, d, pv, sx + 182.0, sy - 19.0, mouse, g.list_scroll);
    } else if !g.picker {
        blit(d, "pc/party_panel", [0.0, 0.0, 82.0, 169.0], [sx + 182.0, sy - 19.0, 82.0, 169.0], white);
        let label = big(Text::translate("cobblemon.ui.party", vec![]));
        let w = width(host, d, &label, true);
        text(d, label, sx + 213.0, sy - 15.5, 1.0, 1.0, true, Some(w));
    }
    if can_release(g, &party) {
        if g.confirm {
            let t = big(Text::translate("cobblemon.ui.pc.release", vec![]));
            let w = width(host, d, &t, true);
            text(d, t, sx + 223.0, sy + 119.0, 1.0, 1.0, false, Some(w));
            for (r, k) in [(YES, "yes"), (NO, "no")] {
                let r = at(x, y, r);
                blit_btn(d, "pc/pc_release_button_confirm", r);
                let t = big(Text::translate(format!("cobblemon.ui.generic.{k}"), vec![]));
                let w = width(host, d, &t, true);
                text(d, t, r[0] + 15.0, r[1] + 2.0, 1.0, 1.0, false, Some(w));
            }
        } else {
            let r = at(x, y, RELEASE);
            blit_btn(d, "pc/pc_release_button", r);
            let t = big(Text::translate("cobblemon.ui.pc.release", vec![]));
            let w = width(host, d, &t, true);
            text(d, t, r[0] + 29.0, r[1] + 3.5, 1.0, 1.0, false, Some(w));
        }
    }
    let fade = (g.ticks as f32 / 10.0).clamp(0.0, 1.0);
    let alpha = ((fade * 255.0) as u32) << 24 | 0xFFFFFF;
    // The box's wallpaper (or its alt), and the glow of the wallpaper it belongs to.
    let wallpaper = wallpaper_sprite(bx["wallpaper"].as_str().unwrap_or(""));
    blit(d, &wallpaper, [0.0, 0.0, 174.0, 155.0], [sx, sy, 174.0, 155.0], alpha);
    if let Some((dir, file)) = wallpaper.rsplit_once('/') {
        let dir = dir.strip_suffix("/alt").unwrap_or(dir);
        let glow = format!("cobblemon:gui/{dir}/glow/{file}");
        let _ = d.sprite(&glow, [0.0, 0.0, 208.0, 189.0], [sx - 17.0, sy - 17.0, 208.0, 189.0], Some(alpha));
    }
    let grid_y = sy + if g.options { 16.0 } else { 11.0 };
    blit(d, "pc/pc_screen_grid", [0.0, 0.0, 160.0, 133.0], [sx + 7.0, grid_y, 160.0, 133.0], white);
    blit(d, "pc/pc_screen_overlay", [0.0, 0.0, 174.0, 155.0], [sx, sy, 174.0, 155.0], white);
    let pointer_on = |m: &Value| preview.as_ref().is_some_and(|p| p["uuid"] == m["uuid"]).then_some(bob);
    if loaded {
        for s in 0..super::PER_BOX {
            let p = Pos::Box(g.shown, s);
            if g.grabbed == Some(p) {
                continue;
            }
            if let Some(m) = get(g, &party, p).filter(|m| passes(host, g, m)) {
                let r = rect(x, y, p, g.options);
                let animate = crate::render::gui_animates(&crate::config::get().pcProfileAnimations, hovered(mouse, r));
                slot(d, &m, r[0], r[1], pointer_on(&m), animate);
                pasture_overlay(d, g.pasture.as_ref(), &m, r, hovered(mouse, r));
            }
        }
    }
    // Box options: the options toggle, then the wallpaper picker and its button (PCGUI's IconButtons).
    if g.pasture.is_none() {
        draw_options(host, d, g, x, y, mouse);
    }
    for (i, m) in (0..party_shown).filter_map(|i| Some((i, at_slot(&party, i)?.1))) {
        if g.grabbed == Some(Pos::Party(i)) || !passes(host, g, m) {
            continue;
        }
        let r = rect(x, y, Pos::Party(i), g.options);
        let animate = crate::render::gui_animates(&crate::config::get().summaryProfileAnimations, hovered(mouse, r));
        slot(d, m, r[0], r[1], pointer_on(m), animate);
    }
    if let Some(m) = g.grabbed.and_then(|p| get(g, &party, p)) {
        slot(d, &m, mouse[0] - SLOT / 2.0, mouse[1] - SLOT / 2.0, None, true);
    }
    if icon_hov {
        let _ = d.gui_tooltip(&[Text::translate("cobblemon.ui.pc.filter.tooltip", vec![])], mouse);
    }
}

/// IconButton: a half-scale texture, its lower half when hovered or highlighted.
fn icon_button(d: &mut dyn DrawContext, tex: &str, r: [f32; 4], mouse: [f32; 2], highlighted: bool) {
    let (w, h) = (r[2] * 2.0, r[3] * 2.0);
    blit(d, tex, [0.0, if highlighted || hovered(mouse, r) { h } else { 0.0 }, w, h], r, 0xFFFFFFFF);
}

/// AbstractSelectionList's scroller: (thumb top offset, thumb height) for a list `h` tall whose rows reach `max_pos`.
fn thumb(h: f32, max_pos: f32, scroll: f32) -> (f32, f32) {
    let max = (max_pos - (h - 4.0)).max(0.0);
    let len = (h * h / max_pos.max(1.0)).floor().clamp(32.0, h - 8.0);
    let top = if max > 0.0 { (scroll.floor() * (h - len) / max).floor().max(0.0) } else { 0.0 };
    (top, len)
}

/// The scroll a scrollbar drag of `dy` adds (AbstractSelectionList.mouseDragged).
fn drag_step(h: f32, max_pos: f32, dy: f32) -> f32 {
    let max = (max_pos - (h - 4.0)).max(1.0);
    let len = (h * h / max_pos.max(1.0)).floor().clamp(32.0, h - 8.0);
    dy * (max / (h - len)).max(1.0)
}

fn wallpaper_max(n: usize) -> f32 {
    (n as f32 * WP_ROW - (PICKER[3] - 4.0)).max(0.0)
}

/// ObjectSelectionList.getEntryAtPosition for the picker: hit rows sit 4 pixels below their drawn top.
fn wallpaper_at(g: &Gui, x: f32, y: f32, mouse: [f32; 2]) -> Option<usize> {
    let p = at(x, y, PICKER);
    let left = p[0] + 4.0;
    let m = (mouse[1] - p[1]).floor() + g.wallpaper_scroll.floor() - 4.0;
    let i = (m / WP_ROW).floor() as usize;
    (hovered(mouse, p) && mouse[0] >= left && mouse[0] <= left + 56.0 && m >= 0.0 && i < g.wallpapers.len()).then_some(i)
}

/// A wallpaper's gui sprite, or its alt.
fn wallpaper_name_sprite(name: &str, alt: bool) -> String {
    match name.rsplit_once('/') {
        Some((dir, file)) if alt => format!("pc/wallpaper/{dir}/alt/{file}"),
        _ => format!("pc/wallpaper/{name}"),
    }
}

/// The options toggle, the wallpaper settings button, and WallpapersScrollingWidget.
fn draw_options(host: &dyn ClientHost, d: &mut dyn DrawContext, g: &Gui, x: f32, y: f32, mouse: [f32; 2]) {
    icon_button(d, "pc/pc_icon_options", at(x, y, OPTIONS), mouse, g.options);
    if g.options {
        // The sort buttons show their reversed icon while shift is down (showAlt), and their tooltip on hover.
        let shift = host.is_key_down("key.keyboard.left.shift") || host.is_key_down("key.keyboard.right.shift");
        for (i, mode) in super::SortMode::ALL.iter().enumerate() {
            let r = at(x, y, sort_button(i));
            let tex = format!("pc/pc_button_sort_{}{}", mode.id(), if shift { "_reverse" } else { "" });
            icon_button(d, &tex, r, mouse, false);
            if hovered(mouse, r) {
                let _ = d.gui_tooltip(&[Text::translate(format!("cobblemon.ui.sort.{}", mode.id()), vec![])], mouse);
            }
        }
    }
    if g.picker {
        let p = at(x, y, PICKER);
        blit(d, "pc/wallpaper_scroll_background", [0.0, 0.0, 68.0, 148.0], [p[0], p[1] - 1.0, 68.0, 148.0], 0xFFFFFFFF);
        let t = big(Text::translate("cobblemon.ui.pc.wallpaper", vec![]));
        let w = width(host, d, &t, true);
        text(d, t, p[0] + 23.0, p[1] - 18.0, 1.0, 1.0, true, Some(w));
        let shift = host.is_key_down("key.keyboard.left.shift") || host.is_key_down("key.keyboard.right.shift");
        let hover = wallpaper_at(g, x, y, mouse);
        let _ = d.push_clip(p);
        for (i, name) in g.wallpapers.iter().enumerate() {
            let top = p[1] - g.wallpaper_scroll.floor() + i as f32 * WP_ROW;
            if top + WP_ROW - 4.0 < p[1] || top > p[1] + p[3] {
                continue;
            }
            let left = p[0] + 4.0;
            blit(d, &wallpaper_name_sprite(name, shift), [0.0, 0.0, 174.0, 155.0], [left + 1.0, top + 5.0, 54.0, 48.0], 0xFFFFFFFF);
            let new = g.unseen.contains(name);
            let overlay = if new { "pc/pc_screen_overlay_preview_new" } else { "pc/pc_screen_overlay_preview" };
            blit(d, overlay, [0.0, if hover == Some(i) { 50.0 } else { 0.0 }, 56.0, 50.0], [left, top + 4.0, 56.0, 50.0], 0xFFFFFFFF);
        }
        // ScrollingWidget.renderScrollbar, 5 wide at x + width - 3 (the widget's clip keeps 3 of it).
        let max_pos = g.wallpapers.len() as f32 * WP_ROW;
        if wallpaper_max(g.wallpapers.len()) > 0.0 {
            let xl = p[0] + p[2] - 3.0;
            let (top, len) = thumb(p[3], max_pos, g.wallpaper_scroll);
            d.fill([xl, p[1], 5.0, p[3]], 0xFF000000);
            d.fill([xl, p[1] + top, 5.0, len], 0xFF808080);
            d.fill([xl, p[1] + top, 4.0, len - 1.0], 0xFFC0C0C0);
        }
        let _ = d.pop_clip();
    }
    if g.options {
        icon_button(d, "pc/pc_button_set_wallpaper", at(x, y, SET_WALLPAPER), mouse, g.picker);
    }
}

/// A click on the box options; true when used.
fn click_options(g: &mut Gui, x: f32, y: f32, mouse: [f32; 2], shift: bool) -> bool {
    if hovered(mouse, at(x, y, OPTIONS)) {
        g.options = !g.options;
        if !g.options {
            g.picker = false;
        }
        g.sounds.push("pc.click");
        return true;
    }
    // SortPCBoxPacket for the box on screen, descending with shift; the selection is dropped (resetSelected).
    if g.options {
        if let Some(mode) = super::SortMode::ALL.iter().enumerate().find(|(i, _)| hovered(mouse, at(x, y, sort_button(*i)))).map(|(_, m)| *m) {
            g.grabbed = None;
            g.outbox.push(format!("sort {} {} {}", g.shown, mode.id(), shift as u8));
            g.sounds.push("pc.click");
            return true;
        }
    }
    if g.options && hovered(mouse, at(x, y, SET_WALLPAPER)) {
        g.picker = !g.picker;
        if !g.unseen.is_empty() {
            g.outbox.push(format!("wallpapers_seen {}", g.unseen.join(" ")));
        }
        g.sounds.push("pc.click");
        return true;
    }
    if !g.picker {
        return false;
    }
    let p = at(x, y, PICKER);
    if hovered(mouse, p) && mouse[0] >= p[0] + p[2] - 3.0 {
        if wallpaper_max(g.wallpapers.len()) > 0.0 {
            g.drag = Some(Drag::Wallpapers);
        }
        return true;
    }
    if let Some(i) = wallpaper_at(g, x, y, mouse) {
        let name = g.wallpapers[i].clone();
        g.outbox.push(format!("wallpaper {} {name} {}", g.shown, shift as u8));
        if let Some(b) = g.boxes.get_mut(g.shown) {
            b["wallpaper"] = Value::String(format!("cobblemon:textures/gui/{}.png", wallpaper_name_sprite(&name, shift)));
        }
        g.unseen.retain(|n| *n != name);
        g.sounds.push("pc.click");
        return true;
    }
    false
}

/// StorageSlot's pasture overlays: the pasture icon on a tethered Pokémon (faded when it is in another pasture), and
/// on hover in pasture mode the "put out" icon when it may go.
fn pasture_overlay(d: &mut dyn DrawContext, pasture: Option<&Value>, m: &Value, r: [f32; 4], hover: bool) {
    let white = 0xFFFFFFFF;
    let icon = if m["tethering"].as_str().is_some_and(|t| !t.is_empty()) {
        blit(d, "pc/pc_slot_overlay", [0.0, 0.0, SLOT, SLOT], r, white);
        let here = pasture.is_none_or(|pv| tethered(pv).iter().any(|t| t["uuid"] == m["uuid"]));
        Some(("pasture/pc_slot_icon_pasture", if here { white } else { 0x80FFFFFF }))
    } else if hover && pasture.is_some_and(|pv| can_pasture(pv, m)) {
        blit(d, "pc/pc_slot_overlay", [0.0, 0.0, SLOT, SLOT], r, white);
        Some(("pasture/pc_slot_icon_move", white))
    } else {
        None
    };
    if let Some((tex, tint)) = icon {
        blit(d, tex, [0.0, 0.0, 20.0, 20.0], [r[0] + 7.5, r[1] + 7.5, 10.0, 10.0], tint);
    }
}

fn tethered(pv: &Value) -> Vec<Value> {
    pv["tethered"].as_array().cloned().unwrap_or_default()
}

/// PasturePCGUIConfiguration.canSelect and StorageSlot's limits.
fn can_pasture(pv: &Value, m: &Value) -> bool {
    let list = tethered(pv);
    let limit = pv["limit"].as_u64().unwrap_or(0) as usize;
    let max = pv["max"].as_u64().unwrap_or(0) as usize;
    m["tethering"].as_str().is_none_or(str::is_empty) && m["hp"].as_u64().unwrap_or(1) > 0
        && list.len() < limit && list.iter().filter(|t| t["mine"] == true).count() < max
}

/// PasturePokemonScrollList: rows 32 apart from listY, the list clipped to 115 pixels.
const ROW: f32 = 32.0;
const LIST_H: f32 = 115.0;
/// PasturePokemonScrollList.HEIGHT, its top 4 above listY.
const PASTURE_H: f32 = 120.0;

fn list_origin(px: f32, py: f32) -> (f32, f32) {
    (px + 6.0, py + 31.0)
}

fn max_scroll(n: usize) -> f32 {
    (n as f32 * ROW - 116.0).max(0.0)
}

/// PastureWidget at the party panel's place.
fn draw_pasture(host: &dyn ClientHost, d: &mut dyn DrawContext, pv: &Value, px: f32, py: f32, mouse: [f32; 2], scroll: f32) {
    let white = 0xFFFFFFFF;
    blit(d, "pasture/pasture_panel", [0.0, 0.0, 82.0, 169.0], [px, py, 82.0, 169.0], white);
    let t = big(Text::translate("cobblemon.ui.pasture", vec![]));
    let w = width(host, d, &t, true);
    text(d, t, px + 31.5, py + 3.5, 1.0, 1.0, false, Some(w));
    let (lx, ly) = list_origin(px, py);
    let list = tethered(pv);
    let area = [lx, ly, 70.0, LIST_H];
    let _ = d.push_clip(area);
    for (i, m) in list.iter().enumerate() {
        let (x, y) = (lx, ly + i as f32 * ROW - scroll + 2.0);
        if y + 29.0 < ly || y > ly + LIST_H {
            continue;
        }
        let hover = hovered(mouse, area) && hovered(mouse, [x, y, 62.0, 29.0]);
        let mine = m["mine"] == true;
        let tex = if mine { "pasture/pasture_slot_owner" } else { "pasture/pasture_slot" };
        blit(d, tex, [0.0, if hover { 29.0 } else { 0.0 }, 62.0, 29.0], [x, y, 62.0, 29.0], white);
        // PasturePokemonScrollList: from (11 + 12.5, -1), cut off by the list
        let clip = [lx, (y - 20.0).max(ly), lx + 70.0, (y + 29.0).min(ly + LIST_H)];
        mon_model(d, m, crate::render::GuiPlace { clip, at: [x + 11.0 + SLOT / 2.0, y - 1.0], frame: slot_frame(2.5 * 4.5), animate: true });
        crate::items::client::item_icon(host, d, m["heldItem"].as_str().unwrap_or(""), [x + 23.5, y + 13.0], 8.0);
        let lv = Text::translate("cobblemon.ui.lv.number", vec![Text::literal(m["level"].to_string())]);
        let w = width(host, d, &lv, false);
        text(d, lv, x + 59.0, y + 17.0, 0.5, 1.0, true, Some(2.0 * w));
        let name = if hover && !mine {
            Text::literal(m["owner"].as_str().unwrap_or(""))
        } else {
            Text::translate(format!("cobblemon.species.{}.name", m["species"].as_str().unwrap_or("")), vec![])
        };
        text(d, name, x + 11.0, y + 24.0, 0.5, 1.0, false, None);
        if let Some((_, _, g)) = gender(m) {
            blit(d, g, [0.0, 0.0, 5.0, 7.0], [x + 56.5, y + 24.0, 2.5, 3.5], white);
        }
        if mine {
            let b = [x + 2.0, y + 11.0, 7.0, 7.0];
            blit(d, "pasture/pasture_slot_icon_move", [0.0, if hovered(mouse, b) { 14.0 } else { 0.0 }, 14.0, 14.0], b, white);
            // PastureSlotIconConflictButton, for a willDefendOwner species.
            if m["can_defend"] == true {
                let on = m["conflict"] == true;
                let r = conflict_button(x, y);
                let over = hovered(mouse, area) && hovered(mouse, r);
                let tex = if on { "pasture/pasture_slot_button_active" } else { "pasture/pasture_slot_button" };
                blit(d, tex, [0.0, if over { 11.0 } else { 0.0 }, 15.0, 11.0], r, white);
                blit(d, "pasture/pasture_slot_icon_defend", [0.0, if on && over { 11.0 } else { 0.0 }, 11.0, 11.0], [x + 49.0, y + 6.0, 5.5, 5.5], white);
            }
        }
    }
    // The vanilla scroller, 6 wide at x + width - 3 over the list's full height (from listY - 4), inside the clip.
    if max_scroll(list.len()) > 0.0 {
        let (top, len) = thumb(PASTURE_H, list.len() as f32 * ROW, scroll);
        let (bx, by) = (lx + 67.0, ly - 4.0);
        let _ = d.sprite("gui/sprites/widget/scroller_background", [0.0, 0.0, 6.0, 32.0], [bx, by, 6.0, PASTURE_H], None);
        let _ = d.sprite("gui/sprites/widget/scroller", [0.0, 0.0, 6.0, 32.0], [bx, by + top, 6.0, len], None);
    }
    let _ = d.pop_clip();
    blit(d, "pasture/pasture_scroll_overlay", [0.0, 0.0, 70.0, 131.0], [lx, ly - 13.0, 70.0, 131.0], white);
    let n = list.iter().filter(|m| m["mine"] == true).count();
    let t = big(Text::literal(format!("{n}/{}", pv["max"].as_u64().unwrap_or(0))));
    let w = width(host, d, &t, true);
    text(d, t, lx + 35.0, ly - 11.0, 1.0, 1.0, false, Some(w));
    let r = [px + 6.0, py + 153.0, 70.0, 17.0];
    blit(d, "pasture/pasture_button", [0.0, if hovered(mouse, r) { 17.0 } else { 0.0 }, 70.0, 17.0], r, white);
    let t = big(Text::translate("cobblemon.ui.pasture.recall_all", vec![]));
    let w = width(host, d, &t, true);
    text(d, t, r[0] + 35.0, r[1] + 4.0, 1.0, 1.0, true, Some(w));
}

/// The row's defend button (PASTURE_CONFLICT).
fn conflict_button(x: f32, y: f32) -> [f32; 4] {
    [x + 44.0, y + 3.0, 15.0, 11.0]
}

/// A click in pasture mode: recall all, a row's recall or defend button, or a box Pokémon to put out.
fn click_pasture(g: &mut Gui, pv: &Value, mouse: [f32; 2], x: f32, y: f32) -> bool {
    let (px, py) = (x + 85.0 + 182.0, y + 27.0 - 19.0);
    if hovered(mouse, [px + 6.0, py + 153.0, 70.0, 17.0]) {
        g.outbox.push("unpasture_all".into());
        g.sounds.push("pc.click");
        return true;
    }
    let (lx, ly) = list_origin(px, py);
    // PasturePokemonScrollList.updateScrollingState: the 3 pixels from the scrollbar's x, listY to bottom.
    let n = tethered(pv).len();
    if mouse[0] >= lx + 67.0 && mouse[0] < lx + 70.0 && mouse[1] >= ly && mouse[1] < ly + PASTURE_H - 4.0 {
        if max_scroll(n) > 0.0 {
            g.drag = Some(Drag::Pasture);
        }
        return true;
    }
    if hovered(mouse, [lx, ly, 70.0, LIST_H]) {
        for (i, m) in tethered(pv).iter().enumerate() {
            let ry = ly + i as f32 * ROW - g.list_scroll + 2.0;
            if m["mine"] == true && hovered(mouse, [lx + 2.0, ry + 11.0, 7.0, 7.0]) {
                g.outbox.push(format!("unpasture {}", m["uuid"].as_str().unwrap_or("")));
                g.sounds.push("pc.click");
            } else if m["mine"] == true && m["can_defend"] == true && hovered(mouse, conflict_button(lx, ry)) {
                let on = if m["conflict"] == true { 0 } else { 1 };
                g.outbox.push(format!("conflict {} {on}", m["uuid"].as_str().unwrap_or("")));
                g.sounds.push("pc.click");
            }
        }
        return true;
    }
    if g.ticks < 10 {
        return false;
    }
    let Some(s) = (0..super::PER_BOX).find(|&s| hovered(mouse, box_slot(x, y, s, false))) else { return false };
    if get(g, &[], Pos::Box(g.shown, s)).is_some_and(|m| can_pasture(pv, &m)) {
        g.outbox.push(format!("pasture {}", Pos::Box(g.shown, s).wire()));
        g.sounds.push("pc.click");
    }
    true
}

fn rect(x: f32, y: f32, p: Pos, options: bool) -> [f32; 4] {
    match p {
        Pos::Party(i) => party_slot(x, y, i),
        Pos::Box(_, s) => box_slot(x, y, s, options),
    }
}

fn change_box(g: &mut Gui, delta: isize) {
    let n = g.boxes.len().max(1) as isize;
    g.shown = ((g.shown as isize + delta).rem_euclid(n)) as usize;
    g.sounds.push("pc.click");
}

/// A click on PCGUI; true when the screen used it.
pub fn click(host: &dyn ClientHost, mouse: [f32; 2], mods: u32) -> bool {
    let shift = mods & 1 != 0;
    let party = party_mons();
    with(|g| {
        let (x, y) = origin(g.size);
        g.drag = None;
        // TextWidget.mouseClicked: a click off a focused box unfocuses it; on one focuses it and places the caret.
        let (name_r, filter_r) = (at(x, y, BOX_NAME), at(x, y, FILTER));
        if g.name.is_some() && !hovered(mouse, name_r) {
            unfocus_name(g);
        }
        if g.filter_focused && !hovered(mouse, filter_r) {
            g.filter_focused = false;
        }
        let icon = filter_icon(x, y);
        let on_icon = mouse[0] >= icon[0] && mouse[1] >= icon[1] && mouse[0] <= icon[0] + icon[2] && mouse[1] <= icon[1] + icon[3];
        if on_icon || hovered(mouse, filter_r) {
            if on_icon {
                g.sounds.push("pc.click@0.25");
            }
            let was = g.filter_focused;
            let b = g.filter.get_or_insert_with(|| EditBox::new("", 19, false, 91.0));
            if !was {
                b.focus();
            }
            g.filter_focused = true;
            if !on_icon || !was {
                let start = text_start(host, filter_r[0], &Text::literal(b.value.clone()));
                place_caret(host, b, start, if on_icon { filter_r[0] + 45.5 } else { mouse[0] });
            }
            return true;
        }
        if hovered(mouse, name_r) {
            if g.name.is_none() {
                let value = g.boxes.get(g.shown).and_then(|b| b["name"].as_str()).unwrap_or("").to_string();
                let mut b = EditBox::new(&value, 19, false, 91.0);
                b.focus();
                g.name = Some(b);
            }
            let b = g.name.as_mut().unwrap();
            let start = text_start(host, name_r[0], &Text::literal(b.value.clone()));
            place_caret(host, b, start, mouse[0]);
            return true;
        }
        if hovered(mouse, at(x, y, EXIT)) {
            g.close = true;
            return true;
        }
        if hovered(mouse, at(x, y, BACK)) {
            change_box(g, -1);
            return true;
        }
        if hovered(mouse, at(x, y, NEXT)) {
            change_box(g, 1);
            return true;
        }
        if hovered(mouse, at(x, y, INFO_ARROW)) {
            g.stat_view = (g.stat_view + 1) % 3;
            g.sounds.push("pc.click");
            return true;
        }
        if let Some(pv) = g.pasture.clone() {
            return click_pasture(g, &pv, mouse, x, y);
        }
        if click_options(g, x, y, mouse, shift) {
            return true;
        }
        if can_release(g, &party) {
            if g.confirm {
                if hovered(mouse, at(x, y, YES)) {
                    let p = g.grabbed.take().unwrap();
                    g.outbox.push(format!("release {}", p.wire()));
                    g.sounds.push("pc.release");
                    g.confirm = false;
                    g.preview = None;
                    return true;
                }
                if hovered(mouse, at(x, y, NO)) {
                    g.confirm = false;
                    g.sounds.push("pc.click");
                    return true;
                }
            } else if hovered(mouse, at(x, y, RELEASE)) {
                g.confirm = true;
                g.sounds.push("pc.click");
                return true;
            }
        }
        let loaded = g.ticks >= 10;
        let Some(p) = (0..party::PARTY_SIZE).map(Pos::Party).chain((0..super::PER_BOX).map(|s| Pos::Box(g.shown, s)))
            .filter(|p| if let Pos::Party(_) = p { !g.picker } else { loaded })
            .find(|&p| hovered(mouse, rect(x, y, p, g.options)))
        else {
            return false;
        };
        g.confirm = false;
        if g.grabbed == Some(p) {
            g.grabbed = None;
            g.preview = None;
            g.sounds.push("pc.drop");
            return true;
        }
        let here = get(g, &party, p);
        // StorageSlot.clickable: an empty slot or one the search shows.
        if here.as_ref().is_some_and(|m| !g.passed.get(m["uuid"].as_str().unwrap_or("")).copied().unwrap_or(true)) {
            return false;
        }
        match g.grabbed {
            None => {
                let Some(m) = here else { return true };
                if shift {
                    let to = match p {
                        Pos::Box(..) => (0..party::PARTY_SIZE).find(|&i| at_slot(&party, i).is_none()).map(Pos::Party),
                        Pos::Party(_) if !(crate::config::settings().preventCompletePartyDeposit && party.len() == 1) => (0..super::PER_BOX).map(|s| Pos::Box(g.shown, s)).find(|&q| get(g, &party, q).is_none()),
                        _ => None,
                    };
                    if let Some(to) = to {
                        g.outbox.push(format!("move {} {}", p.wire(), to.wire()));
                        g.sounds.push("pc.drop");
                        return true;
                    }
                }
                g.grabbed = Some(p);
                g.preview = Some(m);
                g.sounds.push("pc.grab");
            }
            Some(from) => {
                // preventCompletePartyDeposit: the last party member can't go into an empty box slot.
                if crate::config::settings().preventCompletePartyDeposit && matches!(from, Pos::Party(_)) && matches!(p, Pos::Box(..)) && here.is_none() && party.len() == 1 {
                    return true;
                }
                g.outbox.push(format!("move {} {}", from.wire(), p.wire()));
                g.sounds.push("pc.drop");
                g.grabbed = None;
                g.preview = None;
            }
        }
        true
    })
}

pub fn scroll(dy: f64) {
    if dy == 0.0 {
        return;
    }
    with(|g| {
        let (x, y) = origin(g.size);
        let (lx, ly) = list_origin(x + 85.0 + 182.0, y + 27.0 - 19.0);
        let step = if dy > 0.0 { 1 } else { -1 };
        match &g.pasture {
            // AbstractSelectionList: half a row a notch.
            Some(pv) if hovered(g.mouse, [lx, ly, 70.0, LIST_H]) => {
                let max = max_scroll(tethered(pv).len());
                g.list_scroll = (g.list_scroll - dy as f32 * ROW / 2.0).clamp(0.0, max);
            }
            _ if g.picker && hovered(g.mouse, at(x, y, PICKER)) => {
                let max = wallpaper_max(g.wallpapers.len());
                g.wallpaper_scroll = (g.wallpaper_scroll - dy as f32 * WP_ROW / 2.0).clamp(0.0, max);
            }
            // PCGUI.mouseScrolled: the info box cycles info, IVs and EVs.
            _ if hovered(g.mouse, at(x, y, INFO_BOX)) => g.stat_view = ((g.stat_view as isize + step + 3) % 3) as usize,
            // The box changes without a sound (StorageWidget.box).
            _ if hovered(g.mouse, at(x, y, STORAGE)) => {
                let n = g.boxes.len().max(1) as isize;
                g.shown = ((g.shown as isize - step).rem_euclid(n)) as usize;
            }
            _ => {}
        }
    })
}

/// A held left-button move: the scrollbar grabbed by the last click follows it. True when used.
pub fn drag(mouse: [f32; 2], delta: [f32; 2]) -> bool {
    with(|g| {
        let (x, y) = origin(g.size);
        g.mouse = mouse;
        match g.drag {
            Some(Drag::Wallpapers) => {
                let p = at(x, y, PICKER);
                let max = wallpaper_max(g.wallpapers.len());
                g.wallpaper_scroll = if mouse[1] < p[1] {
                    0.0
                } else if mouse[1] > p[1] + p[3] {
                    max
                } else {
                    (g.wallpaper_scroll + drag_step(p[3], g.wallpapers.len() as f32 * WP_ROW, delta[1])).clamp(0.0, max)
                };
                true
            }
            Some(Drag::Pasture) => {
                let (lx, ly) = list_origin(x + 85.0 + 182.0, y + 27.0 - 19.0);
                let n = g.pasture.as_ref().map_or(0, |pv| tethered(pv).len());
                let max = max_scroll(n);
                // PasturePokemonScrollList adds the drag one to one while the pointer is right of the scrollbar's x,
                // and vanilla's own scroller drag runs as well.
                let own = if mouse[0] >= lx + 67.0 { delta[1] } else { 0.0 };
                g.list_scroll = if mouse[1] < ly {
                    0.0
                } else if mouse[1] > ly + PASTURE_H - 4.0 {
                    max
                } else {
                    (g.list_scroll + own + drag_step(PASTURE_H, n as f32 * ROW, delta[1])).clamp(0.0, max)
                };
                true
            }
            None => false,
        }
    })
}

/// PCGUI.keyPressed: a focused text box takes the keys (Enter or Escape leave it; Escape keeps the box name);
/// otherwise left/right change the box.
pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    let typing = with(|g| {
        if g.name.is_none() && !g.filter_focused {
            return false;
        }
        let leave = matches!(key, "key.keyboard.escape" | "key.keyboard.enter" | "key.keyboard.keypad.enter");
        if let Some(b) = g.name.as_mut() {
            match key {
                "key.keyboard.escape" => g.name = None,
                _ if leave => unfocus_name(g),
                _ => { b.key(host, key, mods); }
            }
        } else if leave {
            g.filter_focused = false;
        } else {
            let before = filter_value(g).to_string();
            if let Some(b) = g.filter.as_mut() {
                b.key(host, key, mods);
            }
            filter_changed(g, &before);
        }
        true
    });
    if typing {
        return true;
    }
    match key {
        "key.keyboard.left" => with(|g| change_box(g, -1)),
        "key.keyboard.right" => with(|g| change_box(g, 1)),
        _ => return false,
    }
    true
}

/// charTyped into the focused text box. True when used.
pub fn char_typed(host: &dyn ClientHost, c: char) -> bool {
    with(|g| {
        if let Some(b) = g.name.as_mut() {
            b.typed(host, c);
        } else if g.filter_focused {
            let before = filter_value(g).to_string();
            if let Some(b) = g.filter.as_mut() {
                b.typed(host, c);
            }
            filter_changed(g, &before);
        } else {
            return false;
        }
        true
    })
}
