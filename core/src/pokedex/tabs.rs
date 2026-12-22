//! The Pokédex's Moves tab (MovesLearnsetWidget) and Evolution tree tab (EvolutionTreeWidget, TreeDrawingUtils,
//! PokemonSlotWidget), on the learnsets, effect chances and evolution displays of extra.rs.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{ClientHost, DrawContext, Text};
use serde_json::{Map, Value};

use super::client::{big, dex_tex, half, slot_model, tr, GREY};
use super::{data, extra, form_knowledge, Entry, Species};
use crate::battle::ui::{argb, blit, hovered, style, text, TYPES};

const LIST_H: f32 = 60.0;
const SLOT_H: f32 = 15.0;
const SLOT_W: f32 = 134.0;
/// LearnsetCategory and LearnsetSort, in their enum order.
const FILTERS: [&str; 4] = ["all", "level", "tm", "egg"];
const SORTS: [&str; 4] = ["level", "name", "type", "discovered"];
const GREEN: &str = "#55FF55";

const SLOT: i32 = 25;
const H_PAD: f32 = 38.0;
const V_PAD: f32 = 2.0;
const FORK: i32 = 4;
const LINE: u32 = 0xFF1D6B85;
const ICON_SLOT: i32 = 12;

// ---- data ------------------------------------------------------------------------------------------------------

/// FormData.moves: level-up (level, move), TM and egg moves.
struct Learnset {
    level: Vec<(u32, &'static str)>,
    tm: Vec<&'static str>,
    egg: Vec<&'static str>,
}

fn learnsets() -> &'static HashMap<(&'static str, &'static str), Learnset> {
    static L: OnceLock<HashMap<(&'static str, &'static str), Learnset>> = OnceLock::new();
    L.get_or_init(|| {
        extra::LEARNSETS
            .lines()
            .filter_map(|l| {
                let f: Vec<&'static str> = l.split('|').collect();
                let list = |i: usize| f.get(i).copied().map_or(vec![], |s: &'static str| s.split(',').filter(|m| !m.is_empty()).collect::<Vec<_>>());
                let level = list(2).into_iter().filter_map(|e| e.split_once(':').and_then(|(lv, m)| Some((lv.parse().ok()?, m)))).collect();
                Some(((*f.first()?, *f.get(1)?), Learnset { level, tm: list(3), egg: list(4) }))
            })
            .collect()
    })
}

fn learnset(species: &str, form: &str) -> Option<&'static Learnset> {
    let l = learnsets();
    l.iter().find(|((s, f), _)| *s == species && f.eq_ignore_ascii_case(form)).or_else(|| l.iter().find(|((s, f), _)| *s == species && *f == "Normal")).map(|(_, v)| v)
}

/// MoveTemplate.effectChances.firstOrNull().
fn effect_chance(mv: &str) -> f64 {
    static E: OnceLock<HashMap<&'static str, f64>> = OnceLock::new();
    let e = E.get_or_init(|| {
        extra::EFFECTS.lines().filter_map(|l| {
            let (m, c) = l.split_once('|')?;
            Some((m, c.split(',').next()?.parse().ok()?))
        }).collect()
    });
    e.get(mv).copied().unwrap_or(0.0)
}

/// DexEvolutionDisplay.
struct Evo {
    fs: String,
    ff: String,
    ts: String,
    tf: String,
    ta: Vec<String>,
    reqs: Vec<Req>,
}

/// DexEvolutionRequirementDisplay: the item icon, the tooltip and the biome ids it names.
struct Req {
    icon: String,
    tooltip: Value,
    biomes: Vec<String>,
    /// CobblemonBiomeDexEvolutionRequirementDisplay's condition and antiCondition ("#" marks a tag).
    cond: Option<String>,
    anti: Option<String>,
}

fn evolutions() -> &'static [Evo] {
    static E: OnceLock<Vec<Evo>> = OnceLock::new();
    E.get_or_init(|| {
        let v: Value = serde_json::from_str(extra::EVOLUTIONS).unwrap_or(Value::Null);
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        let strs = |v: &Value| -> Vec<String> { v.as_array().map_or(vec![], |a| a.iter().map(s).collect()) };
        v.as_array().map_or(vec![], |a| {
            a.iter().map(|e| Evo {
                fs: s(&e["fs"]),
                ff: s(&e["ff"]),
                ts: s(&e["ts"]),
                tf: s(&e["tf"]),
                ta: strs(&e["ta"]),
                reqs: e["r"].as_array().map_or(vec![], |r| r.iter().map(|r| Req { icon: s(&r["icon"]), tooltip: r["t"].clone(), biomes: strs(&r["bio"]), cond: r["bc"].as_str().map(str::to_owned), anti: r["ba"].as_str().map(str::to_owned) }).collect()),
            }).collect()
        })
    })
}

/// Dexes.getFormEquivalents.
fn equivalents(form: &str) -> Vec<String> {
    const EQ: [[&str; 5]; 4] = [
        ["region-bias-galar", "bias-galar", "galar-bias", "galarian", "galar"],
        ["region-bias-alola", "bias-alola", "alola-bias", "alolan", "alola"],
        ["region-bias-hisui", "bias-hisui", "hisui-bias", "hisuian", "hisui"],
        ["region-bias-paldea", "bias-paldea", "paldea-bias", "paldean", "paldea"],
    ];
    let f = form.to_lowercase();
    EQ.iter().find(|l| l.contains(&f.as_str())).map_or_else(|| vec![f.clone()], |l| l.iter().map(|s| s.to_string()).collect())
}

fn item_name(host: &dyn ClientHost, item: &str) -> Text {
    let (ns, path) = item.split_once(':').unwrap_or(("minecraft", item));
    let kind = if host.translate(&format!("item.{ns}.{path}")).is_some() { "item" } else { "block" };
    tr(&format!("{kind}.{ns}.{path}"))
}

/// The generator's text JSON as a component (see tools/gen_dex_extra.py).
fn to_text(host: &dyn ClientHost, v: &Value) -> Text {
    let t = if let Some(k) = v["k"].as_str() {
        match v["f"].as_str() {
            Some(f) if host.translate(k).is_none() => Text::literal(f),
            _ => Text::translate(k, v["a"].as_array().map_or(vec![], |a| a.iter().map(|x| to_text(host, x)).collect())),
        }
    } else if let Some(l) = v["l"].as_str() {
        Text::literal(l)
    } else if let Some(i) = v["i"].as_str() {
        item_name(host, i)
    } else if let Some(s) = v["s"].as_str() {
        tr(&format!("cobblemon.species.{s}.name"))
    } else if let Some(c) = v["c"].as_array() {
        c.iter().fold(Text::literal(""), |acc, x| acc.append(to_text(host, x)))
    } else {
        Text::literal("")
    };
    if v["g"].as_i64() == Some(1) {
        let mut s = mod_api::text::TextStyle::default();
        s.color = Some(GREEN.into());
        t.with_style(s)
    } else {
        t
    }
}

fn move_name(host: &dyn ClientHost, mv: &str) -> String {
    host.translate(&format!("cobblemon.move.{mv}")).unwrap_or_else(|| mv.to_string())
}

