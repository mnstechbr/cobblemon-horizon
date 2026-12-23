//! Client side of the Pokédex: the synced records (ClientPokedexManager) and PokedexGUI with its widgets
//! (EntriesScrollingWidget, SearchWidget, PokemonNameWidget, PokemonInfoWidget, DescriptionWidget, SizeWidget,
//! StatsWidget, AbilitiesWidget, DropsScrollingWidget) at Cobblemon's coordinates, with the search-by-type button
//! (SearchFilter by species name, ability, move or drop).
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, Text};
use serde_json::{Map, Value};

use super::{data, entry_knowledge, form_knowledge, Entry};
use crate::battle::ui::{argb, blit, hovered, style, text, TYPES};

pub const COLORS: [&str; 7] = ["black", "blue", "green", "pink", "red", "white", "yellow"];
const MOD: &str = "cobblemon";
const W: f32 = 345.0;
const H: f32 = 207.0;
pub(super) const GREY: &str = "#606B6E";
const ROW: f32 = 27.0;
const LIST_H: f32 = 141.0;
const TAB_ICONS: [&str; 7] = ["info", "abilities", "size", "stats", "drops", "moves", "evolution_tree"];
const CATEGORIES: [&str; 4] = ["all", "owned", "seen", "unregistered"];
const STATS: [&str; 6] = ["hp", "atk", "def", "sp_atk", "sp_def", "speed"];
const SEARCH_MAX: usize = 23;
/// SearchByType, in the button's cycle order.
const SEARCH_TYPES: [&str; 4] = ["species", "abilities", "moves", "drops"];

struct Gui {
    habitat: Option<Box<dyn super::habitat::Panel>>,
    color: &'static str,
    init_species: Option<String>,
    region: usize,
    category: usize,
    search: String,
    search_type: usize,
    /// AbilitiesWidget.selectedAbilitiesIndex.
    ability: usize,
    focused: bool,
    /// Indices into the region's entries that pass the filters.
    list: Vec<usize>,
    seen: usize,
    caught: usize,
    scroll: f32,
    selected: Option<usize>,
    /// Index into the selected entry's display forms.
    form: Option<usize>,
    tab: usize,
    desc_scroll: f32,
    size: [f32; 2],
    ticks: u32,
    dirty: bool,
    /// PokemonInfoWidget's shiny, gender and variation buttons for the selected form.
    look: Option<Look>,
}

/// PokemonInfoWidget.setupButtons / updateAspects for one display form: what was seen and what is chosen.
struct Look {
    /// The selected entry and display form it was set up for.
    key: (usize, usize),
    /// getSeenShinyStates ("shiny", "normal") and the choice.
    seen_shiny: Vec<String>,
    shiny: bool,
    /// getSeenGenders without GENDERLESS, and the choice (GENDERLESS when none).
    genders: Vec<String>,
    gender: String,
    male_ratio: f32,
    /// Each variation with the aspects the species record holds (or "") and the chosen one.
    variations: Vec<(&'static super::Variation, Vec<&'static str>, usize)>,
    display_aspects: Vec<&'static str>,
    /// selectedPoseIndex into poseList (gui_poses).
    pose: usize,
}

/// possibleVariationButtonPositions, relative to the info widget.
const VARIATION_AT: [f32; 9] = [126.0, 114.0, 102.0, 90.0, 78.0, 66.0, 54.0, 42.0, 30.0];

impl Look {
    fn new(records: &Map<String, Value>, e: &Entry, pos: usize, form: usize) -> Look {
        let srec = records.get(&format!("cobblemon:{}", e.species)).unwrap_or(&Value::Null);
        let mut seen_shiny: Vec<String> = vec![];
        let mut genders: Vec<String> = vec![];
        for u in &e.forms[form].1 {
            let frec = &srec["formRecords"][u.to_lowercase()];
            for (list, key) in [(&mut seen_shiny, "seenShinyStates"), (&mut genders, "genders")] {
                for v in frec[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if !list.iter().any(|x| x == v) {
                        list.push(v.to_string());
                    }
                }
            }
        }
        genders.retain(|g| g != "GENDERLESS");
        let shiny = seen_shiny.len() == 1 && seen_shiny[0] == "shiny";
        let gender = genders.first().cloned().unwrap_or_else(|| "GENDERLESS".into());
        let sp = data().species.get(e.species);
        let male_ratio = sp.map_or(0.5, |s| s.male_ratio);
        let has = |a: &str| srec["aspects"].as_array().is_some_and(|l| l.iter().any(|x| x == a));
        let (display_aspects, vars) = super::variations(e.species);
        // getHighestKnowledgeFor == UNREGISTERED: no variation buttons
        let variations = if entry_knowledge(records, e) == 0 { vec![] } else {
            vars.iter().map(|v| (v, v.aspects.iter().copied().filter(|a| a.is_empty() || has(a)).collect(), 0)).collect()
        };
        Look { key: (pos, form), seen_shiny, shiny, genders, gender, male_ratio, variations, display_aspects, pose: 0 }
    }

    fn shiny_visible(&self) -> bool {
        self.shiny || self.seen_shiny.len() > 1
    }

    /// The buttons' places (x relative to the info widget): shiny, gender, then each variation.
    fn places(&self) -> (Option<f32>, Option<f32>, Vec<f32>) {
        let shiny = self.shiny_visible().then_some(126.0);
        let gender = (!self.genders.is_empty()).then_some(if shiny.is_some() { 114.0 } else { 126.0 });
        let start = shiny.is_some() as usize + gender.is_some() as usize;
        let vars = (0..self.variations.len()).filter_map(|i| VARIATION_AT.get(i + start).copied()).collect();
        (shiny, gender, vars)
    }

    /// updateAspects: shiny, the gender, the form's aspects, each variation's choice and the entry's displayAspects.
    fn aspects(&self, form: &[&str]) -> Vec<String> {
        let mut a = vec![];
        if self.shiny {
            a.push("shiny".to_string());
        }
        match self.gender.as_str() {
            "FEMALE" => a.push("female".into()),
            "MALE" => a.push("male".into()),
            _ => {}
        }
        a.extend(form.iter().map(|x| x.to_string()));
        for (_, possible, i) in &self.variations {
            if let Some(x) = possible.get(*i).filter(|x| !x.is_empty()) {
                a.push(x.to_string());
            }
        }
        a.extend(self.display_aspects.iter().map(|x| x.to_string()));
        a
    }
}

/// The Look for the selected display form, set up again when the selection or form changed.
fn look_for(c: &mut Client) {
    let Some(g) = &mut c.gui else { return };
    let (Some(p), Some(f)) = (g.selected, g.form) else {
        g.look = None;
        return;
    };
    if g.look.as_ref().is_some_and(|l| l.key == (p, f)) {
        return;
    }
    g.look = Some(Look::new(&c.records, &entries(g)[g.list[p]], p, f));
}

#[derive(Default)]
struct Client {
    records: Map<String, Value>,
    /// The player's learned TMs (ClientTMMoveData.learnedTMs).
    tms: Vec<String>,
    gui: Option<Gui>,
    tracker: Option<Box<dyn super::habitat::Panel>>,
    /// The held finder's overlay.
    overlay: Option<Box<dyn super::habitat::Panel>>,
    close_device: bool,
    device: bool,
}

static C: Mutex<Option<Client>> = Mutex::new(None);

/// Never carry local discoveries, open panels or scan targets across worlds.
pub(crate) fn disconnect() {
    *C.lock().unwrap() = None;
}


fn with<R>(f: impl FnOnce(&mut Client) -> R) -> R {
    f(C.lock().unwrap().get_or_insert_default())
}

