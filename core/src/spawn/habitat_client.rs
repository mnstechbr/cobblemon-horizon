//! The habitat block's editor (client/gui/habitat): HabitatEditGUI, HabitatPoolSelectionGUI, HabitatPoolEditorGUI
//! and HabitatSpawnEditorGUI, as pages of the shared "cobblemon" mod screen. They are vanilla widget screens in
//! Cobblemon (buttons and edit boxes in a column at x 10); here they are drawn with the same vanilla button and edit
//! box sprites, header, footer and centred title, with the same labels, order, validation messages and behaviour. OpenHabitatBlockEditorPacket opens it, Save sends
//! SaveHabitatBlockSettingsPacket (habitat.rs).
use std::collections::BTreeMap;
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, Text};
use serde_json::{json, Value};

use super::habitat::{int_range, int_ranges, Activated, HabitatSpawn, Order, Pool, Settings, Style, Trigger, SAVE};
use crate::battle::ui::{hovered, style, text};

const MOD: &str = "cobblemon";
const ROW: f32 = 24.0;
const LABEL: f32 = 12.0;
/// The invalid text colour.
const INVALID: Option<&str> = Some("red");
/// TimeRange.timeRanges without "any", after "Any".
const TIMES: [&str; 11] = ["day", "night", "morning", "noon", "afternoon", "evening", "midnight", "predawn", "dawn", "dusk", "twilight"];

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Edit,
    Select,
    Pool,
    Spawn(usize),
}

#[derive(Clone, PartialEq)]
enum Act {
    Order,
    Mode,
    Trigger,
    Replace,
    ChoosePool,
    ViewPool,
    Save,
    Pick(Option<usize>),
    Back,
    EditSpawn(usize),
    RemoveSpawn(usize),
    AddSpawn,
    Position,
    Bucket,
    Time,
}