/// The species record's form record field, or the species record's own when `species_field` is given.
fn highest_level(records: &Map<String, Value>, species: &str, form: &str, species_fallback: bool) -> i64 {
    let s = records.get(&format!("cobblemon:{species}"));
    let form_level = s.and_then(|s| s["formRecords"].get(form.to_lowercase())).and_then(|f| f["highest_level"].as_i64());
    let species_level = || s.and_then(|s| s["highestLevel"].as_i64());
    form_level.or_else(|| species_fallback.then(species_level).flatten()).unwrap_or(0)
}

/// collectEvolutionForms: every (species, form) this form evolves into, depth first.
fn evolution_forms(species: &str, form: &str) -> Vec<(&'static str, &'static str)> {
    fn next(species: &str, form: &str) -> Vec<&'static Evo> {
        let own: Vec<&Evo> = evolutions().iter().filter(|e| e.fs == species && e.ff.eq_ignore_ascii_case(form)).collect();
        if own.is_empty() { evolutions().iter().filter(|e| e.fs == species && e.ff == "Normal").collect() } else { own }
    }
    fn walk(species: &str, form: &str, seen: &mut HashSet<String>, out: &mut Vec<(&'static str, &'static str)>) {
        for e in next(species, form) {
            if seen.insert(format!("{}|{}", e.ts, e.tf.to_lowercase())) {
                out.push((e.ts.as_str(), e.tf.as_str()));
                walk(&e.ts, &e.tf, seen, out);
            }
        }
    }
    let mut out = vec![];
    walk(species, form, &mut HashSet::new(), &mut out);
    out
}

// ---- state -----------------------------------------------------------------------------------------------------

/// LearnsetMoveEntry with its sort strings.
struct Row {
    mv: &'static str,
    /// LearnsetCategory: 1 level, 2 TM, 3 egg.
    source: usize,
    level: Option<u32>,
    discovered: bool,
    tm: bool,
    tm_unlocked: bool,
    kind: &'static str,
    name: String,
    type_name: String,
}

/// EvolutionNode and its TreeDrawingNode.
struct Node {
    entry: &'static Entry,
    form: usize,
    aspects: Vec<String>,
    knowledge: u8,
    children: Vec<Node>,
    alts: Vec<&'static Evo>,
    x: i32,
    y: i32,
    offset: i32,
}

#[derive(Default)]
struct State {
    /// (species, form) the moves and tree were built for; cleared by a dex sync.
    key: Option<(&'static str, usize)>,
    rows: Vec<Row>,
    shown: Vec<usize>,
    filter: usize,
    sort: usize,
    selected: Option<&'static str>,
    list_scroll: f32,
    desc_scroll: f32,
    desc_lines: usize,
    tree: Option<Node>,
    /// TreeDrawingBounds: min x, max x, min y, max y.
    bounds: [i32; 4],
    expanded: bool,
    dragging: bool,
    pan: [f32; 2],
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap().get_or_insert_default())
}

/// What the client should be told of a tab's view.
pub(super) struct Ctx<'a> {
    pub records: &'a Map<String, Value>,
    pub tms: &'a [String],
    pub entry: &'static Entry,
    /// Index into the entry's display forms.
    pub form: usize,
    pub origin: (f32, f32),
}

pub(super) enum Hit {
    Miss,
    Done,
    /// cycleSelectedForm(next).
    Form(bool),
}

/// Records changed: rebuild on the next frame.
pub(super) fn invalidate() {
    st(|s| s.key = None);
}

/// PokedexGUI.init / displaytabInfoElement: a tab other than the evolution tree folds it.
pub(super) fn tab_changed(tab: usize) {
    st(|s| {
        if tab != 6 {
            s.expanded = false;
        }
        s.pan = [0.0; 2];
        s.dragging = false;
        s.key = None;
    });
}

pub(super) fn reset() {
    *S.lock().unwrap() = None;
}

pub(super) fn expanded() -> bool {
    st(|s| s.expanded)
}

fn species_form(c: &Ctx) -> Option<(&'static Species, &'static super::Form)> {
    let sp = data().species.get(c.entry.species)?;
    Some((sp, sp.form_named(c.entry.forms[c.form].0).unwrap_or(&sp.forms[0])))
}

/// SearchFilter's move search: a discovered move of a caught form (the standard form when none is caught) whose
/// name contains `query`, by the Moves tab's own discovery rules.
pub(super) fn move_search_hit(host: &dyn ClientHost, records: &Map<String, Value>, tms: &[String], entry: &'static Entry, query: &str) -> bool {
    let Some(sp) = data().species.get(entry.species) else { return false };
    let mut forms: Vec<&str> = entry.forms.iter().filter(|f| form_knowledge(records, entry.species, &f.1) == 2)
        .map(|f| sp.form_named(f.0).unwrap_or(&sp.forms[0]).name).collect();
    if forms.is_empty() {
        forms.push(sp.forms[0].name);
    }
    let c = Ctx { records, tms, entry, form: 0, origin: (0.0, 0.0) };
    forms.iter().any(|f| build_rows(host, &c, f).iter().any(|r| r.discovered && r.name.to_lowercase().contains(query)))
}

/// The entry's encountered display forms (getEncounteredForms).
fn encountered(c: &Ctx) -> Vec<usize> {
    (0..c.entry.forms.len()).filter(|&i| form_knowledge(c.records, c.entry.species, &c.entry.forms[i].1) > 0).collect()
}

impl State {
    fn sync(&mut self, host: &dyn ClientHost, c: &Ctx) {
        if self.key == Some((c.entry.species, c.form)) {
            return;
        }
        let (filter, sort, selected) = (self.filter, self.sort, self.selected);
        let same_species = self.key.is_some_and(|k| k.0 == c.entry.species);
        *self = State { expanded: self.expanded, pan: if same_species { self.pan } else { [0.0; 2] }, ..Default::default() };
        // A rebuild from a sync keeps the view; another entry or form starts afresh (the widget is recreated).
        if same_species {
            (self.filter, self.sort, self.selected) = (filter, sort, selected);
        }
        self.key = Some((c.entry.species, c.form));
        if let Some((_, fd)) = species_form(c) {
            self.rows = build_rows(host, c, fd.name);
        }
        self.apply_filter();
        self.tree = build_tree(c);
        if let Some(t) = &mut self.tree {
            layout(t, 0, &mut vec![], &mut vec![]);
            add_mods(t, 0);
            self.bounds = bounds(t);
        }
    }