pub struct SyncHandler;

/// Unknown while the records are busy or not synced: treated as met, so nothing flickers.
pub fn encountered(species: &str) -> bool {
    C.try_lock().ok().and_then(|c| c.as_ref().map(|c| super::species_knowledge(&c.records, species) > 0)).unwrap_or(true)
}

/// Only the viewing client's Pokédex determines the badge. Rendering can
/// re-enter while the GUI owns the records, so skip the badge on contention.
pub(crate) fn catch_indicator(species: &str, aspects: &[String], size: f32, name: Text, icon: bool)
    -> Option<(Text, Option<Text>)> {
    let c = crate::config::get();
    let state = C.try_lock().ok()?;
    let records = &state.as_ref()?.records;
    let form = data().species.get(species)?.form(aspects);
    let rank = if c.indicatorForms {
        form_knowledge(records, species, &[form.name])
    } else {
        super::species_knowledge(records, species)
    };
    drop(state);
    (crate::essentials_api::hooks()?.badge)(rank, aspects, size, name, icon, &c)
}

impl IPayloadHandler for SyncHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(v) = serde_json::from_slice::<Value>(&payload.0) else { return Ok(()) };
        if let Some(report) = v.get("habitat") {
            with(|c| {
                let request = v["request"].as_u64();
                if let Some(panel) = c.gui.as_mut().and_then(|g| g.habitat.as_mut()) {
                    panel.receive(request, report);
                    if panel.radar_panel() {
                        if let Some(track) = &mut c.tracker {
                            track.mirror_scan(panel.as_ref(), request, report);
                        }
                        if let Some(over) = &mut c.overlay {
                            over.mirror_scan(panel.as_ref(), request, report);
                        }
                        return;
                    }
                }
                if let Some(track) = &mut c.tracker {
                    track.receive(request, report);
                    if let Some(over) = &mut c.overlay {
                        over.mirror_scan(track.as_ref(), request, report);
                    }
                } else if let Some(over) = &mut c.overlay {
                    over.receive(request, report);
                }
            });
            return Ok(());
        }
        super::scan::receive(&v);
        if let Some(tms) = v["tms"].as_array() {
            let tms = tms.iter().filter_map(|t| t.as_str().map(String::from)).collect();
            with(|c| c.tms = tms);
        }
        let Some(records) = v["records"].as_object() else { return Ok(()) };
        super::tabs::invalidate();
        let cfg = crate::config::get();
        let notifications = with(|c| {
            let full = v["full"] == true;
            let notices = if let Some(api) = crate::essentials_api::hooks().filter(|_| cfg.catchIndicator) {
                (api.sync)(&mut c.records, records, full, cfg.indicatorNotify)
            } else {
                if full { c.records.clone_from(records); }
                else { c.records.extend(records.clone()); }
                Vec::new()
            };
            if let Some(g) = &mut c.gui {
                g.dirty = true;
            }
            notices
        });
        for (species, form) in notifications {
            if let Some(api) = crate::essentials_api::hooks() {
                (api.notify)(&species, &form);
            }
        }
        Ok(())
    }
}

pub fn is_open() -> bool {
    with(|c| c.gui.is_some())
}

/// PokedexGUI.open(pokedex, type, species).
pub fn open(host: &mut dyn ClientHost, color: &'static str, species: Option<String>) {
    with(|c| { c.device = false; c.close_device = false; c.gui = Some(Gui {
        habitat: None, color, init_species: species, region: 0, category: 0, search: String::new(), search_type: 0, ability: 0,
        focused: false, list: vec![],
        seen: 0, caught: 0, scroll: 0.0, selected: None, form: None, tab: 0, desc_scroll: 0.0,
        size: [0.0; 2], ticks: 0, dirty: true, look: None,
    }); });
    super::tabs::reset();
    host.mod_screen_open(MOD);
}

pub fn client_tick(host: &mut dyn ClientHost) {
    super::scan::client_tick(host);
    if with(|c| std::mem::take(&mut c.close_device)) {
        with(|c| c.gui = None);
        if host.mod_screen() == Some(MOD) {host.mod_screen_close(MOD);}
    }
    let overlay = super::habitat::overlay(host);
    let pending = with(|c| {
        if !overlay { c.overlay = None; } else if c.overlay.is_none() { c.overlay = super::habitat::panel("radar", "red"); }
        if c.tracker.as_ref().is_some_and(|t| !t.active()) {c.tracker=None;}
        if let Some(panel)=c.gui.as_mut().and_then(|g|g.habitat.as_mut()) {
            if let Some(request)=panel.pending(){return Some(request)}
            if panel.radar_panel(){return None}
        }
        match &mut c.tracker { Some(track) => track.pending(), None => c.overlay.as_mut()?.pending() }
    });
    if let Some(payload) = pending {
        let _ = host.send_payload_to_server(&mod_api::PayloadId(super::scan::SCAN.into()), PayloadBytes(payload));
    }
    with(|c| {
        let Some(g) = &mut c.gui else { return };
        g.ticks += 1;
        if g.ticks > 2 && host.mod_screen() != Some(MOD) {
            c.gui = None;
        }
    });
}

fn color_of(item: &str) -> Option<&'static str> {
    let c = item.strip_prefix("cobblemon:pokedex_")?;
    COLORS.iter().copied().find(|x| *x == c)
}

/// PokedexItem.use: remember the type and let the use start (scan.rs takes it from there: a short click opens the
/// GUI, a held one opens the scanner). Never takes the click.
pub fn use_item(host: &mut dyn ClientHost, item: &str) -> bool {
    if let Some((mode,color))=super::habitat::variant(item) {
        if !super::habitat::enabled() || crate::battle::ui::battle_active(){return false;}
        open(host,color,None);
        with(|c| {
            c.device=true;
            if let Some(g)=&mut c.gui {g.habitat=super::habitat::panel(mode, color);}
        });
        return true;
    }
    if let Some(color) = color_of(item) {
        if !crate::battle::ui::battle_active() {
            super::scan::arm(color);
        }
    }
    false
}

/// A Pokémon right-clicked with a Pokédex: kept for the short click's entry.
pub fn entity_interact(_: &mut dyn ClientHost, kind: &str, item: Option<&str>) {
    if item.and_then(color_of).is_some() {
        if let Some(species) = kind.strip_prefix("cobblemon:").filter(|s| data().species.contains_key(s)) {
            super::scan::clicked(species);
        }
    }
}

// ---- layout ----------------------------------------------------------------------------------------------------

fn origin([w, h]: [f32; 2]) -> (f32, f32) {
    (((w - W) / 2.0).floor(), ((h - H) / 2.0).floor())
}

fn entries(g: &Gui) -> &'static [Entry] {
    &data().dexes[g.region].1
}

fn max_position(g: &Gui) -> f32 {
    g.list.len().div_ceil(5) as f32 * ROW + 4.0
}

fn max_scroll(g: &Gui) -> f32 {
    (max_position(g) - LIST_H).max(0.0)
}

fn slot_rect(g: &Gui, x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + 26.0 + 27.0 * (i % 5) as f32, y + 39.0 - g.scroll + (i / 5) as f32 * ROW + 3.0, 25.0, 25.0]
}

fn tab_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + W / 2.0 + 18.5 + i as f32 * ((W / 2.0 - 37.0) / 7.0), y + 181.5, 8.0, 8.0]
}

fn name(host: &dyn ClientHost, species: &str) -> String {
    host.translate(&format!("cobblemon.species.{species}.name")).unwrap_or_else(|| species.to_string())
}