enum Kind {
    /// The screen title, centred at y 8.
    Title(Text),
    Label(Text, Option<&'static str>),
    Button(Text, Act, bool),
    Field(&'static str),
}

struct W {
    r: [f32; 4],
    kind: Kind,
}

struct Data {
    pos: Value,
    spawned: i64,
    phase: i64,
    max_level: i32,
    types: Vec<String>,
    world_buckets: Vec<String>,
    activated_buckets: Vec<String>,
    pools: Vec<Pool>,
    settings: Settings,
}

#[derive(Default)]
struct State {
    data: Option<Data>,
    page: Option<Page>,
    /// Edit boxes' text, by field id (filled when a page opens).
    fields: BTreeMap<&'static str, String>,
    /// Field id → validation message key, in insertion order of the checks.
    errors: Vec<(&'static str, &'static str)>,
    focus: Option<&'static str>,
    scroll: f32,
    size: [f32; 2],
    opening: bool,
    close: bool,
    ticks: u32,
    outbox: Vec<String>,
    /// The mimic box's text and, when it names a block in #cobblemon:habitat_mimics, that block's id (checked in
    /// client_tick, which has the host's tags).
    mimic: (String, Option<String>),
    /// pokemonSpeciesByTranslatedName: the selected language's species name, lowercased → species id, and id →
    /// name as shown (filled in client_tick, which has the host's translations).
    names: (BTreeMap<String, String>, BTreeMap<String, String>),
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

pub struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    /// OpenHabitatBlockEditorHandler: the HabitatEditGUI.
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        let strs = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        let Some(settings) = Settings::from_dto(&v["settings"]) else { return Ok(()) };
        let data = Data {
            pos: v["pos"].clone(),
            spawned: v["currentlySpawned"].as_i64().unwrap_or(0),
            phase: v["currentPhase"].as_i64().unwrap_or(1),
            max_level: v["maxPokemonLevel"].as_i64().unwrap_or(100) as i32,
            types: strs("spawnablePositionTypes"),
            world_buckets: strs("worldBuckets"),
            activated_buckets: strs("activatedHabitatBuckets"),
            pools: v["habitatPools"].as_array().map(|a| a.iter().map(Pool::from_json).collect()).unwrap_or_default(),
            settings,
        };
        with(|s| {
            *s = State { data: Some(data), opening: true, outbox: std::mem::take(&mut s.outbox), ..Default::default() };
            enter(s, Page::Edit);
        });
        Ok(())
    }
}

pub fn is_open() -> bool {
    with(|s| s.page.is_some())
}

pub fn client_tick(host: &mut dyn ClientHost) {
    let (open, close, out) = with(|s| {
        let out = std::mem::take(&mut s.outbox);
        if s.page.is_none() {
            return (false, false, out);
        }
        s.ticks += 1;
        if s.names.0.is_empty() {
            for id in crate::party::data::SPECIES.lines().filter_map(|l| l.split('|').next()) {
                let key = format!("cobblemon.species.{id}.name");
                let name = host.translate(&key).unwrap_or(key);
                s.names.0.insert(name.to_lowercase(), id.to_owned());
                s.names.1.insert(id.to_owned(), name);
            }
        }
        // The mimic responder: a block id (ResourceLocation, no properties) in the HABITAT_MIMICS tag.
        let text = s.fields.get("mimic").cloned().unwrap_or_default();
        if s.mimic.0 != text || s.ticks == 1 {
            let ok = (!text.contains('[') && !text.is_empty()).then(|| host.block_state_id(&text)).flatten()
                .filter(|st| host.block_in_tag(st.block(), "cobblemon:habitat_mimics") == Some(true));
            s.mimic = (text, ok.map(|st| st.block().id(&*host)));
            apply(s);
        }
        let open = std::mem::take(&mut s.opening);
        if s.ticks > 2 && host.mod_screen() != Some(MOD) {
            s.page = None;
            return (false, false, out);
        }
        let close = std::mem::take(&mut s.close);
        if close {
            s.page = None;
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
        let _ = host.send_payload_to_server(&PayloadId(SAVE.into()), PayloadBytes(msg.into_bytes()));
    }
}

fn lang(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.ui.edit.habitat{key}"), args)
}

fn lit(s: impl Into<String>) -> Text {
    Text::literal(s.into())
}

/// The bucket and position lists the spawn editor cycles (activated pools use the activated buckets).
fn buckets(d: &Data) -> &[String] {
    if d.settings.activated() { &d.activated_buckets } else { &d.world_buckets }
}

fn opt_num(v: Option<i32>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

/// A page opens: its edit boxes take the settings' values.
fn enter(s: &mut State, page: Page) {
    let Some(d) = &s.data else { return };
    let st = &d.settings;
    let mut f: BTreeMap<&'static str, String> = BTreeMap::new();
    match page {
        Page::Edit => {
            f.insert("mimic", st.mimic.clone());
            f.insert("level_min", st.level.0.to_string());
            f.insert("level_max", st.level.1.to_string());
            match &st.style {
                Style::Activated(a) => {
                    f.insert("spawn_range", a.spawn_range.to_string());
                    f.insert("cancelled_range", a.cancel.to_string());
                    f.insert("max_spawns", a.max_spawns.to_string());
                }
                Style::Natural { range, .. } => {
                    f.insert("influence_range", range.to_string());
                }
            }
        }
        Page::Spawn(i) => {
            if let Some(sp) = st.pool.spawns.get(i) {
                f.insert("species", s.names.1.get(&sp.species).unwrap_or(&sp.species).clone());
                f.insert("weight", sp.weight.to_string());
                f.insert("level_min", sp.level.0.to_string());
                f.insert("level_max", if sp.level.1 == i32::MAX { d.max_level } else { sp.level.1 }.to_string());
                f.insert("modifiers", sp.modifiers.clone().unwrap_or_default());
                f.insert("phases", sp.phases.clone().unwrap_or_default());
                f.insert("min_light", opt_num(sp.min_light));
                f.insert("max_light", opt_num(sp.max_light));
            }
        }
        Page::Select | Page::Pool => {}
    }
    s.fields = f;
    s.errors.clear();
    s.focus = None;
    s.scroll = 0.0;
    s.page = Some(page);
}

/// Every edit box's value checked and, when valid, written to the settings (the EditBox responders).
fn apply(s: &mut State) {
    let Some(page) = s.page else { return };
    let Some(d) = &mut s.data else { return };
    let f = &s.fields;
    let num = |k: &str| f.get(k).and_then(|v| v.trim().parse::<i32>().ok());
    let mut errors = vec![];
    match page {
        Page::Edit => {
            let st = &mut d.settings;
            let mimic = f.get("mimic").cloned().unwrap_or_default();
            if let (text, Some(id)) = &s.mimic
                && *text == mimic
            {
                st.mimic = id.clone();
            } else {
                errors.push(("mimic", "validation.mimic"));
            }
            match (num("level_min"), num("level_max")) {
                (Some(a), Some(b)) if a >= 1 && b <= d.max_level && a <= b => st.level = (a, b),
                _ => errors.push(("level_min", "validation.level_range")),
            }
            match &mut st.style {
                Style::Activated(a) => {
                    match num("spawn_range") {
                        Some(v) if v >= 0 => a.spawn_range = v,
                        _ => errors.push(("spawn_range", "validation.spawn_range")),
                    }
                    match num("cancelled_range") {
                        Some(v) if v == -1 || (0..=64).contains(&v) => a.cancel = v,
                        _ => errors.push(("cancelled_range", "validation.cancelled_range")),
                    }
                    match num("max_spawns") {
                        Some(v) if v >= -1 => a.max_spawns = v,
                        _ => errors.push(("max_spawns", "validation.max_spawns")),
                    }
                }
                Style::Natural { range, .. } => match num("influence_range") {
                    Some(v) if v >= 0 => *range = v,
                    _ => errors.push(("influence_range", "validation.influence_range")),
                },
            }
        }
        Page::Spawn(i) => {
            let max_level = d.max_level;
            let Some(sp) = d.settings.pool.spawns.get_mut(i) else { return };
            // parseSpecies: the translated name, else an identifier defaulting to the cobblemon namespace.
            let lowered = f.get("species").map(|v| v.to_lowercase()).unwrap_or_default();
            let id = lowered.strip_prefix("cobblemon:").unwrap_or(&lowered);
            let species = s.names.0.get(&lowered).cloned().or_else(|| crate::party::species(id).map(|_| id.to_owned()));
            if let Some(species) = species {
                sp.species = species;
            } else {
                errors.push(("species", "validation.species"));
            }
            match f.get("weight").and_then(|v| v.trim().parse::<f64>().ok()) {
                Some(w) if w > 0.0 => sp.weight = w,
                _ => errors.push(("weight", "validation.weight")),
            }
            match (num("level_min"), num("level_max")) {
                (Some(a), Some(b)) if a >= 1 && b <= max_level && a <= b => sp.level = (a, b),
                _ => errors.push(("level_min", "validation.level_range")),
            }
            let modifiers = f.get("modifiers").map(|m| m.trim().to_owned()).unwrap_or_default();
            sp.modifiers = (!modifiers.is_empty()).then_some(modifiers);
            let phases = f.get("phases").map(|m| m.replace(' ', "")).unwrap_or_default();
            if phases.is_empty() {
                sp.phases = None;
            } else if phases.split(',').all(|p| int_range(p).is_some_and(|(a, b)| a >= 1 && a <= b)) {
                sp.phases = Some(phases);
            } else {
                errors.push(("phases", "validation.phases_list"));
            }
            for (k, slot, err) in [("min_light", &mut sp.min_light, "validation.min_light"), ("max_light", &mut sp.max_light, "validation.max_light")] {
                match f.get(k).map(|v| v.trim()).unwrap_or("") {
                    "" => *slot = None,
                    v => match v.parse::<i32>() {
                        Ok(l) if (0..=15).contains(&l) => *slot = Some(l),
                        _ => errors.push((k, err)),
                    },
                }
            }
        }
        Page::Select | Page::Pool => {}
    }
    s.errors = errors;
}

/// The page's widgets, top to bottom, at x 10 (scrolled).
fn widgets(s: &State) -> Vec<W> {
    let Some(d) = &s.data else { return vec![] };
    let Some(page) = s.page else { return vec![] };
    let st = &d.settings;
    let [w, h] = s.size;
    let bw = (w - 20.0).min(300.0);
    let mut out = vec![];
    let mut y = 30.0 - s.scroll;
    let label = |out: &mut Vec<W>, y: &mut f32, t: Text| {
        out.push(W { r: [10.0, *y, bw, LABEL], kind: Kind::Label(t, None) });
        *y += LABEL;
    };
    let button = |out: &mut Vec<W>, y: &mut f32, t: Text, a: Act, on: bool| {
        out.push(W { r: [10.0, *y, bw, 20.0], kind: Kind::Button(t, a, on) });
        *y += ROW;
    };
    let field = |out: &mut Vec<W>, y: &mut f32, k: &'static str| {
        out.push(W { r: [10.0, *y, bw, 20.0], kind: Kind::Field(k) });
        *y += ROW;
    };
    let pair = |out: &mut Vec<W>, y: &mut f32| {
        out.push(W { r: [10.0, *y, bw / 2.0 - 5.0, 20.0], kind: Kind::Field("level_min") });
        out.push(W { r: [10.0 + bw / 2.0 + 5.0, *y, bw / 2.0 - 5.0, 20.0], kind: Kind::Field("level_max") });
        *y += ROW;
    };
    let title = |t: Text| W { r: [0.0, 8.0, w, LABEL], kind: Kind::Title(t) };
    match page {
        Page::Edit => {
            out.push(title(lang("", vec![])));
            label(&mut out, &mut y, lit(format!("Spawned: {}   Phase: {}", d.spawned, d.phase)));
            label(&mut out, &mut y, lang(".mimic_id", vec![]));
            field(&mut out, &mut y, "mimic");
            button(&mut out, &mut y, lang(".phase_order", vec![lit(st.order.name())]), Act::Order, true);
            label(&mut out, &mut y, lang(".level_range", vec![]));
            pair(&mut out, &mut y);
            let mode = lang(if st.activated() { ".mode.activated" } else { ".mode.natural" }, vec![]);
            button(&mut out, &mut y, lang(".mode", vec![mode]), Act::Mode, true);
            match &st.style {
                Style::Activated(a) => {
                    button(&mut out, &mut y, lang(".trigger", vec![lit(a.trigger.name())]), Act::Trigger, true);
                    label(&mut out, &mut y, lang(".spawn_range", vec![]));
                    field(&mut out, &mut y, "spawn_range");
                    label(&mut out, &mut y, lang(".cancelled_range", vec![]));
                    field(&mut out, &mut y, "cancelled_range");
                    label(&mut out, &mut y, lang(".max_spawns", vec![]));
                    field(&mut out, &mut y, "max_spawns");
                }
                Style::Natural { replace, .. } => {
                    button(&mut out, &mut y, lang(".replace_spawns", vec![lit(replace.to_string())]), Act::Replace, true);
                    label(&mut out, &mut y, lang(".influence_range", vec![]));
                    field(&mut out, &mut y, "influence_range");
                }
            }
            let pool_name = if st.pool.custom() { lang(".pool.custom", vec![]) } else { pool_text(d, &st.pool.id) };
            button(&mut out, &mut y, lang(".pool", vec![pool_name]), Act::ChoosePool, true);
            button(&mut out, &mut y, lang(if st.pool.custom() { ".edit_pool" } else { ".view_pool" }, vec![]), Act::ViewPool, true);
            for (_, e) in &s.errors {
                out.push(W { r: [10.0, y, bw, LABEL], kind: Kind::Label(lang(&format!(".{e}"), vec![]), INVALID) });
                y += LABEL;
            }
            if phases_invalid(st) {
                out.push(W { r: [10.0, y, bw, LABEL], kind: Kind::Label(lang(".validation.phases", vec![]), INVALID) });
            }
            let ok = s.errors.is_empty() && !phases_invalid(st);
            out.push(W { r: [10.0, h - 30.0, bw, 20.0], kind: Kind::Button(Text::translate("cobblemon.ui.generic.save", vec![]), Act::Save, ok) });
        }
        Page::Select => {
            out.push(title(lang(".pool.select", vec![])));
            let current = &st.pool;
            let mark = |on: bool, t: Text| if on { lit("> ").append(t) } else { t };
            button(&mut out, &mut y, mark(current.custom(), lang(".pool.custom", vec![])), Act::Pick(None), true);
            for (i, p) in d.pools.iter().enumerate() {
                button(&mut out, &mut y, mark(!current.custom() && current.id == p.id, pool_text(d, &p.id)), Act::Pick(Some(i)), true);
            }
            out.push(W { r: [10.0, h - 30.0, bw, 20.0], kind: Kind::Button(lang(".pool.back", vec![]), Act::Back, true) });
        }
        Page::Pool => {
            out.push(title(lang(".pool.title", vec![])));
            let editable = st.pool.custom();
            let cols = [0.0, 0.3, 0.45, 0.6, 0.75, 0.87];
            let lw = w - 70.0;
            for (k, c) in [".pool.species", ".pool.levels", ".pool.phases", ".pool.position", ".pool.weight", ".pool.bucket"].iter().zip(cols) {
                out.push(W { r: [10.0 + lw * c, y, lw * 0.15, LABEL], kind: Kind::Label(lang(k, vec![]), Some("gray")) });
            }
            y += LABEL + 4.0;
            for (i, sp) in st.pool.spawns.iter().enumerate() {
                let hi = if sp.level.1 == i32::MAX { d.max_level } else { sp.level.1 };
                let cells = [
                    Text::translate(format!("cobblemon.species.{}.name", sp.species), vec![]),
                    lit(format!("{}-{hi}", sp.level.0)),
                    lit(sp.phases.clone().unwrap_or_else(|| "All".into())),
                    lit(sp.kind.clone()),
                    lit(sp.weight.to_string()),
                    lit(sp.bucket.chars().next().map(|c| c.to_ascii_uppercase().to_string()).unwrap_or_default()),
                ];
                for (t, c) in cells.into_iter().zip(cols) {
                    out.push(W { r: [10.0 + lw * c, y + 6.0, lw * 0.15, LABEL], kind: Kind::Label(t, None) });
                }
                if editable {
                    out.push(W { r: [w - 55.0, y, 20.0, 20.0], kind: Kind::Button(lit("E"), Act::EditSpawn(i), true) });
                    out.push(W { r: [w - 30.0, y, 20.0, 20.0], kind: Kind::Button(lit("X"), Act::RemoveSpawn(i), true) });
                }
                y += ROW;
            }
            if editable {
                button(&mut out, &mut y, lang(".pool.add_spawn", vec![]), Act::AddSpawn, true);
            }
            out.push(W { r: [10.0, h - 30.0, bw, 20.0], kind: Kind::Button(lang(".pool.back", vec![]), Act::Back, true) });
        }
        Page::Spawn(i) => {
            out.push(title(lang(".spawn", vec![])));
            let Some(sp) = st.pool.spawns.get(i) else { return out };
            label(&mut out, &mut y, lang(".spawn.species_name", vec![]));
            field(&mut out, &mut y, "species");
            button(&mut out, &mut y, lang(".spawn.position_type", vec![lit(sp.kind.clone())]), Act::Position, true);
            button(&mut out, &mut y, lang(".spawn.bucket", vec![lit(sp.bucket.clone())]), Act::Bucket, true);
            label(&mut out, &mut y, lang(".spawn.weight", vec![]));
            field(&mut out, &mut y, "weight");
            label(&mut out, &mut y, lang(".spawn.level_range", vec![]));
            pair(&mut out, &mut y);
            label(&mut out, &mut y, lang(".spawn.modifiers", vec![]));
            field(&mut out, &mut y, "modifiers");
            label(&mut out, &mut y, lang(".spawn.phases", vec![]));
            field(&mut out, &mut y, "phases");
            label(&mut out, &mut y, lang(".spawn.time_of_day", vec![]));
            let time = match sp.time.as_deref() {
                None => lang(".spawn.time_of_day.any", vec![]),
                Some(t) => {
                    let mut c = t.chars();
                    lit(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default())
                }
            };
            button(&mut out, &mut y, lang(".spawn.time_of_day.value", vec![time]), Act::Time, true);
            label(&mut out, &mut y, lang(".spawn.min_light", vec![]));
            field(&mut out, &mut y, "min_light");
            label(&mut out, &mut y, lang(".spawn.max_light", vec![]));
            field(&mut out, &mut y, "max_light");
            for (_, e) in &s.errors {
                out.push(W { r: [10.0, y, bw, LABEL], kind: Kind::Label(lang(&format!(".{e}"), vec![]), INVALID) });
                y += LABEL;
            }
            out.push(W { r: [10.0, h - 30.0, bw, 20.0], kind: Kind::Button(lang(".spawn.back", vec![]), Act::Back, s.errors.is_empty()) });
        }
    }
    out
}

/// A data pack pool's (translated) name, else its id.
fn pool_text(d: &Data, id: &str) -> Text {
    match d.pools.iter().find(|p| p.id == id) {
        Some(p) if !p.name.is_empty() => Text::translate(p.name.clone(), vec![]),
        _ => lit(id),
    }
}

/// validation.phases: the pool must have at least one phase (HabitatPool.getPhaseCount is at least 1, so only an
/// unparsable phase list trips it).
fn phases_invalid(st: &Settings) -> bool {
    st.pool.spawns.iter().any(|sp| sp.phases.as_deref().is_some_and(|p| int_ranges(p).is_empty()))
}

fn scrolls(kind: &Kind) -> bool {
    !matches!(kind, Kind::Title(_) | Kind::Button(_, Act::Save | Act::Back, _))
}

fn inside_options(y: f32, height: f32) -> bool {
    y >= 24.0 && y < height - 44.0
}

#[test]
fn clipped_options_do_not_take_footer_clicks() {
    assert!(!inside_options(23.9, 200.0));
    assert!(inside_options(24.0, 200.0));
    assert!(inside_options(155.9, 200.0));
    assert!(!inside_options(156.0, 200.0));
    assert!(!inside_options(24.0, 60.0));
    assert!(scrolls(&Kind::Button(lit("option"), Act::Mode, true)));
    assert!(!scrolls(&Kind::Button(lit("save"), Act::Save, true)));
    assert!(!scrolls(&Kind::Button(lit("back"), Act::Back, false)));
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let ws = with(|s| {
        s.size = size;
        widgets(s)
    });
    let (fields, focus) = with(|s| (s.fields.clone(), s.focus));
    // render(): the dimmed screen, then the darker header (24) and footer (44).
    // Through gui_paint so the widget sprites drawn after stay on top (DrawContext::fill lands above them).
    let (sw, sh) = (size[0] as i32, size[1] as i32);
    let fill = |y0: i32, y1: i32, color: u32| mod_api::GuiDraw::Fill { x0: 0, y0, x1: sw, y1, color };
    let _ = d.gui_paint(&[fill(0, sh, 0x64000000), fill(0, 24, 0x96000000), fill(sh - 44, sh, 0x96000000)]);
    let (top, bottom) = (24.0, size[1] - 44.0);
    for w in ws {
        let option = scrolls(&w.kind);
        if option && (bottom <= top || w.r[1] >= bottom || w.r[1] + w.r[3] <= top) {
            continue;
        }
        let clip = option && (w.r[1] < top || w.r[1] + w.r[3] > bottom);
        if clip && d.push_clip([0.0, top, size[0], bottom - top]).is_err() {
            continue;
        }
        match w.kind {
            Kind::Title(t) => {
                let tw = host.text_width(&t).map_or(0.0, |w| w as f32);
                text(d, t, (size[0] / 2.0).floor(), w.r[1], 1.0, 1.0, true, Some(tw));
            }
            Kind::Label(t, c) => text(d, t.with_style(style(false, false, c)), w.r[0], w.r[1], 1.0, 1.0, true, None),
            // Button sprite and centred label through gui_paint too (widget_button lands under the fills above).
            Kind::Button(t, _, on) => {
                let hot = (!option || inside_options(mouse[1], size[1])) && hovered(mouse, w.r);
                let sprite = if !on { "widget/button_disabled" } else if hot { "widget/button_highlighted" } else { "widget/button" };
                let [x, y, bw, bh] = w.r.map(|v| v as i32);
                let tx = x + (bw - host.text_width(&t).map_or(0, |w| w as i32)) / 2;
                let color = if on { 0xFFFFFFFF } else { 0xFFA0A0A0 };
                let _ = d.gui_paint(&[
                    mod_api::GuiDraw::Sprite { sprite: sprite.into(), x, y, w: bw, h: bh, region: None, color: 0xFFFFFFFF, blend: mod_api::client::hud_layout::Blend::Textured },
                    mod_api::GuiDraw::Text { text: t, x: tx, y: y + (bh - 8) / 2, color, shadow: true },
                ]);
            }
            // EditBox: its sprite, the text at a 4-pixel margin in E0E0E0 and the "_" caret at the end.
            Kind::Field(k) => {
                let focused = focus == Some(k);
                let sprite = if focused { "widget/text_field_highlighted" } else { "widget/text_field" };
                let [x, y, sw, sh] = w.r.map(|v| v as i32);
                let _ = d.gui_paint(&[mod_api::GuiDraw::Sprite { sprite: sprite.into(), x, y, w: sw, h: sh, region: None, color: 0xFFFFFFFF, blend: mod_api::client::hud_layout::Blend::Textured }]);
                let mut v = fields.get(k).cloned().unwrap_or_default();
                if focused {
                    v.push('_');
                }
                let _ = d.gui_paint(&[mod_api::GuiDraw::Text { text: lit(v), x: w.r[0] as i32 + 4, y: (w.r[1] + (w.r[3] - 8.0) / 2.0) as i32, color: 0xFFE0E0E0, shadow: true }]);
            }
        }
        if clip { let _ = d.pop_clip(); }
    }
}

pub fn click(mouse: [f32; 2]) -> bool {
    with(|s| {
        if s.page.is_none() {
            return false;
        }
        let ws = widgets(s);
        s.focus = None;
        for w in ws {
            if (scrolls(&w.kind) && !inside_options(mouse[1], s.size[1])) || !hovered(mouse, w.r) {
                continue;
            }
            match w.kind {
                Kind::Field(k) => s.focus = Some(k),
                Kind::Button(_, a, true) => act(s, a),
                _ => {}
            }
            break;
        }
        true
    })
}

fn next<T: Clone + PartialEq>(all: &[T], now: &T) -> T {
    let i = all.iter().position(|x| x == now).map_or(0, |i| (i + 1) % all.len());
    all[i].clone()
}

fn act(s: &mut State, a: Act) {
    let Some(page) = s.page else { return };
    let Some(d) = &mut s.data else { return };
    match a {
        Act::Order => d.settings.order = next(&Order::ALL, &d.settings.order),
        Act::Mode => {
            d.settings.style = match d.settings.style {
                Style::Activated(_) => Style::Natural { replace: false, range: 16 },
                Style::Natural { .. } => Style::Activated(Activated::default()),
            };
            enter(s, Page::Edit);
        }
        Act::Trigger => {
            if let Style::Activated(x) = &mut d.settings.style {
                x.trigger = next(&Trigger::ALL, &x.trigger);
            }
        }
        Act::Replace => {
            if let Style::Natural { replace, .. } = &mut d.settings.style {
                *replace = !*replace;
            }
        }
        Act::ChoosePool => enter(s, Page::Select),
        Act::ViewPool => enter(s, Page::Pool),
        // applyPoolSelection: None makes a new custom pool unless it already is one.
        Act::Pick(choice) => {
            match choice {
                None if !d.settings.pool.custom() => {
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis());
                    d.settings.pool = Pool { id: format!("cobblemon:custom__{stamp}"), name: "Custom".into(), spawns: vec![] };
                }
                None => {}
                Some(i) => {
                    if let Some(p) = d.pools.get(i) {
                        d.settings.pool = p.clone();
                    }
                }
            }
            enter(s, Page::Edit);
        }
        Act::Back => match page {
            Page::Spawn(_) => enter(s, Page::Pool),
            _ => enter(s, Page::Edit),
        },
        Act::EditSpawn(i) => enter(s, Page::Spawn(i)),
        Act::RemoveSpawn(i) => {
            if i < d.settings.pool.spawns.len() {
                d.settings.pool.spawns.remove(i);
            }
        }
        // The new spawn's editor opens straight away.
        Act::AddSpawn => {
            let mut sp = HabitatSpawn::new("bulbasaur");
            sp.level = (1, d.max_level);
            sp.bucket = buckets(d).first().cloned().unwrap_or_else(|| "common".into());
            d.settings.pool.spawns.push(sp);
            let i = d.settings.pool.spawns.len() - 1;
            enter(s, Page::Spawn(i));
        }
        Act::Position | Act::Bucket | Act::Time => {
            let Page::Spawn(i) = page else { return };
            let types = d.types.clone();
            let bs = buckets(d).to_vec();
            let Some(sp) = d.settings.pool.spawns.get_mut(i) else { return };
            match a {
                Act::Position => sp.kind = next(&types, &sp.kind),
                Act::Bucket => sp.bucket = next(&bs, &sp.bucket),
                _ => {
                    let mut all: Vec<Option<String>> = vec![None];
                    all.extend(TIMES.iter().map(|t| Some(t.to_string())));
                    sp.time = next(&all, &sp.time);
                }
            }
        }
        Act::Save => {
            apply(s);
            let Some(d) = &s.data else { return };
            if s.errors.is_empty() {
                s.outbox.push(json!({"pos": d.pos, "settings": d.settings.dto()}).to_string());
                s.close = true;
            }
        }
    }
}

pub fn scroll(dy: f64) {
    with(|s| s.scroll = (s.scroll - dy as f32 * 12.0).max(0.0));
}

/// Typing into the focused edit box. Keeps the inventory key from closing the screen.
pub fn key(key: &str) -> bool {
    with(|s| {
        if s.page.is_none() {
            return false;
        }
        match key {
            "key.keyboard.escape" => {
                // A sub-screen's escape returns to its parent, as their onClose does.
                match s.page {
                    Some(Page::Spawn(_)) if s.errors.is_empty() => enter(s, Page::Pool),
                    Some(Page::Select | Page::Pool) => enter(s, Page::Edit),
                    _ => return false,
                }
                true
            }
            "key.keyboard.backspace" => {
                if let Some(k) = s.focus {
                    s.fields.entry(k).or_default().pop();
                    apply(s);
                }
                true
            }
            _ => true,
        }
    })
}

pub fn char_typed(ch: char) -> bool {
    with(|s| {
        let Some(k) = s.focus.filter(|_| s.page.is_some() && !ch.is_control()) else { return false };
        let f = s.fields.entry(k).or_default();
        if f.chars().count() < 128 {
            f.push(ch);
        }
        apply(s);
        true
    })
}