    /// MovesLearnsetWidget.applyFilter and sortEntries.
    fn apply_filter(&mut self) {
        let mut shown: Vec<usize> = (0..self.rows.len()).filter(|&i| self.filter == 0 || self.rows[i].source == self.filter).collect();
        let rows = &self.rows;
        let order = |r: &Row| match r.source { 2 => 1, 3 => 2, _ => 0 };
        let lv = |r: &Row| r.level.unwrap_or(u32::MAX);
        match self.sort {
            1 => shown.sort_by_cached_key(|&i| { let r = &rows[i]; (!r.discovered, r.name.to_lowercase(), r.type_name.to_lowercase(), lv(r)) }),
            2 => shown.sort_by_cached_key(|&i| { let r = &rows[i]; (r.type_name.to_lowercase(), !r.discovered, r.name.to_lowercase(), lv(r)) }),
            3 => shown.sort_by_cached_key(|&i| { let r = &rows[i]; (!r.tm, !r.tm_unlocked, r.name.to_lowercase(), order(r)) }),
            _ => shown.sort_by_cached_key(|&i| { let r = &rows[i]; (order(r), lv(r), !r.discovered, r.type_name.to_lowercase(), r.name.to_lowercase()) }),
        }
        self.shown = shown;
        self.list_scroll = 0.0;
        if !self.shown.iter().any(|&i| Some(self.rows[i].mv) == self.selected) {
            self.selected = None;
            self.desc_scroll = 0.0;
        }
    }
}

/// MovesLearnsetWidget.buildLearnsetEntries.
fn build_rows(host: &dyn ClientHost, c: &Ctx, form: &str) -> Vec<Row> {
    let species = c.entry.species;
    let Some(l) = learnset(species, form) else { return vec![] };
    let highest = highest_level(c.records, species, form, false);
    let evo_highest = evolution_forms(species, form).iter().map(|(s, f)| highest_level(c.records, s, f, true)).max().unwrap_or(0);
    let strip = |id: &str| id.strip_prefix("cobblemon:").unwrap_or(id).to_string();
    let learned: HashSet<String> = c.tms.iter().map(|t| strip(t)).collect();
    let tm_of = |mv: &str| crate::items::tm::all().iter().find(|t| t.mv == mv);
    let unlock_all = crate::config::settings().unlockAllMoveDexMovesByDefault;
    let mut rows: Vec<Row> = vec![];
    let mut add = |mv: &'static str, source: usize, level: Option<u32>, discovered: bool| {
        if rows.iter().any(|r| r.mv == mv) {
            return;
        }
        let tm = tm_of(mv);
        let tm_unlocked = tm.is_some_and(|t| unlock_all || learned.contains(t.id) || t.passive);
        let kind = crate::party::move_data(mv).map_or("normal", |m| m.kind.as_str());
        let type_name = host.translate(&format!("cobblemon.type.{kind}")).unwrap_or_else(|| kind.to_string());
        rows.push(Row { mv, source, level, discovered, tm: tm.is_some(), tm_unlocked, kind, name: move_name(host, mv), type_name });
    };
    let mut level = l.level.clone();
    level.sort_by_key(|e| e.0);
    for (lv, mv) in level {
        add(mv, 1, Some(lv), unlock_all || highest >= lv as i64 || evo_highest >= lv as i64);
    }
    let by_name = |list: &[&'static str]| {
        let mut v: Vec<(String, &'static str)> = list.iter().map(|m| (move_name(host, m), *m)).collect();
        v.sort();
        v.into_iter().map(|(_, m)| m).collect::<Vec<_>>()
    };
    for mv in by_name(&l.tm) {
        let locked = !unlock_all && tm_of(mv).is_some_and(|t| !learned.contains(t.id) && !t.passive);
        add(mv, 2, None, !locked);
    }
    for mv in by_name(&l.egg) {
        add(mv, 3, None, true);
    }
    rows
}

// ---- Moves tab -------------------------------------------------------------------------------------------------

fn small_type(d: &mut dyn DrawContext, t: &str, x: f32, y: f32) {
    let i = TYPES.iter().position(|(n, _)| *n == t).unwrap_or(0);
    blit(d, "types_small", [18.0 * i as f32, 0.0, 18.0, 18.0], [x, y, 9.0, 9.0], 0xFFFFFFFF);
}

fn width(host: &dyn ClientHost, t: &Text) -> f32 {
    host.text_width(t).map_or(0.0, |w| w as f32)
}

fn grey(t: Text, bold: bool) -> Text {
    t.with_style(style(bold, false, Some(GREY)))
}

/// drawScaledTextJustifiedRight.
fn right(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32, scale: f32, shadow: bool) {
    let w = width(host, &t) * scale;
    text(d, t, x - w, y, scale, 1.0, shadow, None);
}

/// DecimalFormat("#.##") rounding up, with a percent sign; "—" for none.
fn percent(v: f64) -> String {
    if v <= 0.0 {
        return "—".into();
    }
    let s = format!("{:.2}", (v * 100.0 - 1e-9).ceil() / 100.0);
    format!("{}%", s.trim_end_matches('0').trim_end_matches('.'))
}

/// The form label of PokemonInfoWidget / MovesLearnsetWidget.updateFormLabel.
fn form_label(host: &dyn ClientHost, species: &str, form: &str) -> Text {
    let suffix = if form.eq_ignore_ascii_case("normal") { String::new() } else { format!("-{}", form.to_lowercase().replace('-', "")) };
    let key = format!("cobblemon.ui.pokedex.info.form.{species}{suffix}");
    if host.translate(&key).is_some_and(|s| !s.trim().is_empty()) { tr(&key) } else { tr("cobblemon.ui.pokedex.info.form.normal") }
}

fn moves_layout(c: &Ctx) -> (f32, f32) {
    (c.origin.0 + 180.0, c.origin.1 + 28.0)
}

fn form_arrows(px: f32, py: f32, double: bool) -> [[f32; 4]; 2] {
    [[px + if double { 25.5 } else { 15.5 }, py + 15.0, 4.0, 8.0], [px + 130.5, py + 15.0, 4.0, 8.0]]
}

fn filter_arrows(px: f32, py: f32) -> [[f32; 4]; 2] {
    [[px + 84.0, py + 27.0, 4.0, 3.0], [px + 84.0, py + 32.0, 4.0, 3.0]]
}

fn sort_button(px: f32, py: f32, i: usize) -> [f32; 4] {
    [px + 93.0 + i as f32 * 12.0, py + 26.0, 10.0, 10.0]
}

fn max_list_scroll(s: &State) -> f32 {
    (s.shown.len() as f32 * SLOT_H - (LIST_H - 4.0)).max(0.0)
}

fn max_desc_scroll(s: &State) -> f32 {
    (s.desc_lines as f32 * 7.0 - 24.0).max(0.0)
}