/// SearchFilter.test past the empty search: species name, or (owned only) an ability or a discovered move name, or
/// (seen) a drop.
fn search_hit(host: &dyn ClientHost, records: &Map<String, Value>, tms: &[String], search_type: usize, e: &'static Entry, k: u8, query: &str) -> bool {
    let species = e.species;
    let has = |key: String| host.translate(&key).unwrap_or(key).to_lowercase().contains(query);
    let Some(sp) = data().species.get(species) else { return false };
    match search_type {
        1 => k == 2 && sp.forms.iter().flat_map(|f| &f.abilities).any(|a| has(format!("cobblemon.ability.{a}"))),
        2 => k == 2 && super::tabs::move_search_hit(host, records, tms, e, query),
        3 => k >= 1 && sp.forms.iter().flat_map(|f| &f.drops).any(|d| item_name_hit(host, d.item, query)),
        _ => k > 0 && name(host, species).to_lowercase().contains(query),
    }
}

/// An item's display name contains `query` (the item key, or the block key for block items).
fn item_name_hit(host: &dyn ClientHost, item: &str, query: &str) -> bool {
    let (ns, path) = item.split_once(':').unwrap_or(("minecraft", item));
    ["item", "block"].iter().filter_map(|k| host.translate(&format!("{k}.{ns}.{path}"))).any(|n| n.to_lowercase().contains(query))
}

/// updateFilters: the region's entries through PokedexCategoryFilter and SearchFilter, then the counts.
fn refilter(host: &dyn ClientHost, c: &mut Client) {
    let Some(g) = &mut c.gui else { return };
    let records = &c.records;
    let all = &data().dexes[g.region].1;
    let query = g.search.to_lowercase();
    let mut keep = vec![];
    let (mut seen, mut caught) = (0, 0);
    for (i, e) in all.iter().enumerate() {
        let k = entry_knowledge(records, e);
        seen += (k >= 1) as usize;
        caught += (k == 2) as usize;
        let category = match g.category { 1 => k == 2, 2 => k >= 1, 3 => k == 0, _ => true };
        let search = query.is_empty() || search_hit(host, records, &c.tms, g.search_type, e, k, query.trim());
        if category && search {
            keep.push(i);
        }
    }
    g.list = keep;
    g.seen = seen;
    g.caught = caught;
    g.scroll = g.scroll.min(max_scroll(g));
    g.dirty = false;
}

/// setSelectedEntry: the entry and its first encountered form.
fn select(c: &mut Client, pos: usize) {
    let Some(g) = &mut c.gui else { return };
    g.selected = Some(pos);
    let e = &entries(g)[g.list[pos]];
    g.form = e.forms.iter().position(|f| form_knowledge(&c.records, e.species, &f.1) >= 1);
    g.desc_scroll = 0.0;
    g.ability = 0;
}

/// updateFilters' tail: the first entry (or the opening species, scrolled to) selected.
fn reset_selection(host: &dyn ClientHost, c: &mut Client, init: bool) {
    refilter(host, c);
    let Some(g) = &mut c.gui else { return };
    g.selected = None;
    if g.list.is_empty() {
        return;
    }
    let mut pos = 0;
    if init {
        if let Some(sp) = g.init_species.take() {
            let all = entries(g);
            pos = g.list.iter().position(|&i| all[i].species == sp).unwrap_or(0);
            g.scroll = pos as f32 / g.list.len() as f32 * max_scroll(g);
        }
    }
    select(c, pos);
}

// ---- drawing ---------------------------------------------------------------------------------------------------

pub(super) fn big(t: Text) -> Text {
    t.with_style(style(true, true, None))
}

pub(super) fn tr(k: &str) -> Text {
    Text::translate(k, vec![])
}

fn num4(n: u32) -> String {
    format!("{n:04}")
}

fn type_icon(d: &mut dyn DrawContext, t: &str, x: f32, y: f32) {
    let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0);
    blit(d, "types", [36.0 * i as f32, 0.0, 36.0, 36.0], [x, y, 18.0, 18.0], 0xFFFFFFFF);
}

pub(super) fn dex_tex(d: &mut dyn DrawContext, tex: &str, src: [f32; 4], dst: [f32; 4]) {
    blit(d, &format!("pokedex/{tex}"), src, dst, 0xFFFFFFFF);
}

/// A texture drawn whole at half size (blitk with scale = 0.5).
pub(super) fn half(d: &mut dyn DrawContext, tex: &str, tw: f32, th: f32, x: f32, y: f32) {
    dex_tex(d, tex, [0.0, 0.0, tw, th], [x, y, tw / 2.0, th / 2.0]);
}

/// PokemonSlotWidget's model: from the 25 px slot's top middle 1 down at 2.5 * 4.5, still, cut off at `clip`.
pub(crate) fn slot_model(d: &mut dyn DrawContext, species: &str, aspects: &[&str], x: f32, y: f32, clip: [f32; 4]) {
    let aspects: Vec<String> = aspects.iter().map(|a| a.to_string()).collect();
    let place = crate::render::GuiPlace { clip, at: [x + 12.5, y + 1.0], frame: crate::party::client::slot_frame(2.5 * 4.5), animate: false };
    crate::render::gui_pokemon(d, species, &aspects, 0xFFFFFF, place);
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let dirty = with(|c| {
        let g = c.gui.as_mut()?;
        let first = g.size == [0.0; 2];
        g.size = size;
        Some((first, g.dirty))
    });
    if with(|c| { let records = &c.records; c.gui.as_mut().and_then(|g| g.habitat.as_mut()).is_some_and(|panel| { panel.draw(host, d, records); true }) }) {
        return;
    }
    match dirty {
        None => return,
        Some((true, _)) => with(|c| reset_selection(host, c, true)),
        Some((false, true)) => with(|c| refilter(host, c)),
        _ => {}
    }
    with(|c| {
        look_for(c);
        render(host, d, c, mouse)
    });
    if super::habitat::enabled() && size[1] >= H + 24.0 {
        text(d, tr("cobblemon.explorer.hint"), (size[0]-W)*0.5+15.0, (size[1]+H)*0.5+2.0, 1.0, 1.0, true, None);
    }
    flush_tooltip(host, d);
}

static TIP: Mutex<Option<(Vec<Text>, f32, f32)>> = Mutex::new(None);

/// renderTooltip (PokedexTooltip.kt) at the mouse, `offset_y` below it; queued and drawn over the whole screen,
/// as Cobblemon draws it at z 1000.
pub(super) fn tooltip(lines: Vec<Text>, mouse: [f32; 2], offset_y: f32) {
    *TIP.lock().unwrap() = Some((lines, mouse[0].trunc(), mouse[1].trunc() + offset_y));
}