/// MovesLearnsetWidget.renderWidget at (x + 180, y + 28), over the info widget's suppressed viewport.
pub(super) fn moves(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Ctx, mouse: [f32; 2]) {
    let Some((sp, fd)) = species_form(c) else { return };
    st(|s| {
        s.sync(host, c);
        let (px, py) = moves_layout(c);
        let mut tooltip: Option<(Text, [f32; 2])> = None;
        let double = fd.types.len() > 1;
        dex_tex(d, if double { "type_bar_compact_double" } else { "type_bar_compact" }, [0.0, 0.0, 139.0, 12.0], [px, py + 12.0, 139.0, 12.0]);
        if let Some(t) = fd.types.get(1) {
            small_type(d, t, px + 3.0 + 9.5, py + 13.5);
        }
        if let Some(t) = fd.types.first() {
            small_type(d, t, px + 3.0, py + 13.5);
        }
        if encountered(c).len() > 1 {
            let label = big(form_label(host, sp.id, c.entry.forms[c.form].0));
            let w = width(host, &label);
            text(d, label, px + if double { 80.0 } else { 75.0 }, py + 15.0, 1.0, 1.0, true, Some(w));
            for (tex, r) in ["forms_arrow_left_compact", "forms_arrow_right_compact"].into_iter().zip(form_arrows(px, py, double)) {
                dex_tex(d, tex, [0.0, if hovered(mouse, r) { 16.0 } else { 0.0 }, 8.0, 16.0], r);
            }
        }

        // Category filter and sort buttons.
        dex_tex(d, "move_category_bar", [0.0, 0.0, 91.0, 10.0], [px, py + 26.0, 91.0, 10.0]);
        half(d, "category_icon", 14.0, 14.0, px + 3.0, py + 27.5);
        let label = if s.filter == 0 { tr("cobblemon.ui.pokedex.filter.all") } else { tr(&format!("cobblemon.ui.moves.{}", FILTERS[s.filter])) };
        text(d, big(label), px + 13.0, py + 27.0, 1.0, 1.0, true, None);
        for (tex, r) in ["arrow_up", "arrow_down"].into_iter().zip(filter_arrows(px, py)) {
            dex_tex(d, tex, [0.0, if hovered(mouse, r) { 6.0 } else { 0.0 }, 8.0, 6.0], r);
        }
        for (i, name) in SORTS.iter().enumerate() {
            let r = sort_button(px, py, i);
            let on = hovered(mouse, r) || s.sort == i;
            dex_tex(d, &format!("button_sort_move_{name}"), [0.0, if on { 20.0 } else { 0.0 }, 20.0, 20.0], r);
            if hovered(mouse, r) {
                tooltip = Some((big(tr(&format!("cobblemon.ui.sort.{name}"))), [mouse[0], mouse[1] - 14.0]));
            }
        }

        // LearnsetMovesScrollingWidget.
        let top = py + 36.0;
        if !s.shown.is_empty() {
            let _ = d.push_clip([px, top, 165.0, LIST_H]);
            let in_list = hovered(mouse, [px - 0.01, top - 0.01, 165.02, LIST_H + 0.02]);
            for (n, &i) in s.shown.iter().enumerate() {
                let ry = top - s.list_scroll.trunc() + n as f32 * SLOT_H;
                if ry + SLOT_H < top || ry > top + LIST_H {
                    continue;
                }
                let r = &s.rows[i];
                let bar = ry + 2.0;
                dex_tex(d, "move_slot", [0.0, 0.0, SLOT_W, 13.0], [px, bar, SLOT_W, 13.0]);
                let sel = s.selected == Some(r.mv);
                let hov = in_list && mouse[1] >= ry && mouse[1] < ry + SLOT_H && mouse[0] <= px + SLOT_W;
                if hov || sel {
                    dex_tex(d, "move_slot_select", [0.0, if hov && !sel { 13.0 } else { 0.0 }, SLOT_W, 13.0], [px, bar, SLOT_W, 13.0]);
                }
                small_type(d, r.kind, px + 3.0, bar + 2.0);
                let name = if r.discovered { Text::literal(r.name.clone()) } else { tr("cobblemon.ui.generic.question_marks") };
                text(d, big(name), px + 14.0, bar + 2.0, 1.0, 1.0, true, None);
                let cat = match r.level {
                    Some(lv) => Text::translate("cobblemon.ui.lv.number", vec![Text::literal(lv.to_string())]),
                    None => tr(&format!("cobblemon.ui.moves.{}", FILTERS[r.source])),
                };
                let plain_w = width(host, &cat.clone().with_style(style(true, false, None)));
                right(host, d, big(cat), px + 131.5, bar + 2.0, 1.0, true);
                if r.tm {
                    let (tx, ty) = (px + 131.5 - (plain_w + 10.0), bar + 2.5);
                    if r.tm_unlocked {
                        d.sprite("cobblemon:item/tms/blank_disc", [0.0, 0.0, 16.0, 16.0], [tx, ty, 8.0, 8.0], None);
                    } else {
                        half(d, "tm_undiscovered", 16.0, 16.0, tx, ty);
                    }
                    if mouse[0] >= tx && mouse[0] <= tx + 8.0 && mouse[1] >= ty && mouse[1] <= ty + 8.0 {
                        let key = if r.tm_unlocked { "cobblemon.ui.moves.learnset.tm.discovered" } else { "cobblemon.egg_group.undiscovered" };
                        tooltip = Some((big(tr(key)), [mouse[0], mouse[1].max(top + 14.0) - 14.0]));
                    }
                }
            }
            let _ = d.pop_clip();
            let max = max_list_scroll(s);
            if max > 0.0 {
                let (x, y0, bar) = (px + 139.0 - 3.0, top + 2.0, LIST_H - 4.0);
                let h = (bar * bar / (s.shown.len() as f32 * SLOT_H)).trunc().clamp(32.0, bar - 8.0);
                let y = (s.list_scroll.trunc() * (bar - h) / max).trunc().max(0.0) + y0;
                dex_tex(d, "scrollbar_track", [0.0, 0.0, 8.0, 8.0], [x, y0, 3.0, bar]);
                dex_tex(d, "scrollbar_slide", [0.0, 0.0, 8.0, 8.0], [x, y, 3.0, h]);
            }
        }

        // renderDataSection.
        let row = s.selected.and_then(|m| s.rows.iter().find(|r| r.mv == m));
        let info = row.filter(|r| r.discovered).and_then(|r| crate::party::move_data(r.mv).map(|m| (r.mv, m)));
        text(d, big(tr("cobblemon.ui.moves")), px + 9.0, py + 97.0, 1.0, 1.0, true, None);
        dex_tex(d, "info_move_background", [0.0, 0.0, 133.0, 38.0], [px + 3.0, py + 109.0, 133.0, 38.0]);
        let title = info.map_or_else(|| Text::literal("—"), |(mv, _)| Text::literal(move_name(host, mv)));
        text(d, grey(title, true), px + 5.0, py + 111.0, 0.5, 1.0, false, None);
        if let Some((_, m)) = info {
            right(host, d, grey(Text::translate("cobblemon.ui.moves.pp", vec![Text::literal(m.pp.to_string())]), false), px + 120.0, py + 111.0, 0.5, false);
            let cat = match m.category.as_str() { "physical" => 0.0, "special" => 1.0, _ => 2.0 };
            blit(d, "categories", [0.0, 16.0 * cat, 24.0, 16.0], [px + 124.0, py + 109.0, 12.0, 8.0], argb(0xFFFFFF, 1.0));
        }
        let values = [
            info.filter(|(_, m)| m.power > 0).map_or("—".to_string(), |(_, m)| m.power.to_string()),
            info.map_or("—".to_string(), |(_, m)| percent(m.accuracy as f64)),
            info.map_or("—".to_string(), |(mv, _)| percent(effect_chance(mv))),
        ];
        for (i, (icon, value)) in ["power", "accuracy", "effect"].into_iter().zip(values).enumerate() {
            let y = py + 121.0 + 10.0 * i as f32;
            blit(d, &format!("summary/summary_moves_icon_{icon}"), [0.0, 0.0, 10.0, 10.0], [px + 5.0, y - 0.5, 5.0, 5.0], 0xFFFFFFFF);
            text(d, grey(tr(&format!("cobblemon.ui.{icon}")), false), px + 12.0, y, 0.5, 1.0, false, None);
            right(host, d, grey(Text::literal(value), false), px + 60.5, y, 0.5, false);
        }

        // MoveDescriptionWidget.
        let lines = match info {
            Some((mv, _)) => host.text_split(&tr(&format!("cobblemon.move.{mv}.desc")), 128).unwrap_or_default(),
            None => vec![],
        };
        s.desc_lines = lines.len();
        let (dx, dy) = (px + 66.0, py + 119.0);
        let _ = d.push_clip([dx, dy, 68.0, 28.0]);
        for (i, l) in lines.into_iter().enumerate() {
            text(d, grey(l, false), dx, dy - s.desc_scroll.trunc() + i as f32 * 7.0 + 2.0, 0.5, 1.0, false, None);
        }
        let _ = d.pop_clip();
        let max = max_desc_scroll(s);
        if max > 0.0 {
            let (x, y0, bar) = (dx + 68.0 - 2.0, dy + 1.0, 26.0);
            let h = (bar * bar / (s.desc_lines as f32 * 7.0)).trunc().clamp(16.0, bar - 6.0);
            let y = (s.desc_scroll.trunc() * (bar - h) / max).trunc().max(0.0) + y0;
            dex_tex(d, "info_scrollbar_track", [0.0, 0.0, 8.0, 8.0], [x + 0.5, y0, 1.0, 26.0]);
            dex_tex(d, "info_scrollbar_slide", [0.0, 0.0, 8.0, 8.0], [x, y, 2.0, h]);
        }
        dex_tex(d, "move_scroll_border", [0.0, 0.0, 1.0, 3.0], [px, top, 139.0 - 3.0, 3.0]);
        if let Some((t, at)) = tooltip {
            super::client::tooltip(vec![t], at, 0.0);
        }
    })
}