/// Lines in DEFAULT_LARGE wrapped at 160, 11 px slices of tooltip_edge / tooltip_background (caps 1:1, the fill
/// row stretched), centred text if it is one line. The scissored blur behind it is not drawn (see port-gaps).
fn flush_tooltip(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    let Some((lines, x, top)) = TIP.lock().unwrap().take() else { return };
    let mut font = mod_api::text::TextStyle::default();
    font.font = Some("minecraft:uniform".into());
    let large = |t: Text| Text::literal("").with_style(font.clone()).append(t);
    let width = |t: &Text| host.text_width(t).unwrap_or(0);
    let mut out = Vec::new();
    for l in lines.into_iter().map(large) {
        match host.text_split(&l, 160) {
            Ok(split) if width(&l) > 160 => out.extend(split.into_iter().map(large)),
            _ => out.push(l),
        }
    }
    let Some(tw) = out.iter().map(width).max() else { return };
    let (w, total) = (tw + 6, 11.0 * out.len() as f32);
    let left = x - (w / 2) as f32;
    for (tex, ex, ew) in [("tooltip_edge", left - 1.0, 1.0), ("tooltip_background", left, w as f32), ("tooltip_edge", x + (w / 2) as f32, 1.0)] {
        for (v, y, h) in [(0.0, top, 1.0), (1.0, top + 1.0, total - 2.0), (10.0, top + total - 1.0, 1.0)] {
            dex_tex(d, tex, [0.0, v, 1.0, 1.0], [ex, y, ew, h]);
        }
    }
    let centered = out.len() == 1;
    for (i, l) in out.into_iter().enumerate() {
        let lw = width(&l) as f32;
        let y = top + 1.0 + 11.0 * i as f32;
        if centered { text(d, l, x, y, 1.0, 1.0, true, Some(lw)) } else { text(d, l, left + 3.0, y, 1.0, 1.0, true, None) }
    }
}