/// MovesLearnsetWidget.mouseScrolled: the list or the description under the mouse.
fn scroll_moves(c: &Ctx, mouse: [f32; 2], dy: f64) -> bool {
    let (px, py) = moves_layout(c);
    st(|s| {
        if (px..=px + 139.0).contains(&mouse[0]) && (py + 36.0..=py + 96.0).contains(&mouse[1]) {
            s.list_scroll = (s.list_scroll - dy as f32 * SLOT_H / 2.0).clamp(0.0, max_list_scroll(s));
            true
        } else if (px + 64.0..=px + 136.0).contains(&mouse[0]) && (py + 119.0..=py + 147.0).contains(&mouse[1]) {
            s.desc_scroll = (s.desc_scroll - dy as f32 * 3.5).clamp(0.0, max_desc_scroll(s));
            true
        } else {
            false
        }
    })
}

fn click_moves(host: &dyn ClientHost, c: &Ctx, mouse: [f32; 2]) -> Hit {
    let Some((_, fd)) = species_form(c) else { return Hit::Miss };
    let (px, py) = moves_layout(c);
    st(|s| {
        let arrows = form_arrows(px, py, fd.types.len() > 1);
        if encountered(c).len() > 1 && (hovered(mouse, arrows[0]) || hovered(mouse, arrows[1])) {
            return Hit::Form(hovered(mouse, arrows[1]));
        }
        let fa = filter_arrows(px, py);
        if hovered(mouse, fa[0]) || hovered(mouse, fa[1]) {
            s.filter = if hovered(mouse, fa[1]) { (s.filter + 1) % FILTERS.len() } else { (s.filter + FILTERS.len() - 1) % FILTERS.len() };
            s.apply_filter();
            return Hit::Done;
        }
        if let Some(i) = (0..SORTS.len()).find(|&i| hovered(mouse, sort_button(px, py, i))) {
            s.sort = i;
            s.apply_filter();
            return Hit::Done;
        }
        let top = py + 36.0;
        if !s.shown.is_empty() && (px..=px + 165.0).contains(&mouse[0]) && (top..top + LIST_H).contains(&mouse[1]) {
            let n = ((mouse[1] - top + s.list_scroll.trunc()) / SLOT_H).floor() as usize;
            if let Some(&i) = s.shown.get(n) {
                if mouse[0] < px + 139.0 - 3.0 {
                    let mv = s.rows[i].mv;
                    s.selected = if s.selected == Some(mv) { None } else { Some(mv) };
                    s.desc_scroll = 0.0;
                    super::scan::sound(host, "click_short");
                }
            }
            return Hit::Done;
        }
        Hit::Miss
    })
}

// ---- Evolution tree tab ----------------------------------------------------------------------------------------

fn find_entry(species: &str, form: &str) -> Option<&'static Entry> {
    data().dexes.iter().flat_map(|d| d.1.iter()).find(|e| e.species == species && e.forms.iter().any(|f| f.0.eq_ignore_ascii_case(form)))
}

fn form_index(e: &Entry, form: &str) -> Option<usize> {
    let eq = equivalents(form);
    e.forms.iter().position(|f| eq.contains(&f.0.to_lowercase()))
}

/// findPreEvolution.
fn pre_evolution(species: &str, form: &str) -> Option<&'static Evo> {
    let all = evolutions();
    all.iter().find(|e| e.ts == species && form.eq_ignore_ascii_case(&e.tf))
        .or_else(|| form.eq_ignore_ascii_case("normal").then(|| all.iter().find(|e| e.ts == species)).flatten())
}

/// EvolutionTreeWidget.setup: walk back to the root, then buildEvolutionTree.
fn build_tree(c: &Ctx) -> Option<Node> {
    let (mut entry, mut form) = (c.entry, c.form);
    let mut seen = HashSet::from([(entry.species, entry.forms[form].0.to_lowercase())]);
    while let Some(pre) = pre_evolution(entry.species, entry.forms[form].0) {
        let Some(e) = find_entry(&pre.fs, &pre.ff) else { break };
        let Some(f) = e.forms.iter().position(|f| f.0.eq_ignore_ascii_case(&pre.ff)) else { break };
        if !seen.insert((e.species, e.forms[f].0.to_lowercase())) {
            break;
        }
        (entry, form) = (e, f);
    }
    let root = form_index(entry, entry.forms[form].0).or_else(|| entry.forms.iter().position(|f| f.0.eq_ignore_ascii_case("normal"))).unwrap_or(form);
    Some(build_node(c.records, entry, root, vec![], &[]))
}

/// getHighestKnowledgeFor(entry, form, aspects): unregistered unless the species record has seen every result
/// aspect that doesn't pick a form, a region bias, a gender or shininess.
fn aspects_seen(records: &Map<String, Value>, species: &str, aspects: &[String]) -> bool {
    let exempt = crate::aspects::form_selecting(species);
    let seen = records.get(&format!("cobblemon:{species}")).and_then(|r| r["aspects"].as_array());
    aspects.iter().filter(|a| {
        equivalents(a).len() == 1 && !exempt.contains(a) && !["male", "female", "genderless", "shiny"].contains(&a.to_lowercase().as_str())
    }).all(|a| seen.is_some_and(|l| l.iter().any(|x| x.as_str() == Some(a.as_str()))))
}

fn build_node(records: &Map<String, Value>, entry: &'static Entry, form: usize, aspects: Vec<String>, ancestors: &[(&str, String)]) -> Node {
    let display = entry.forms[form].0;
    let mut path = ancestors.to_vec();
    path.push((entry.species, display.to_lowercase()));
    let eq = equivalents(display);
    let alts: Vec<&'static Evo> = evolutions().iter().filter(|e| e.fs == entry.species && eq.contains(&e.ff.to_lowercase())).collect();
    let children: Vec<Node> = alts.iter().filter_map(|e| {
        let ce = find_entry(&e.ts, &e.tf)?;
        let cf = form_index(ce, &e.tf)?;
        if path.iter().any(|(s, f)| *s == ce.species && *f == ce.forms[cf].0.to_lowercase()) {
            return None;
        }
        Some(build_node(records, ce, cf, e.ta.clone(), &path))
    }).collect();
    let knowledge = if aspects_seen(records, entry.species, &aspects) { form_knowledge(records, entry.species, &entry.forms[form].1) } else { 0 };
    Node {
        entry,
        form,
        aspects,
        knowledge,
        children: merge(children),
        alts,
        x: 0,
        y: 0,
        offset: 0,
    }
}

/// mergeEquivalentChildren.
fn merge(children: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = vec![];
    for c in children {
        let same = |o: &&mut Node| o.entry.species == c.entry.species && o.entry.forms[o.form].0.eq_ignore_ascii_case(c.entry.forms[c.form].0) && o.aspects == c.aspects;
        match out.iter_mut().find(|o| same(o)) {
            Some(o) => o.alts.extend(c.alts),
            None => out.push(c),
        }
    }
    out
}

/// TreeDrawingUtils.setup.
fn layout(n: &mut Node, depth: i32, nexts: &mut Vec<i32>, offset: &mut Vec<i32>) {
    for c in &mut n.children {
        layout(c, depth + 1, nexts, offset);
    }
    n.y = depth;
    let d = depth as usize;
    while nexts.len() <= d {
        nexts.push(0);
    }
    while offset.len() <= d {
        offset.push(0);
    }
    let place = match n.children.len() {
        0 => nexts[d],
        1 => n.children[0].x,
        _ => (n.children[0].x + n.children[n.children.len() - 1].x) / 2,
    };
    offset[d] = offset[d].max(nexts[d] - place);
    n.x = if n.children.is_empty() { place } else { place + offset[d] };
    nexts[d] += 2;
    n.offset = offset[d];
}

fn add_mods(n: &mut Node, sum: i32) {
    n.x += sum;
    let sum = sum + n.offset;
    for c in &mut n.children {
        add_mods(c, sum);
    }
}

fn bounds(n: &Node) -> [i32; 4] {
    n.children.iter().map(bounds).fold([n.x, n.x, n.y, n.y], |b, c| [b[0].min(c[0]), b[1].max(c[1]), b[2].min(c[2]), b[3].max(c[3])])
}

/// The widget's rect (x, y, width, height) by its expanded state (updatePositioning).
fn tree_rect(c: &Ctx, expanded: bool) -> [i32; 4] {
    let (x, y) = (c.origin.0 as i32 + 180, c.origin.1 as i32);
    if expanded { [x, y + 53, 139, 125] } else { [x, y + 135, 139, 42] }
}

fn expand_button(r: [i32; 4]) -> [f32; 4] {
    [r[0] as f32 + 127.0, r[1] as f32 - 10.5, 10.0, 10.0]
}

struct Draw<'a> {
    host: &'a dyn ClientHost,
    c: &'a Ctx<'a>,
    r: [i32; 4],
    b: [i32; 4],
    pan: [f32; 2],
    mouse: [f32; 2],
    tooltip: Option<Vec<Text>>,
}