fn render(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Client, mouse: [f32; 2]) {
    let Some(g) = &c.gui else { return };
    let (x, y) = origin(g.size);
    let records = &c.records;
    dex_tex(d, &format!("pokedex_base_{}", g.color), [0.0, 0.0, W, H], [x, y, W, H]);
    dex_tex(d, "pokedex_screen", [0.0, 0.0, W, H], [x, y, W, H]);

    // Header: region, seen and caught counts.
    half(d, "globe_icon", 14.0, 14.0, x + 26.0, y + 15.0);
    let region = data().dexes[g.region].0;
    text(d, big(tr(&format!("cobblemon.ui.pokedex.region.{region}"))), x + 36.0, y + 14.0, 1.0, 1.0, true, None);
    dex_tex(d, "caught_seen_icon", [0.0, 0.0, 14.0, 14.0], [x + 252.0, y + 15.0, 7.0, 7.0]);
    dex_tex(d, "caught_seen_icon", [0.0, 14.0, 14.0, 14.0], [x + 290.0, y + 15.0, 7.0, 7.0]);
    text(d, big(Text::literal(num4(g.seen as u32))), x + 262.0, y + 14.0, 1.0, 1.0, true, None);
    text(d, big(Text::literal(num4(g.caught as u32))), x + 300.0, y + 14.0, 1.0, 1.0, true, None);

    let selected = g.selected.map(|p| &entries(g)[g.list[p]]);
    let knowledge = selected.map_or(0, |e| entry_knowledge(records, e));
    let form = selected.zip(g.form).map(|(e, f)| &e.forms[f]);
    let form_k = selected.zip(form).map_or(0, |(e, f)| form_knowledge(records, e.species, &f.1));
    let species = selected.and_then(|e| data().species.get(e.species));
    let form_data = species.map(|s| form.and_then(|f| s.form_named(f.0)).unwrap_or(&s.forms[0]));

    // getSufficientlyKnownForms: drops and moves need the form encountered, the other tabs caught.
    let can_display = if matches!(g.tab, 4 | 5) { form_k >= 1 } else { form_k == 2 };
    let tab = if can_display { g.tab } else { 0 };
    let expanded = tab == 6 && super::tabs::expanded();
    let ctx = selected.zip(g.form).map(|(e, f)| super::tabs::Ctx { records, tms: &c.tms, entry: e, form: f, origin: (x, y) });

    // PokemonInfoWidget, its viewport suppressed on the moves tab and hidden under the expanded evolution tree.
    let (px, py) = (x + 180.0, y + 28.0);
    let overlay = if expanded { "pokedex_screen_info_overlay_expanded" } else { "pokedex_screen_info_overlay" };
    dex_tex(d, overlay, [0.0, 0.0, 139.0, 163.0], [px, py, 139.0, 163.0]);
    if tab != 5 && !expanded {
    dex_tex(d, "pokedex_screen_info_viewport", [0.0, 0.0, 139.0, 70.0], [px, py + 24.0, 139.0, 70.0]);
    // a frame every 3 ticks, 16 frames
    let ball = (g.ticks / 3 % 16) as f32;
    dex_tex(d, "pokedex_screen_poke_ball", [0.0, ball * 109.0 + 20.0, 109.0, 68.0], [px + 15.0, py + 25.0, 109.0, 68.0]);
    dex_tex(d, "platform_base", [0.0, 0.0, 113.0, 24.0], [px + 13.0, py + 69.0, 113.0, 24.0]);
    let primary = form_data.and_then(|f| f.types.first().copied());
    if let (Some(t), 2) = (primary, knowledge) {
        dex_tex(d, &format!("platform_base_{t}"), [0.0, 0.0, 113.0, 27.0], [px + 13.0, py + 66.0, 113.0, 27.0]);
    }
    half(d, "platform_shadow", 90.0, 20.0, px + 47.0, py + 76.5);
    if let (Some(e), Some(f), true) = (selected, form_data, form_k > 0) {
        let aspects = g.look.as_ref().map_or_else(|| f.aspects.iter().map(|a| a.to_string()).collect(), |l| l.aspects(&f.aspects));
        // from (69.5, 25 - 12) at 2 * 20, turned (13, 30, 0), the pokedex transform, in the chosen pose
        let poses = crate::render::gui_poses(e.species, &aspects);
        let pose = poses[g.look.as_ref().map_or(0, |l| l.pose) % poses.len()];
        let frame = crate::render::GuiFrame::Profile { scale: 40.0, rot: [13.0, 30.0, 0.0], kind: crate::render::ProfileKind::Pokedex, pose };
        let place = crate::render::GuiPlace { clip: [px + 1.0, py + 25.0, px + 138.0, py + 93.0], at: [px + 69.5, py + 13.0], frame, animate: true };
        crate::render::gui_pokemon(d, e.species, &aspects, 0xFFFFFF, place);
    } else {
        dex_tex(d, "platform_unknown", [0.0, 0.0, 390.0, 444.0], [px + 50.5, py + 39.0, 39.0, 45.0]);
    }
    let double = form_data.is_some_and(|f| f.types.len() > 1) && knowledge == 2;
    dex_tex(d, if double { "type_bar_double" } else { "type_bar" }, [0.0, 0.0, 139.0, 25.0], [px, py + 14.0, 139.0, 25.0]);
    if let (Some(f), 2) = (form_data, knowledge) {
        if let Some(t) = f.types.get(1) {
            type_icon(d, t, px + 3.0 + 15.0, py + 17.0);
        }
        if let Some(t) = f.types.first() {
            type_icon(d, t, px + 3.0, py + 17.0);
        }
    }
    // the shiny, gender and variation buttons (ScaledButton, 20 px textures at half size, hovered: the lower half)
    if let (Some(l), true) = (g.look.as_ref(), form_k > 0) {
        let (shiny_x, gender_x, var_x) = l.places();
        let button = |d: &mut dyn DrawContext, tex: &str, bx: f32| {
            let r = [px + bx, py + 27.0, 10.0, 10.0];
            blit(d, tex, [0.0, if hovered(mouse, r) { 20.0 } else { 0.0 }, 20.0, 20.0], r, 0xFFFFFFFF);
        };
        if let Some(bx) = gender_x {
            button(d, if l.gender == "FEMALE" { "pokedex/button_female" } else { "pokedex/button_male" }, bx);
        }
        if let Some(bx) = shiny_x {
            button(d, if l.shiny { "pokedex/button_shiny" } else { "pokedex/button_none" }, bx);
        }
        for ((v, _, _), bx) in l.variations.iter().zip(&var_x) {
            button(d, &v.icon, *bx);
        }
        // the cry and animation buttons: 44 x 20 bases and 12 px arrows (ScaledButton) at half size
        half(d, "button_sound", 44.0, 20.0, px + 114.0, py + 81.0);
        half(d, "button_animation", 44.0, 20.0, px + 3.0, py + 81.0);
        for (tex, ax) in [("button_sound_arrow", 115.0), ("button_animation_arrow_left", 3.5), ("button_animation_arrow_right", 18.5)] {
            let r = [px + ax, py + 83.0, 6.0, 6.0];
            dex_tex(d, tex, [0.0, if hovered(mouse, r) { 12.0 } else { 0.0 }, 12.0, 12.0], r);
        }
        for ((v, _, _), bx) in l.variations.iter().zip(&var_x) {
            if hovered(mouse, [px + bx, py + 27.0, 10.0, 10.0]) {
                tooltip(vec![Text::translate(v.name, vec![]).with_style(style(true, false, None))], mouse, 10.0);
            }
        }
    }
    if let (Some(e), Some(sp)) = (selected, species) {
        let known = e.forms.iter().filter(|f| form_knowledge(records, e.species, &f.1) > 0).count();
        let label = if !sp.implemented {
            Some(tr("cobblemon.ui.pokedex.info.unimplemented"))
        } else {
            form.filter(|_| known > 1).map(|f| {
                let suffix = if f.0 == "Normal" { String::new() } else { format!("-{}", f.0.to_lowercase().replace('-', "")) };
                tr(&format!("cobblemon.ui.pokedex.info.form.{}{suffix}", e.species))
            })
        };
        if let Some(t) = label {
            let w = host.text_width(&t).unwrap_or(0) as f32;
            text(d, t, px + 136.0 - w * 0.5, py + 15.0, 0.5, 1.0, true, None);
        }
        // Form arrows when more than one form is known.
        if known > 1 {
            for (tex, ax) in [("forms_arrow_left", px + 18.0), ("forms_arrow_right", px + 116.0)] {
                let r = [ax, py + 55.5, 5.0, 8.0];
                dex_tex(d, tex, [0.0, if hovered(mouse, r) { 16.0 } else { 0.0 }, 10.0, 16.0], r);
            }
        }
    }
    }

    // PokemonNameWidget.
    if let (Some(e), Some(sp)) = (selected, species) {
        text(d, big(Text::literal(num4(sp.dex))), px + 3.0, py + 1.0, 1.0, 1.0, true, None);
        if knowledge > 0 {
            let n = Text::literal(name(host, e.species)).with_style(style(true, true, Some(GREY)));
            text(d, n, px + 26.0, py + 1.0, 1.0, 1.0, false, None);
        }
        if knowledge == 2 {
            half(d, "caught_icon", 14.0, 14.0, px + 129.0, py + 2.0);
        }
    }

    // Tab element.
    let (tx, ty) = (x + 180.0, y + 135.0);
    match (tab, can_display, selected, form_data) {
        (0, true, _, Some(f)) => description(host, d, g, f.desc.as_slice(), tx, ty),
        (2, true, Some(e), Some(f)) => size_tab(d, e.species, f, tx, ty),
        (3, true, _, Some(f)) => stats_tab(d, f.stats, tx, ty),
        (1, true, _, Some(f)) if !f.abilities.is_empty() => {
            let a = f.abilities[g.ability.min(f.abilities.len() - 1)];
            let title = Text::translate("cobblemon.ui.pokedex.info.ability", vec![tr(&format!("cobblemon.ability.{a}"))]);
            scroll_text(host, d, g, big(title), &[&format!("cobblemon.ability.{a}.desc")], tx, ty);
            if f.abilities.len() > 1 {
                for (tex, r) in [("info_arrow_left", ability_arrow(tx, ty, false)), ("info_arrow_right", ability_arrow(tx, ty, true))] {
                    dex_tex(d, tex, [0.0, if hovered(mouse, r) { 10.0 } else { 0.0 }, 7.0, 10.0], r);
                }
            }
        }
        (4, true, _, Some(f)) => drops_tab(host, d, g, &f.drops, tx + 9.0, ty),
        (5, true, ..) => {
            if let Some(cx) = &ctx {
                super::tabs::moves(host, d, cx, mouse);
            }
        }
        (6, true, ..) => {
            if let Some(cx) = &ctx {
                super::tabs::tree(host, d, cx, mouse);
            }
        }
        (0, false, ..) => {
            text(d, big(tr("cobblemon.ui.pokedex.info.entry")), tx + 9.0, ty - 10.0, 1.0, 1.0, true, None);
            dex_tex(d, "pokedex_slot_unknown", [0.0, 0.0, 8.0, 10.0], [tx + 65.5, ty + 16.0, 8.0, 10.0]);
        }
        _ => {}
    }

    // Search.
    let (sx, sy) = (x + 26.0, y + 28.0);
    dex_tex(d, "pokedex_screen_bar_search", [0.0, 0.0, 139.0, 11.0], [sx, sy, 139.0, 11.0]);
    half(d, "search_icon", 14.0, 14.0, sx + 3.0, sy + 2.0);
    let blink = g.focused && g.ticks / 6 % 2 == 0;
    let shown = if g.search.is_empty() && !g.focused {
        tr("cobblemon.ui.pokedex.search")
    } else {
        Text::literal(format!("{}{}", g.search, if blink { "_" } else { "" }))
    };
    text(d, big(shown), sx + 13.0, sy + 1.0, 1.0, 1.0, true, None);
    let st = search_type_rect(x, y);
    dex_tex(d, &format!("tab_{}", SEARCH_TYPES[g.search_type]), [0.0, if hovered(mouse, st) { 16.0 } else { 0.0 }, 16.0, 16.0], st);

    // Region arrows.
    for (tex, ay) in [("arrow_up", y + 14.5), ("arrow_down", y + 19.5)] {
        let r = [x + 95.0, ay, 4.0, 3.0];
        dex_tex(d, tex, [0.0, if hovered(mouse, r) { 6.0 } else { 0.0 }, 8.0, 6.0], r);
    }

    // Entries.
    let all = entries(g);
    let _ = d.push_clip([x + 26.0, y + 39.0, 139.0, LIST_H]);
    for (i, &ei) in g.list.iter().enumerate() {
        let r = slot_rect(g, x, y, i);
        if r[1] + 25.0 < y + 39.0 || r[1] > y + 39.0 + LIST_H {
            continue;
        }
        let e = &all[ei];
        let k = entry_knowledge(records, e);
        let sp = data().species.get(e.species);
        dex_tex(d, "pokedex_slot", [0.0, 0.0, 25.0, 25.0], r);
        if hovered(mouse, r) || g.selected == Some(i) {
            dex_tex(d, "slot_select", [0.0, if hovered(mouse, r) { 25.0 } else { 0.0 }, 25.0, 25.0], r);
        }
        if k > 0 {
            // Kotlin scissors each slot (x + 1, y + 1 to x + 24, y + 23), inside the list
            let (top, bottom) = ((r[1] + 1.0).max(y + 39.0), (r[1] + 23.0).min(y + 39.0 + LIST_H));
            // EntriesScrollingWidget: the first known form's aspects
            let shown = e.forms.iter().find(|f| form_knowledge(records, e.species, &f.1) >= 1).or(e.forms.first());
            let asp: Vec<&str> = shown.map_or(vec![], |f| f.1.clone());
            slot_model(d, e.species, &asp, r[0], r[1], [r[0] + 1.0, top, r[0] + 24.0, bottom]);
        } else {
            dex_tex(d, "pokedex_slot_unknown", [0.0, 0.0, 8.0, 10.0], [r[0] + 8.5, r[1] + 9.0, 8.0, 10.0]);
            if sp.is_some_and(|s| !s.implemented) {
                half(d, "pokedex_slot_unimplemented", 7.0, 7.0, r[0] + 14.0, r[1] + 15.5);
            }
        }
        text(d, Text::literal(num4(sp.map_or(0, |s| s.dex))), r[0] + 1.5, r[1] + 2.5, 0.5, 1.0, true, None);
        if k == 2 {
            half(d, "caught_icon_small", 11.0, 11.0, r[0] + 18.0, r[1] + 1.5);
        }
    }
    let _ = d.pop_clip();
    let max = max_scroll(g);
    if max > 0.0 {
        let track = LIST_H - 6.0;
        dex_tex(d, "scrollbar_track", [0.0, 0.0, 8.0, 8.0], [x + 162.0, y + 42.0, 3.0, track]);
        let h = (track * track / max_position(g)).clamp(32.0, track - 8.0);
        let top = g.scroll * (track - h) / max + y + 42.0;
        dex_tex(d, "scrollbar_slide", [0.0, 0.0, 8.0, 8.0], [x + 162.0, top, 3.0, h]);
    }

    // Category bar.
    dex_tex(d, "pokedex_screen_bar_category", [0.0, 0.0, 139.0, 11.0], [x + 26.0, y + 180.0, 139.0, 11.0]);
    half(d, "category_icon", 14.0, 14.0, x + 29.0, y + 182.0);
    text(d, big(tr(&format!("cobblemon.ui.pokedex.filter.{}", CATEGORIES[g.category]))), x + 39.0, y + 181.0, 1.0, 1.0, true, None);
    for (tex, ay) in [("arrow_up", y + 181.5), ("arrow_down", y + 186.5)] {
        let r = [x + 157.0, ay, 4.0, 3.0];
        dex_tex(d, tex, [0.0, if hovered(mouse, r) { 6.0 } else { 0.0 }, 8.0, 6.0], r);
    }

    // Tabs.
    for (i, icon) in TAB_ICONS.iter().enumerate() {
        let r = tab_rect(x, y, i);
        let active = can_display && i == g.tab;
        dex_tex(d, &format!("tab_{icon}"), [0.0, if active || hovered(mouse, r) { 16.0 } else { 0.0 }, 16.0, 16.0], r);
        if active && can_display {
            dex_tex(d, "select_arrow", [0.0, 0.0, 12.0, 6.0], [r[0] + 1.0, y + 177.0, 6.0, 3.0]);
        }
    }
    // Search type tooltip.
    if hovered(mouse, search_type_rect(x, y)) {
        let kind = tr(&format!("cobblemon.ui.pokedex.search.type.{}", SEARCH_TYPES[g.search_type]));
        tooltip(vec![Text::translate("cobblemon.ui.pokedex.search.search_by", vec![kind]).with_style(style(true, false, None))], mouse, -14.0);
    }
}