impl Draw<'_> {
    /// getDrawingCoordinates: the tree drawn sideways.
    fn at(&self, n: &Node) -> (i32, i32) {
        let half = SLOT as f32 / 2.0;
        let (x_step, y_step) = (half + H_PAD, half + V_PAD);
        let y_center = (self.b[2] + self.b[3]) as f64 / 2.0;
        let x_center = (self.b[0] + self.b[1]) as f64 / 2.0;
        let xd = ((n.y as f64 - y_center) * x_step as f64) as i32;
        let yd = ((n.x as f64 - x_center) * y_step as f64) as i32;
        let cx = (self.r[2] as f32 / 2.0 - half) as i32;
        let cy = (self.r[3] as f32 / 2.0 - half) as i32;
        (cx + xd + self.pan[0] as i32 + self.r[0], cy + yd + self.pan[1] as i32 + self.r[1])
    }

    fn inside(&self) -> bool {
        let m = [self.mouse[0] as i32, self.mouse[1] as i32];
        (self.r[0]..=self.r[0] + self.r[2]).contains(&m[0]) && (self.r[1]..=self.r[1] + self.r[3]).contains(&m[1])
    }

    fn over(&self, x0: i32, x1: i32, y0: i32, y1: i32) -> bool {
        let (mx, my) = (self.mouse[0] as i32, self.mouse[1] as i32);
        mx >= x0 && mx <= x1 && my >= y0 && my <= y1
    }

    fn node(&mut self, d: &mut dyn DrawContext, n: &Node) {
        let (tx, ty) = self.at(n);
        let alternatives = |child: &Node| -> Vec<&'static Evo> {
            let eq = equivalents(child.entry.forms[child.form].0);
            n.alts.iter().copied().filter(|e| e.ts == child.entry.species && eq.contains(&e.tf.to_lowercase()) && e.ta == child.aspects).collect()
        };
        if n.children.len() == 1 {
            let child = &n.children[0];
            let (cx, _) = self.at(child);
            let alts = alternatives(child);
            if !alts.is_empty() {
                self.info(d, &alts, tx + SLOT, cx, ty + SLOT / 2);
            }
        } else if n.children.len() > 1 {
            let (fork0, fork1, mid) = (tx + SLOT, tx + SLOT + FORK, ty + SLOT / 2);
            let (_, first) = self.at(&n.children[0]);
            let (_, last) = self.at(&n.children[n.children.len() - 1]);
            h_line(d, fork0, fork1, mid);
            v_line(d, fork1, first + SLOT / 2, last + SLOT / 2);
            for child in &n.children {
                let (cx, cy) = self.at(child);
                let alts = alternatives(child);
                if !alts.is_empty() {
                    self.info(d, &alts, fork1, cx, cy + SLOT / 2);
                }
            }
        }
        for child in &n.children {
            self.node(d, child);
        }
        let r = self.r;
        if tx < r[0] - SLOT || tx > r[0] + r[2] || ty < r[1] - SLOT || ty > r[1] + r[3] {
            return;
        }
        let hov = self.over(tx, tx + SLOT, ty, ty + SLOT);
        let species = n.entry.species;
        if hov {
            let t = if n.knowledge == 0 {
                tr("cobblemon.ui.pokedex.unknown")
            } else {
                let name = tr(&format!("cobblemon.species.{species}.name"));
                let form = n.entry.forms[n.form].0.to_lowercase();
                if form == "normal" {
                    name
                } else {
                    let f = tr(&format!("cobblemon.ui.pokedex.info.form.{species}-{}", form.replace('-', "")));
                    name.append(Text::literal(" (")).append(f).append(Text::literal(")"))
                }
            };
            self.tooltip = Some(vec![t]);
        }
        // EvolutionTreeWidget: the entry's display aspects plus the node's
        let mut aspects: Vec<&str> = n.entry.forms[n.form].1.clone();
        aspects.extend(n.aspects.iter().map(String::as_str));
        slot(d, self.r, species, &aspects, tx as f32, ty as f32, hov, n.knowledge);
    }

    /// drawEvolutionInfo: the connecting line with the requirement icon and its tooltip.
    fn info(&mut self, d: &mut dyn DrawContext, alts: &[&'static Evo], start: i32, end: i32, y: i32) {
        let host = self.host;
        let shown = |r: &&Req| r.biomes.iter().all(|b| {
            let (ns, path) = b.split_once(':').unwrap_or(("minecraft", b));
            host.translate(&format!("biome.{ns}.{path}")).is_some()
        });
        let mut icons: Vec<&str> = vec![];
        for r in alts.iter().flat_map(|a| a.reqs.iter().filter(shown)) {
            if !icons.contains(&r.icon.as_str()) {
                icons.push(&r.icon);
            }
        }
        // A biome requirement gets ✔ or ✘ for the biome at the player's feet.
        let player = host.local_player().and_then(|p| Some((p.entity().level(host)?, p.entity().position(host)?)));
        let biome = player.and_then(|(l, at)| Some((l, l.client_biome(host, at.map(|c| c.floor() as i32))?)));
        let fits = |c: &str| {
            let Some((l, b)) = &biome else { return false };
            match c.strip_prefix('#') {
                Some(tag) => l.biome_in_tag(host, b, tag) == Some(true),
                None => b == c,
            }
        };
        let line = |r: &Req| {
            let t = to_text(host, &r.tooltip);
            if r.cond.is_none() && r.anti.is_none() || biome.is_none() {
                return t;
            }
            let met = r.cond.as_deref().is_none_or(fits) && !r.anti.as_deref().is_some_and(fits);
            let mut st = mod_api::text::TextStyle::default();
            st.color = Some(if met { GREEN } else { "#FF5555" }.into());
            t.append(Text::literal(if met { " ✔" } else { " ✘" }).with_style(st))
        };
        let groups: Vec<Vec<Text>> = alts.iter().map(|a| a.reqs.iter().filter(shown).map(line).collect()).collect();
        let tooltips = combine(host, groups);
        let mid = (start + end) / 2;
        let (ix, iy) = ((mid as f64 - 4.0 - 2.0) as i32, (y as f64 - 4.0 - 2.0) as i32);
        let r = self.r;
        if ix < r[0] - ICON_SLOT || ix > r[0] + r[2] || iy < r[1] - ICON_SLOT || iy > r[1] + r[3] {
            return;
        }
        if icons.is_empty() {
            h_line(d, start, end, y);
        } else {
            h_line(d, start, ix - 1, y);
            h_line(d, ix + ICON_SLOT, end, y);
            dex_tex(d, "pokedex_slot", [0.0, 0.0, 25.0, 25.0], [ix as f32, iy as f32, ICON_SLOT as f32, ICON_SLOT as f32]);
            let icon = icons[(self.host.millis() / 1000) as usize % icons.len()];
            crate::items::client::item_icon(self.host, d, icon, [mid as f32 - 4.0, y as f32 - 4.0], 8.0);
        }
        let over = self.over(start, end, y - 1, y + 1) || self.over(ix, ix + ICON_SLOT, iy, iy + ICON_SLOT);
        if !tooltips.is_empty() && over && self.inside() {
            self.tooltip = Some(tooltips);
        }
    }
}

/// combineAlternativeTooltips.
fn combine(host: &dyn ClientHost, alternatives: Vec<Vec<Text>>) -> Vec<Text> {
    let string = |t: &Text| host.text_string(t).unwrap_or_default();
    let groups: Vec<Vec<(String, Text)>> = alternatives.into_iter().filter(|g| !g.is_empty()).map(|g| g.into_iter().map(|t| (string(&t), t)).collect()).collect();
    if groups.len() <= 1 {
        return groups.into_iter().next().map_or(vec![], |g| g.into_iter().map(|(_, t)| t).collect());
    }
    let shared: HashSet<String> = groups.iter().map(|g| g.iter().map(|(s, _)| s.clone()).collect::<HashSet<_>>()).reduce(|a, b| &a & &b).unwrap_or_default();
    let mut seen = HashSet::new();
    let shared_lines: Vec<Text> = groups[0].iter().filter(|(s, _)| shared.contains(s) && seen.insert(s.clone())).map(|(_, t)| t.clone()).collect();
    let mut remainders: Vec<Vec<(String, Text)>> = vec![];
    for g in &groups {
        let rest: Vec<(String, Text)> = g.iter().filter(|(s, _)| !shared.contains(s)).cloned().collect();
        if !remainders.iter().any(|r| r.iter().map(|x| &x.0).eq(rest.iter().map(|x| &x.0))) {
            remainders.push(rest);
        }
    }
    if remainders.iter().any(|r| r.is_empty()) {
        return shared_lines;
    }
    if remainders.len() == 1 {
        return shared_lines.into_iter().chain(remainders.remove(0).into_iter().map(|(_, t)| t)).collect();
    }
    if remainders.len() >= 3 && remainders.iter().all(|r| r.len() == 1) {
        let one_of = tr("cobblemon.ui.pokedex.evolution.one_of").with_style(style(true, false, None));
        return shared_lines.into_iter().chain([one_of]).chain(remainders.into_iter().map(|mut r| r.remove(0).1)).collect();
    }
    let mut distinct: Vec<&Vec<(String, Text)>> = vec![];
    for g in &groups {
        if !distinct.iter().any(|d| d.iter().map(|x| &x.0).eq(g.iter().map(|x| &x.0))) {
            distinct.push(g);
        }
    }
    distinct.into_iter().enumerate().flat_map(|(i, g)| {
        let or = (i > 0).then(|| tr("cobblemon.ui.pokedex.evolution.or").with_style(style(true, false, None)));
        or.into_iter().chain(g.iter().map(|(_, t)| t.clone())).collect::<Vec<_>>()
    }).collect()
}