/// The 133x2 scroll border strips of info_scroll_border (top v0, bottom v4).
fn borders(d: &mut dyn DrawContext, x: f32, y: f32, width: f32, top: bool) {
    if top {
        dex_tex(d, "info_scroll_border", [0.0, 0.0, 1.0, 4.0], [x + 1.0, y, width, 2.0]);
    }
    dex_tex(d, "info_scroll_border", [0.0, 4.0, 1.0, 4.0], [x + 1.0, y + 40.0, width, 2.0]);
}

/// DescriptionWidget (an InfoTextScrollWidget).
fn description(host: &dyn ClientHost, d: &mut dyn DrawContext, g: &Gui, desc: &[&str], x: f32, y: f32) {
    scroll_text(host, d, g, big(tr("cobblemon.ui.pokedex.info.entry")), desc, x, y);
}

/// The title-less ability arrows of AbilitiesWidget (ScaledButtons 7x10 at half scale).
fn ability_arrow(x: f32, y: f32, right: bool) -> [f32; 4] {
    [x + if right { 133.0 } else { 2.5 }, y - 8.0, 3.5, 5.0]
}

fn search_type_rect(x: f32, y: f32) -> [f32; 4] {
    [x + 154.5, y + 29.5, 8.0, 8.0]
}

/// DropsScrollingWidget: one 10-pixel row per item drop, icon, "name amount" and the chance.
fn drops_tab(host: &dyn ClientHost, d: &mut dyn DrawContext, g: &Gui, drops: &[super::Drop], x: f32, y: f32) {
    text(d, big(tr("cobblemon.ui.pokedex.info.drops")), x, y - 10.0, 1.0, 1.0, true, None);
    let grey = |t: Text| t.with_style(style(false, false, Some(GREY)));
    if drops.is_empty() {
        let t = grey(tr("cobblemon.ui.pokedex.info.drops_empty"));
        let w = d.text_width(&host.text_string(&t).unwrap_or_default());
        text(d, t, x + 130.0 / 2.0 - 7.0, y + 42.0 / 2.0 - 3.0, 0.5, 1.0, false, Some(w));
        return;
    }
    LINES.store(drops.len(), Relaxed);
    let _ = d.push_clip([x, y + 10.0, 130.0, 42.0]);
    for (i, drop) in drops.iter().enumerate() {
        let ry = y + 10.0 + i as f32 * 10.0 - g.desc_scroll + 2.0;
        crate::items::client::item_icon(host, d, drop.item, [x, ry], 8.0);
        let (ns, path) = drop.item.split_once(':').unwrap_or(("minecraft", drop.item));
        let item_key = if host.translate(&format!("item.{ns}.{path}")).is_some() { "item" } else { "block" };
        let item = tr(&format!("{item_key}.{ns}.{path}")).with_style(style(true, false, None));
        let amount = match drop.range.split_once('-') {
            Some((a, b)) => Text::translate("cobblemon.ui.pokedex.info.drops_range", vec![Text::literal(a), Text::literal(b)]),
            None => Text::translate("cobblemon.ui.pokedex.info.drops_amount", vec![Text::literal(drop.quantity.to_string())]),
        };
        text(d, grey(Text::translate("cobblemon.ui.pokedex.info.drops_display", vec![item, amount])), x + 10.0, ry + 2.0, 0.5, 1.0, false, None);
        // DecimalFormat("#.##").
        let pct = format!("{}", (drop.percentage * 100.0).round() / 100.0);
        let t = grey(Text::translate("cobblemon.ui.pokedex.info.drops_percentage", vec![Text::literal(pct)]));
        let w = d.text_width(&host.text_string(&t).unwrap_or_default()) * 0.5;
        text(d, t, x + 120.0 - w, ry + 2.0, 0.5, 1.0, false, None);
    }
    let _ = d.pop_clip();
}

/// InfoTextScrollWidget: a bold title above scrolling grey lines (Pokédex entry, ability description).
fn scroll_text(host: &dyn ClientHost, d: &mut dyn DrawContext, g: &Gui, title: Text, desc: &[&str], x: f32, y: f32) {
    text(d, title, x + 9.0, y - 10.0, 1.0, 1.0, true, None);
    let lines: Vec<Text> = desc.iter().flat_map(|k| host.text_split(&tr(k), 236).unwrap_or_default()).collect();
    LINES.store(lines.len(), Relaxed);
    let _ = d.push_clip([x, y, 139.0, 42.0]);
    for (i, l) in lines.into_iter().enumerate() {
        let ly = y + i as f32 * 10.0 - g.desc_scroll + 3.0;
        text(d, l.with_style(style(false, false, Some(GREY))), x + 9.0, ly, 0.5, 1.0, false, None);
    }
    let _ = d.pop_clip();
    borders(d, x, y, 133.0, false);
    let total = LINES.load(Relaxed) as f32 * 10.0 + 4.0;
    if total > 42.0 {
        dex_tex(d, "info_scrollbar_track", [0.0, 0.0, 8.0, 8.0], [x + 135.0, y + 3.0, 1.0, 36.0]);
        let top = g.desc_scroll * (36.0 - 32.0) / (total - 42.0) + y + 3.0;
        dex_tex(d, "info_scrollbar_slide", [0.0, 0.0, 8.0, 8.0], [x + 134.0, top, 3.0, 32.0]);
    }
}