/// GuiGraphics.hLine / vLine.
fn h_line(d: &mut dyn DrawContext, x0: i32, x1: i32, y: i32) {
    let (a, b) = (x0.min(x1), x0.max(x1));
    d.fill([a as f32, y as f32, (b + 1 - a) as f32, 1.0], LINE);
}

fn v_line(d: &mut dyn DrawContext, x: i32, y0: i32, y1: i32) {
    let (a, b) = (y0.min(y1), y0.max(y1));
    d.fill([x as f32, (a + 1) as f32, 1.0, (b - a - 1).max(0) as f32], LINE);
}

fn tree_clip(r: [i32; 4]) -> [f32; 4] {
    [(r[0] + 1) as f32, r[1] as f32, (r[2] - 2) as f32, r[3] as f32]
}

/// PokemonSlotWidget.render, the model clipped to the slot inside the tree's scissor.
fn slot(d: &mut dyn DrawContext, r: [i32; 4], species: &str, aspects: &[&str], x: f32, y: f32, hov: bool, knowledge: u8) {
    let s = SLOT as f32;
    dex_tex(d, "pokedex_slot", [0.0, 0.0, s, s], [x, y, s, s]);
    if hov {
        dex_tex(d, "slot_select", [0.0, s, s, s], [x, y, s, s]);
    }
    let sp = data().species.get(species);
    if knowledge > 0 {
        let outer = tree_clip(r);
        let (l, t) = ((x + 1.0).max(outer[0]), (y + 1.0).max(outer[1]));
        let (rr, b) = ((x + s - 1.0).min(outer[0] + outer[2]), (y + s - 2.0).min(outer[1] + outer[3]));
        slot_model(d, species, aspects, x, y, [l, t, rr, b]);
    } else {
        dex_tex(d, "pokedex_slot_unknown", [0.0, 0.0, 8.0, 10.0], [x + 8.5, y + 9.0, 8.0, 10.0]);
        if sp.is_some_and(|s| !s.implemented) {
            half(d, "pokedex_slot_unimplemented", 7.0, 7.0, x + 14.0, y + 15.5);
        }
    }
    text(d, Text::literal(format!("{:04}", sp.map_or(0, |s| s.dex))), x + 1.5, y + 2.5, 0.5, 1.0, true, None);
    if knowledge == 2 {
        half(d, "caught_icon_small", 11.0, 11.0, x + 18.0, y + 1.5);
    }
}

/// EvolutionTreeWidget.renderWidget.
pub(super) fn tree(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Ctx, mouse: [f32; 2]) {
    st(|s| {
        s.sync(host, c);
        let r = tree_rect(c, s.expanded);
        text(d, big(tr("cobblemon.ui.pokedex.info.evolution_tree")), (r[0] + 9) as f32, (r[1] - 10) as f32, 1.0, 1.0, true, None);
        let b = expand_button(r);
        dex_tex(d, if s.expanded { "minimize" } else { "expand" }, [0.0, if hovered(mouse, b) { 16.0 } else { 0.0 }, 16.0, 16.0], b);
        let Some(root) = &s.tree else { return };
        let mut draw = Draw { host, c, r, b: s.bounds, pan: s.pan, mouse, tooltip: None };
        let _ = d.push_clip(tree_clip(r));
        draw.node(d, root);
        let _ = d.pop_clip();
        if let Some(t) = draw.tooltip {
            super::client::tooltip(t, mouse, 4.0);
        }
        let _ = draw.c;
    })
}

fn click_tree(c: &Ctx, mouse: [f32; 2]) -> Hit {
    st(|s| {
        let r = tree_rect(c, s.expanded);
        if hovered(mouse, expand_button(r)) {
            s.expanded = !s.expanded;
            s.pan = [0.0; 2];
            return Hit::Done;
        }
        let m = [mouse[0] as i32, mouse[1] as i32];
        s.dragging = (r[0]..=r[0] + r[2]).contains(&m[0]) && (r[1]..=r[1] + r[3]).contains(&m[1]);
        if s.dragging { Hit::Done } else { Hit::Miss }
    })
}

/// EvolutionTreeWidget.mouseDragged: pan within the tree's bounds.
pub(super) fn drag(c: &Ctx, delta: [f32; 2]) -> bool {
    st(|s| {
        if !s.dragging {
            return false;
        }
        let r = tree_rect(c, s.expanded);
        let (w, h) = (r[2] as f64, r[3] as f64);
        let tree_h = (s.bounds[3] - s.bounds[2]).max(1) as f64;
        let tree_w = (s.bounds[1] - s.bounds[0]).max(1);
        let slot = SLOT as f64;
        let (x_step, y_step) = (H_PAD as f64 + slot / 2.0, V_PAD as f64 + slot / 2.0);
        let x_max = (tree_h - 1.0) * x_step / 2.0 + (w + slot) / 2.0;
        let divide = if tree_w % 2 == 0 { 4.0 } else { 2.0 };
        let y_max = (tree_w as f64 - 1.0) * y_step / 2.0 + h / 2.0 - slot / divide;
        let y_min = (tree_w as f64 - 1.0) * -y_step / 2.0 - h / 2.0 + slot / divide;
        s.pan[0] = (s.pan[0] as f64 + delta[0] as f64).clamp(-x_max, x_max) as f32;
        s.pan[1] = (s.pan[1] as f64 + delta[1] as f64).clamp(y_min.min(y_max), y_max.max(y_min)) as f32;
        true
    })
}

// ---- dispatch --------------------------------------------------------------------------------------------------

pub(super) fn click(host: &dyn ClientHost, tab: usize, c: &Ctx, mouse: [f32; 2]) -> Hit {
    st(|s| s.dragging = false);
    match tab {
        5 => click_moves(host, c, mouse),
        6 => click_tree(c, mouse),
        _ => Hit::Miss,
    }
}

pub(super) fn scroll(tab: usize, c: &Ctx, mouse: [f32; 2], dy: f64) -> bool {
    tab == 5 && scroll_moves(c, mouse, dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_parses() {
        assert!(learnset("bulbasaur", "Normal").is_some_and(|l| l.level.iter().any(|(_, m)| *m == "tackle")));
        assert!(effect_chance("ember") > 0.0);
        assert!(evolutions().iter().any(|e| e.fs == "bulbasaur" && e.ts == "ivysaur"));
        assert_eq!(evolution_forms("bulbasaur", "Normal"), vec![("ivysaur", "Normal"), ("venusaur", "Normal")]);
        assert_eq!(percent(100.0), "100%");
        assert_eq!(percent(0.0), "—");
        assert_eq!(percent(33.333), "33.34%");
    }
}

#[cfg(test)]
mod aspects_seen_test {
    #[test]
    fn exempts_and_requires() {
        let seen: serde_json::Map<String, serde_json::Value> = serde_json::from_str(r#"{"cobblemon:x":{"aspects":["foo"]}}"#).unwrap();
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(super::aspects_seen(&seen, "x", &a(&["galarian", "shiny", "male", "foo"])));
        assert!(!super::aspects_seen(&seen, "x", &a(&["bar"])));
        assert!(super::aspects_seen(&serde_json::Map::new(), "x", &[]));
    }
}