/// The description's line count, kept for scrolling (rendering only borrows the state).
static LINES: AtomicUsize = AtomicUsize::new(0);

/// SizeWidget.
fn size_tab(d: &mut dyn DrawContext, species: &str, f: &super::Form, x: f32, y: f32) {
    let weight = Text::translate("cobblemon.ui.pokedex.weight", vec![Text::literal(format!("{}", f.weight / 10.0))]);
    text(d, big(weight), x + 9.0, y - 10.0, 1.0, 1.0, true, None);
    // drawProfilePokemon from (50, 21 + 18.5) at 7.5 with the form's baseScale, unturned, r = g = b = 0: the black
    // silhouette
    let aspects: Vec<String> = f.aspects.iter().map(|a| a.to_string()).collect();
    let frame = crate::render::GuiFrame::Profile { scale: 7.5, rot: [0.0; 3], kind: crate::render::ProfileKind::None { base_scale: true }, pose: "PROFILE" };
    let place = crate::render::GuiPlace { clip: [x + 1.0, y, x + 138.0, y + 42.0], at: [x + 50.0, y + 39.5], frame, animate: true };
    crate::render::gui_pokemon(d, species, &aspects, 0x000000, place);
    dex_tex(d, "height_grid_player", [0.0, 0.0, 8.0, 16.0], [x + 85.0, y + 23.5, 8.0, 16.0]);
    dex_tex(d, "height_grid", [0.0, 0.0, 137.0, 42.0], [x + 1.0, y, 137.0, 42.0]);
    borders(d, x, y, 137.0, true);
}

/// StatsWidget's base stats page.
fn stats_tab(d: &mut dyn DrawContext, stats: [u32; 6], x: f32, y: f32) {
    text(d, big(tr("cobblemon.ui.pokedex.info.stats")), x + 9.0, y - 10.0, 1.0, 1.0, true, None);
    dex_tex(d, "info_stat_divider", [0.0, 0.0, 1.0, 1.0], [x + 51.0, y + 4.0, 1.0, 33.5]);
    for (i, (label, v)) in STATS.iter().zip(stats).enumerate() {
        let ly = y + 4.0 + 6.0 * i as f32;
        let l = tr(&format!("cobblemon.ui.stats.{label}")).with_style(style(true, false, Some(GREY)));
        text(d, l, x + 9.0, ly, 0.5, 1.0, false, None);
        let s = v.to_string();
        let w = d.text_width(&s);
        text(d, Text::literal(s).with_style(style(false, false, Some("#3A96B6"))), x + 48.0 - w * 0.5, ly, 0.5, 1.0, false, None);
        let (r, g, b) = match v {
            150.. => (0.647, 0.929, 0.647),
            120.. => (0.8, 0.937, 0.423),
            100.. => (0.93, 0.91, 0.415),
            80.. => (0.965, 0.812, 0.423),
            _ => (0.964, 0.64, 0.502),
        };
        let rgb = (((r * 255.0) as u32) << 16) | (((g * 255.0) as u32) << 8) | (b * 255.0) as u32;
        d.fill([x + 55.0, ly, v as f32 / 255.0 * 75.0, 3.5], argb(rgb, 1.0));
    }
}

// ---- input -----------------------------------------------------------------------------------------------------

pub fn click(host: &dyn ClientHost, mouse: [f32; 2]) -> bool {
    if with(|c| {
        let Some(panel) = c.gui.as_mut().and_then(|g| g.habitat.as_mut()) else { return false };
        if panel.click(host, mouse) == super::habitat::Reply::Track { track(c); }
        true
    }) { return true; }
    with(|c| {
        let records = c.records.clone();
        let tms = c.tms.clone();
        let Some(g) = &mut c.gui else { return false };
        let (x, y) = origin(g.size);
        let n_regions = data().dexes.len();
        let n_cat = CATEGORIES.len();
        let mut refresh = false;
        g.focused = false;
        if hovered(mouse, search_type_rect(x, y)) {
            g.search_type = (g.search_type + 1) % SEARCH_TYPES.len();
            refresh = true;
        } else if hovered(mouse, [x + 26.0, y + 28.0, 120.0, 11.0]) {
            g.focused = true;
        } else if hovered(mouse, [x + 95.0, y + 14.5, 4.0, 3.0]) {
            g.region = (g.region + n_regions - 1) % n_regions;
            refresh = true;
        } else if hovered(mouse, [x + 95.0, y + 19.5, 4.0, 3.0]) {
            g.region = (g.region + 1) % n_regions;
            refresh = true;
        } else if hovered(mouse, [x + 157.0, y + 181.5, 4.0, 3.0]) {
            g.category = (g.category + n_cat - 1) % n_cat;
            refresh = true;
        } else if hovered(mouse, [x + 157.0, y + 186.5, 4.0, 3.0]) {
            g.category = (g.category + 1) % n_cat;
            refresh = true;
        } else if hovered(mouse, [x + 26.0, y + 39.0, 139.0, LIST_H]) {
            let hit = (0..g.list.len()).find(|&i| hovered(mouse, slot_rect(g, x, y, i)));
            if let Some(i) = hit {
                select(c, i);
            }
            return true;
        } else if let (Some(p), Some(f)) = (g.selected, g.form) {
            let e = &entries(g)[g.list[p]];
            let (px, py) = (x + 180.0, y + 28.0);
            let known: Vec<usize> = (0..e.forms.len()).filter(|&i| form_knowledge(&records, e.species, &e.forms[i].1) > 0).collect();
            let at = known.iter().position(|&i| i == f).unwrap_or(0);
            let form_k = form_knowledge(&records, e.species, &e.forms[f].1);
            let can = if matches!(g.tab, 4 | 5) { form_k >= 1 } else { form_k == 2 };
            let tab = if can { g.tab } else { 0 };
            let viewport = tab != 5 && !(tab == 6 && super::tabs::expanded());
            // PokemonInfoWidget's buttons (only active ones react)
            if viewport && form_k > 0 {
                if let Some(l) = g.look.as_mut() {
                    let (shiny_x, gender_x, var_x) = l.places();
                    let on = |bx: Option<f32>| bx.is_some_and(|bx| hovered(mouse, [px + bx, py + 27.0, 10.0, 10.0]));
                    let mut clicked = false;
                    if on(shiny_x) && l.seen_shiny.len() > 1 {
                        l.shiny = !l.shiny;
                        clicked = true;
                    } else if on(gender_x) && l.genders.len() > 1 {
                        if l.male_ratio > 0.0 && l.male_ratio < 1.0 {
                            l.gender = if l.gender == "MALE" { "FEMALE".into() } else { "MALE".into() };
                        }
                        clicked = true;
                    } else if let Some(i) = var_x.iter().position(|bx| on(Some(*bx))) {
                        let (_, possible, at) = &mut l.variations[i];
                        if possible.len() > 1 {
                            *at = (*at + 1) % possible.len();
                            clicked = true;
                        }
                    }
                    // the cry button is silent; the animation arrows step through poseList
                    if hovered(mouse, [px + 115.0, py + 83.0, 6.0, 6.0]) {
                        crate::render::gui_cry(e.species);
                        return true;
                    }
                    for (ax, step) in [(3.5, -1), (18.5, 1)] {
                        if hovered(mouse, [px + ax, py + 83.0, 6.0, 6.0]) {
                            let n = crate::render::gui_poses(e.species, &l.aspects(&e.forms[f].1)).len();
                            l.pose = (l.pose as i64 + step).rem_euclid(n as i64) as usize;
                            clicked = true;
                        }
                    }
                    if clicked {
                        super::scan::sound(host, "click_short");
                        return true;
                    }
                }
            }
            let ctx = super::tabs::Ctx { records: &records, tms: &tms, entry: e, form: f, origin: (x, y) };
            let hit = super::tabs::click(host, tab, &ctx, mouse);
            if let super::tabs::Hit::Form(next) = hit {
                if !known.is_empty() {
                    g.form = Some(known[if next { (at + 1) % known.len() } else { (at + known.len() - 1) % known.len() }]);
                    g.desc_scroll = 0.0;
                }
            } else if matches!(hit, super::tabs::Hit::Done) {
            } else if viewport && known.len() > 1 && hovered(mouse, [px + 18.0, py + 55.5, 5.0, 8.0]) {
                g.form = Some(known[(at + known.len() - 1) % known.len()]);
                g.desc_scroll = 0.0;
            } else if viewport && known.len() > 1 && hovered(mouse, [px + 116.0, py + 55.5, 5.0, 8.0]) {
                g.form = Some(known[(at + 1) % known.len()]);
                g.desc_scroll = 0.0;
            } else if let Some(i) = (0..TAB_ICONS.len()).find(|&i| hovered(mouse, tab_rect(x, y, i))) {
                if i != g.tab {
                    g.tab = i;
                    g.desc_scroll = 0.0;
                    g.ability = 0;
                    super::tabs::tab_changed(i);
                }
            } else if g.tab == 1 && (hovered(mouse, ability_arrow(x + 180.0, y + 135.0, false)) || hovered(mouse, ability_arrow(x + 180.0, y + 135.0, true))) {
                let sp = data().species.get(e.species);
                let n = sp.map(|s| s.form_named(e.forms[f].0).unwrap_or(&s.forms[0]).abilities.len()).unwrap_or(0);
                if n > 1 {
                    let right = hovered(mouse, ability_arrow(x + 180.0, y + 135.0, true));
                    g.ability = if right { (g.ability + 1) % n } else { (g.ability + n - 1) % n };
                    g.desc_scroll = 0.0;
                }
            } else {
                return hovered(mouse, [x, y, W, H]);
            }
        } else {
            return hovered(mouse, [x, y, W, H]);
        }
        if refresh {
            g.scroll = 0.0;
            reset_selection(host, c, false);
        }
        true
    })
}

/// Scrolls the description when the mouse is over it, else the entry list (half a row per notch).
pub fn scroll(mouse: [f32; 2], dy: f64) {
    if with(|c| c.gui.as_mut().and_then(|g| g.habitat.as_mut()).is_some_and(|p| { p.step(dy < 0.0); true })) { return; }
    with(|c| {
        let Some(g) = &mut c.gui else { return };
        let (x, y) = origin(g.size);
        if let (Some(p), Some(f)) = (g.selected, g.form) {
            let ctx = super::tabs::Ctx { records: &c.records, tms: &c.tms, entry: &entries(g)[g.list[p]], form: f, origin: (x, y) };
            if super::tabs::scroll(g.tab, &ctx, mouse, dy) {
                return;
            }
        }
        if matches!(g.tab, 0 | 1 | 4) && hovered(mouse, [x + 180.0, y + 135.0, 139.0, 52.0]) {
            let max = (LINES.load(Relaxed) as f32 * 10.0 + 4.0 - 42.0).max(0.0);
            g.desc_scroll = (g.desc_scroll - dy as f32 * 5.0).clamp(0.0, max);
        } else {
            g.scroll = (g.scroll - dy as f32 * ROW / 2.0).clamp(0.0, max_scroll(g));
        }
    });
}

/// Drags the evolution tree (PokedexGUI.mouseDragged to EvolutionTreeWidget); true when it panned.
pub fn drag(delta: [f32; 2]) -> bool {
    with(|c| {
        let Some(g) = &c.gui else { return false };
        let (Some(p), Some(f), 6) = (g.selected, g.form, g.tab) else { return false };
        let ctx = super::tabs::Ctx { records: &c.records, tms: &c.tms, entry: &entries(g)[g.list[p]], form: f, origin: origin(g.size) };
        super::tabs::drag(&ctx, delta)
    })
}

/// Hands the open panel over as the tracker, or stops tracking what it already tracked.
fn track(c: &mut Client) {
    let Some(g) = &mut c.gui else { return };
    if g.habitat.as_mut().is_some_and(|p| p.track(c.tracker.as_deref())) {
        c.tracker = g.habitat.take().filter(|p| p.active());
        c.close_device = true;
    }
}

/// Backspace edits the search, Escape leaves it; true when the key was taken.
pub fn key(host: &dyn ClientHost, key: &str) -> bool {
    with(|c| {
        let Some(g) = &mut c.gui else { return false };
        if let Some(panel) = &mut g.habitat {
            match panel.key(host, key) {
                super::habitat::Reply::Used => return true,
                super::habitat::Reply::Track => { track(c); return true; }
                super::habitat::Reply::Ignored => {}
            }
            match key {
                "key.keyboard.escape" if c.device => c.close_device = true,
                "key.keyboard.escape" => g.habitat = None,
                "key.keyboard.enter" | "key.keyboard.keypad.enter" => track(c),
                "key.keyboard.n" => panel.next(),
                "key.keyboard.up" => panel.step(false),
                "key.keyboard.down" => panel.step(true),
                _ => {}
            }
            return true;
        }
        if !g.focused && matches!(key,"key.keyboard.n"|"key.keyboard.r"|"key.keyboard.f") && super::habitat::enabled() {
            let mode = match key { "key.keyboard.r" => "radar", "key.keyboard.f" => "fish", _ => "title" };
            g.habitat = super::habitat::panel(mode, g.color);
            return true;
        }
        if !g.focused {
            return false;
        }
        match key {
            "key.keyboard.backspace" => {
                g.search.pop();
            }
            "key.keyboard.escape" | "key.keyboard.enter" => {
                g.focused = false;
                return true;
            }
            // Keep typed letters (the inventory key "e" among them) from closing the screen.
            _ => return true,
        }
        g.scroll = 0.0;
        reset_selection(host, c, false);
        true
    })
}

pub fn char_typed(host: &dyn ClientHost, ch: char) -> bool {
    with(|c| {
        let Some(g) = &mut c.gui else { return false };
        if let Some(panel) = &mut g.habitat {
            if !ch.is_control() { panel.typed(ch); }
            return true;
        }
        if !g.focused || ch.is_control() {
            return false;
        }
        if g.search.chars().count() < SEARCH_MAX {
            g.search.push(ch);
            g.scroll = 0.0;
            reset_selection(host, c, false);
        }
        true
    })
}

pub(super) fn draw_tracker(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    with(|c| {
        if let Some(panel) = &c.tracker {
            let _ = panel.guide(host, d);
        }
        if let Some(panel) = c.overlay.as_ref().filter(|_| c.gui.is_none()) {
            panel.overlay(host, d, &c.records);
        }
    });
}
