//! An opt-in view inside the existing Pokédex. Only the server samples the zone.
use cobblemon::battle_api::ui::style;
use super::conditions;
use super::look::Frame;
use super::filter::{Filter, STATS, TIERS, TYPES};
use cobblemon::battle_api::ui::hovered;
use cobblemon::explorer_api::{self as api, Panel as PanelApi, Reply, config, enabled};
use mod_api::{ClientHost, DrawContext, Hand, ServerHost, Text};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

fn tr(key: &str) -> Text {
    Text::translate(key, vec![])
}

// The checkspawn command returns opaque detail IDs. Resolve them through the actual
// member table so a mixed herd is never counted as a solitary spawn.
fn herd_key(name: &str) -> Option<String> {
    static KEYS: std::sync::OnceLock<HashMap<&'static str, String>> = std::sync::OnceLock::new();
    let keys = KEYS.get_or_init(|| {
        api::spawn_details()
            .iter()
            .filter_map(|d| {
                let id = d["n"].as_str()?;
                let mut members = Vec::new();
                let mut alpha = false;
                for member in d["h"].as_array()? {
                    let mut props = member[0].as_str()?.split_whitespace();
                    let species = props.next()?;
                    if !members.contains(&species) {
                        members.push(species);
                    }
                    alpha |= props.any(|v| v == "alpha=true");
                }
                if members.is_empty() {
                    return None;
                }
                let kind = if alpha { "alpha" } else { "herd" };
                Some((id, format!("#{kind}:{}", members.join(","))))
            })
            .collect()
    });
    keys.get(name).cloned()
}

fn display_key(key: &str) -> Text {
    if key.is_empty() {
        return tr("cobblemon.explorer.empty");
    }
    if key == HIDDEN {
        return Text::literal("???");
    }
    let Some(group) = key.strip_prefix('#') else {
        return tr(key);
    };
    let Some((kind, members)) = group.split_once(':') else {
        return tr("cobblemon.explorer.herd");
    };
    let mut names = members.split(',');
    let first = names.next().unwrap_or_default();
    let mut label = tr(&format!("cobblemon.species.{first}.name"));
    if let Some(second) = names.next() {
        label = label
            .append(Text::literal(" / "))
            .append(tr(&format!("cobblemon.species.{second}.name")));
        let rest = names.count();
        if rest > 0 {
            label = label.append(Text::literal(format!(" +{rest}")));
        }
    }
    let suffix = if kind == "alpha" {
        "cobblemon.explorer.alpha"
    } else {
        "cobblemon.explorer.herd"
    };
    label.append(Text::literal(" · ")).append(tr(suffix))
}

fn tier_label(tier: &str) -> Text {
    match tier {
        "common" | "uncommon" | "rare" | "ultra-rare" | "boss" => {
            tr(&format!("cobblemon.explorer.tier.{tier}"))
        }
        _ => Text::literal(tier),
    }
}

/// The name of a spawn the server keeps to itself.
const HIDDEN: &str = "?";

/// The species behind a row's name: one, or a herd's members.
fn members(key: &str) -> Vec<&str> {
    if let Some(id) = key
        .strip_prefix("cobblemon.species.")
        .and_then(|k| k.strip_suffix(".name"))
    {
        return vec![id];
    }
    key.strip_prefix('#')
        .and_then(|k| k.split_once(':'))
        .map_or(vec![], |(_, list)| list.split(',').collect())
}

#[derive(Clone, Copy)]
struct Secrecy {
    names: bool,
    conditions: bool,
    natural: bool,
    herd: i32,
}

/// Turns weights into rows the player may see: name, percentage, conditions, knowledge.
fn reveal(
    details: Vec<(String, f64, Vec<Value>)>,
    records: &api::Records,
    rule: Secrecy,
) -> Vec<Value> {
    let mut sources: HashMap<String, Vec<Value>> = HashMap::new();
    let mut weights = Vec::new();
    for (name, weight, found) in details {
        let key = name.strip_prefix('#').and_then(herd_key).unwrap_or(name);
        sources.entry(key.clone()).or_default().extend(found);
        weights.push((key, weight));
    }
    percentages(weights)
        .into_iter()
        .map(|(key, pct)| {
            let species = members(&key);
            let known = species
                .iter()
                .filter(|s| api::species_knowledge(records, s) > 0 || listed(records, s))
                .count();
            let met = species.is_empty() || known > 0 && known * 100 >= species.len() * rule.herd as usize;
            let level = species
                .iter()
                .map(|s| api::species_knowledge(records, s))
                .max()
                .unwrap_or(2);
            let shown = (met || !rule.conditions).then(|| {
                sources[&key]
                    .iter()
                    .take(4)
                    .map(|d| conditions::public(d, rule.natural))
                    .collect::<Vec<_>>()
            });
            let name = if met || !rule.names { key.as_str() } else { HIDDEN };
            json!([name, pct, shown, level])
        })
        .collect()
}

fn percentages(rows: Vec<(String, f64)>) -> Vec<(String, f64)> {
    let mut combined = std::collections::BTreeMap::new();
    for (name, weight) in rows {
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let key = name.strip_prefix('#').and_then(herd_key).unwrap_or(name);
        *combined.entry(key).or_insert(0.) += weight;
    }
    let mut rows: Vec<_> = combined.into_iter().collect();
    let total: f64 = rows.iter().map(|(_, w)| w).sum();
    if !total.is_finite() || total <= 0.0 {
        return vec![];
    }
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (_, w) in &mut rows {
        *w = *w / total * 100.0;
    }
    rows
}

fn bearing(delta: [f64; 3]) -> Option<(f64, String)> {
    bearing_within(delta, 32.0)
}

fn bearing_within([x, y, z]: [f64; 3], range: f64) -> Option<(f64, String)> {
    let distance = (x * x + y * y + z * z).sqrt();
    if !distance.is_finite() || distance > range {
        return None;
    }
    let sector = (x.atan2(-z) / std::f64::consts::FRAC_PI_4).round() as i32;
    let dir = if x.hypot(z) < 0.5 {
        "·"
    } else {
        ["N", "NE", "E", "SE", "S", "SW", "W", "NW"][sector.rem_euclid(8) as usize]
    };
    let height = if y > 2.0 {
        "↑"
    } else if y < -2.0 {
        "↓"
    } else {
        ""
    };
    Some((distance, format!("{dir}{height} {distance:.0}m")))
}

fn pointer([vx, _, vz]: [f64; 3], [x, _, z]: [f64; 3]) -> &'static str {
    if vx.hypot(vz) < 0.001 || x.hypot(z) < 0.5 {
        return "·";
    }
    let angle = (vx * z - vz * x).atan2(vx * x + vz * z);
    let i = (angle / std::f64::consts::FRAC_PI_4).round() as i32;
    ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"][i.rem_euclid(8) as usize]
}

/// How much a Pokémon is worth pointing out first in a search.
fn score(info: &Value, weights: &str) -> f64 {
    let weight = |name: &str| {
        weights
            .split(',')
            .filter_map(|w| w.split_once('='))
            .find(|(k, _)| k.trim() == name)
            .and_then(|(_, v)| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let mut total = info["perfect"].as_f64().unwrap_or(0.0) * weight("ivs");
    for (on, name) in [
        (info["shiny"] == true, "shiny"),
        (info["hidden"] == true, "ability"),
        (info["egg"].is_string(), "egg"),
    ] {
        if on {
            total += weight(name);
        }
    }
    total
}

/// Species to the tiers they can spawn in around the player, kept for a while: the zone sample is not free.
fn nearby_tiers(
    host: &dyn ServerHost,
    player: u128,
    level: mod_api::LevelRef,
    pos: [f64; 3],
) -> HashMap<String, Vec<&'static str>> {
    type Kept = HashMap<u128, (Instant, HashMap<String, Vec<&'static str>>)>;
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    const TTL: Duration = Duration::from_secs(15);
    let Ok(mut guard) = KEPT.lock() else {
        return HashMap::new();
    };
    let kept = guard.get_or_insert_default();
    kept.retain(|_, (t, _)| t.elapsed() < TTL);
    kept.entry(player)
        .or_insert_with(|| {
            let mut found: HashMap<String, Vec<&'static str>> = HashMap::new();
            for (tier, rows) in api::local_details(host, level, pos) {
                for (name, _, _) in rows {
                    let key = name.strip_prefix('#').and_then(herd_key).unwrap_or(name);
                    for species in members(&key) {
                        let tiers = found.entry(species.to_owned()).or_default();
                        if !tiers.contains(&tier) {
                            tiers.push(tier);
                        }
                    }
                }
            }
            (Instant::now(), found)
        })
        .1
        .clone()
}

/// `wanted` is a search: only these species (or any, when empty), the best one first.
fn radar(
    host: &mut dyn ServerHost,
    level: mod_api::LevelRef,
    pos: [f64; 3],
    view: [f64; 3],
    records: &api::Records,
    wanted: Option<&str>,
    tiers: &HashMap<String, Vec<&'static str>>,
) -> Value {
    let cfg = config::get();
    let wide = cfg.navRadarWidth.clamp(8, 64) as f64;
    let tall = cfg.navRadarHeight.clamp(8, 64) as f64;
    let half = [wide, tall, wide];
    let mut hits = Vec::new();
    for e in level
        .entities_in(
            &*host,
            std::array::from_fn(|i| pos[i] - half[i]),
            std::array::from_fn(|i| pos[i] + half[i]),
        )
        .unwrap_or_default()
    {
        let Some(kind) = e.kind(&*host).map(|k| k.id(&*host)) else {
            continue;
        };
        let Some(id) = kind.strip_prefix("cobblemon:") else {
            continue;
        };
        if wanted.is_some_and(|w| !w.is_empty() && !w.split(',').any(|s| s == id))
            || e.is_alive(&*host) != Some(true)
            || !e
                .tags(&*host)
                .is_some_and(|tags| api::wild_candidate(id, e.id(), &tags))
        {
            continue;
        }
        let Some(target) = e.position(&*host) else {
            continue;
        };
        let delta: [f64; 3] = std::array::from_fn(|i| target[i] - pos[i]);
        if delta[1].abs() > tall {
            continue;
        }
        if let Some((dist, label)) = bearing_within(delta, wide.max(tall)) {
            hits.push((dist, label, delta, target, e.id(), id.to_owned()));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits.truncate(64);
    let mut rows: Vec<_> = hits
        .into_iter()
        .map(|(dist, label, delta, target, entity, id)| {
            let info = api::wild_info(host, entity).unwrap_or(Value::Null);
            let rank = wanted.map_or(0.0, |_| score(&info, &cfg.navFindWeights));
            let row = json!([
                format!("cobblemon.species.{id}.name"),
                format!("{} {label}", pointer(view, delta)),
                entity,
                target,
                info,
                api::species_knowledge(records, &id),
                tiers.get(&id)
            ]);
            (rank, dist, row)
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
    let rows: Vec<_> = rows.into_iter().map(|r| r.2).collect();
    json!([[format!("{} m", wide as i32), rows]])
}

/// A search names its species and the radar may ask for spawn tiers: `find:eevee`, `radar:tiers`.
pub(super) fn survey(host: &mut dyn ServerHost, player: u128, request: &str) -> Option<Value> {
    let (mode, detail) = request.split_once(':').unwrap_or((request, ""));
    let entity = host.player(player)?.entity();
    let living = host.living(entity)?;
    if ![Hand::Main, Hand::Off].into_iter().any(|h| {
        living
            .hand_item(&*host, h)
            .is_some_and(|stack| allowed(&stack.item().id(&*host), mode))
    }) {
        return None;
    }
    let level = entity.level(&*host)?;
    let pos = entity.position(&*host)?;
    let live = matches!(mode, "radar" | "find");
    static LAST: Mutex<Option<HashMap<(u128, bool), Instant>>> = Mutex::new(None);
    {
        let mut guard = LAST.lock().ok()?;
        let recent = guard.get_or_insert_default();
        recent.retain(|_, t| t.elapsed() < Duration::from_secs(3));
        let key = (player, live);
        let delay = if live {
            Duration::from_millis(900)
        } else {
            Duration::from_secs(3)
        };
        if recent.get(&key).is_some_and(|t| t.elapsed() < delay) {
            return None;
        }
        recent.insert(key, Instant::now());
    }
    let records = api::records(host, player);
    let report = if live {
        let tiers = if mode == "radar" && detail == "tiers" {
            nearby_tiers(host, player, level, pos)
        } else {
            HashMap::new()
        };
        let view = entity.view_vector(&*host).unwrap_or_default();
        let wanted = (mode == "find").then_some(detail);
        radar(host, level, pos, view, &records, wanted, &tiers)
    } else {
        let cfg = config::get();
        let rule = Secrecy {
            names: cfg.navHideUnknown,
            conditions: cfg.navHideConditions,
            natural: cfg.navHideNatural,
            herd: cfg.navKnownHerd,
        };
        if mode == "fish" {
            let (equipped, forecast) = api::fishing(host, player, level, pos);
            let mut groups: Vec<_> = forecast
                .into_iter()
                .map(|(tier, rows)| {
                    let rows = rows
                        .into_iter()
                        .map(|(name, weight)| {
                            let found = fishing_details(&name, tier);
                            (name, weight, found)
                        })
                        .collect();
                    json!([tier, reveal(rows, &records, rule), equipped])
                })
                .collect();
            if groups.is_empty() {
                groups.push(json!(["4 m", [], equipped]));
            }
            Value::Array(groups)
        } else {
            Value::Array(
                api::local_details(host, level, pos)
                    .into_iter()
                    .map(|(tier, rows)| json!([tier, reveal(rows, &records, rule)]))
                    .collect(),
            )
        }
    };
    Some(super::explorer::decorate(host, level, pos, report))
}

fn fishing_details(name: &str, tier: &str) -> Vec<Value> {
    let species = members(name);
    api::spawn_details()
        .iter()
        .filter(|d| {
            d["p"] == "fishing"
                && d["b"] == tier
                && d["s"].as_str().is_some_and(|s| species.first() == Some(&s))
        })
        .cloned()
        .collect()
}

const RADAR_TTL: Duration = Duration::from_secs(4);
static SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    Main,
    Filter,
    Place,
}

/// What a click on a drawn area does.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    Row(usize),
    Tier,
    Lines(i32),
    /// The mode and page of a tab.
    Tab(&'static str, View),
    Search,
    Track,
    Toggle(String),
    Ev(&'static str),
    Clear,
    Shape,
}

pub(super) struct Panel {
    id: u64,
    mode: &'static str,
    /// The species of a search, comma separated; empty for the best Pokémon of any species.
    wanted: String,
    view: View,
    sent: bool,
    started: Instant,
    opened: Instant,
    /// The last radar scan before the filter.
    raw: Option<Value>,
    report: Option<Value>,
    filter: Filter,
    input: String,
    refused: bool,
    tier: usize,
    offset: usize,
    /// First detail line shown.
    scroll: usize,
    lines: usize,
    tracked: Option<(u32, String)>,
    fresh: Instant,
    case: String,
    hits: Vec<([f32; 4], Act)>,
    /// The overlay's place while it is being moved: x, y, scale, shape.
    place: [i32; 4],
    size: [f32; 2],
}

fn species_of(row: &Value) -> Vec<&str> {
    members(row[0].as_str().unwrap_or_default())
}

fn labelled(key: &str, value: Text) -> Text {
    tr(&format!("cobblemon.explorer.{key}"))
        .append(Text::literal(": "))
        .append(value)
}

fn colored(t: Text, color: &'static str) -> Text {
    t.with_style(style(false, false, Some(color)))
}

/// What a scanned Pokémon is, line by line.
fn card(info: &Value) -> Vec<Text> {
    if !info.is_object() {
        return vec![];
    }
    let mut out = Vec::new();
    let gender = match info["gender"].as_str() {
        Some("M") => " ♂",
        Some("F") => " ♀",
        _ => "",
    };
    let level = info["level"].as_u64().unwrap_or(0);
    out.push(labelled("level", Text::literal(format!("{level}{gender}"))));
    let perfect = info["perfect"].as_u64().unwrap_or(0).min(6) as usize;
    out.push(labelled(
        "potential",
        colored(
            Text::literal("★".repeat(perfect) + &"☆".repeat(6 - perfect)),
            "gold",
        ),
    ));
    for (key, color) in [("shiny", "gold"), ("alpha", "red")] {
        if info[key] == true {
            out.push(colored(tr(&format!("cobblemon.explorer.{key}")), color));
        }
    }
    let types: Vec<_> = info["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if let Some((first, rest)) = types.split_first() {
        let mut names = tr(&format!("cobblemon.type.{first}"));
        for t in rest {
            names = names
                .append(Text::literal(" / "))
                .append(tr(&format!("cobblemon.type.{t}")));
        }
        out.push(labelled("type", names));
    }
    if let Some(ability) = info["ability"].as_str().filter(|a| !a.is_empty()) {
        let mut name = tr(&format!("cobblemon.ability.{ability}"));
        if info["hidden"] == true {
            name = colored(name.append(Text::literal(" !")), "gold");
        }
        out.push(labelled("ability", name));
    }
    out.push(labelled(
        "egg_move",
        match info["egg"].as_str() {
            Some(id) => colored(
                tr(&format!("cobblemon.move.{id}")).append(Text::literal(" !")),
                "gold",
            ),
            None => Text::literal("—"),
        },
    ));
    if let Some((space, path)) = info["held"].as_str().and_then(|h| h.split_once(':')) {
        out.push(labelled("held", tr(&format!("item.{space}.{path}"))));
    }
    if let Some(size) = info["size"].as_str() {
        out.push(labelled("size", Text::literal(size.to_owned())));
    }
    let evs: Vec<_> = STATS
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let n = info["ev"][i].as_u64().filter(|n| *n > 0)?;
            Some((n, *s))
        })
        .collect();
    if !evs.is_empty() {
        let mut names = Text::literal("");
        for (i, (n, stat)) in evs.into_iter().enumerate() {
            names = names
                .append(Text::literal(format!("{}{n} ", if i > 0 { ", " } else { "" })))
                .append(tr(&format!("cobblemon.explorer.ev.{stat}")));
        }
        out.push(labelled("evs", names));
    }
    let labels: Vec<_> = info["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(4)
        .map(conditions::pretty)
        .collect();
    if !labels.is_empty() {
        out.push(labelled("labels", Text::literal(labels.join(", "))));
    }
    out
}

/// Slots of the list: five in a row, five rows on the page, as the Pokédex shows its entries.
const SLOTS: usize = 5;
const PAGE: usize = 5;

impl Panel {
    pub(super) fn new(mode: &'static str) -> Self {
        let cfg = config::get();
        Self {
            id: SERIAL.fetch_add(1, Ordering::Relaxed),
            mode,
            wanted: String::new(),
            view: View::Main,
            sent: false,
            started: Instant::now(),
            opened: Instant::now(),
            raw: None,
            report: None,
            filter: Filter::parse(&cfg.navFilter),
            input: String::new(),
            refused: false,
            tier: 0,
            offset: 0,
            scroll: 0,
            lines: 0,
            tracked: None,
            fresh: Instant::now(),
            case: "red".into(),
            hits: vec![],
            place: [
                cfg.navOverlayX,
                cfg.navOverlayY,
                cfg.navOverlayScale,
                cfg.navOverlayShape,
            ],
            size: [0.; 2],
        }
    }
    pub(super) fn colored(mut self, color: &str) -> Self {
        if !color.is_empty() {
            self.case = color.to_owned();
        }
        self
    }

    fn groups(&self) -> &[Value] {
        self.report
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn rows(&self) -> &[Value] {
        self.groups()
            .get(self.tier)
            .and_then(|g| g[1].as_array())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn selected(&self) -> Option<(u32, String)> {
        identity(self.rows().get(self.offset)?)
    }

    fn target(&self) -> Option<&Value> {
        let (id, name) = self.tracked.as_ref()?;
        self.rows()
            .iter()
            .find(|r| r[2].as_u64() == Some(*id as u64) && r[0].as_str() == Some(name.as_str()))
    }

    /// Radar and searches are scanned again and again.
    fn live(&self) -> bool {
        matches!(self.mode, "radar" | "find")
    }

    /// Shows the last scan through the filter. A search has its own.
    fn refilter(&mut self) {
        let mut report = self.raw.clone();
        if self.mode == "radar" {
            for group in report
                .as_mut()
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(rows) = group[1].as_array_mut() {
                    rows.retain(|r| self.filter.keeps(r));
                }
            }
        }
        self.report = report;
    }

    fn show(&mut self, mode: &'static str, view: View) {
        self.view = view;
        self.scroll = 0;
        if self.mode != mode {
            self.mode = mode;
            self.wanted.clear();
            self.restart();
        }
    }

    fn restart(&mut self) {
        self.id = SERIAL.fetch_add(1, Ordering::Relaxed);
        self.sent = false;
        self.opened = Instant::now();
        self.raw = None;
        self.report = None;
        self.tier = 0;
        self.offset = 0;
        self.scroll = 0;
        self.tracked = None;
    }

    /// From a spawn in the list to the ones already around.
    fn search(&mut self) -> bool {
        let Some(row) = self.rows().get(self.offset) else {
            return false;
        };
        // A request holds 128 bytes; a herd's first members always fit.
        let mut wanted = String::new();
        for species in species_of(row) {
            if wanted.len() + species.len() > 48 {
                break;
            }
            if !wanted.is_empty() {
                wanted.push(',');
            }
            wanted.push_str(species);
        }
        if self.mode != "title" || wanted.is_empty() {
            return false;
        }
        self.show("find", View::Main);
        self.wanted = wanted;
        true
    }

    fn tabs(&self) -> &'static [(&'static str, &'static str, View)] {
        match self.mode {
            "title" | "find" => &[("title", "title", View::Main), ("find", "find", View::Main)],
            "radar" => &[
                ("radar", "radar", View::Main),
                ("filter", "radar", View::Filter),
                ("place", "radar", View::Place),
            ],
            _ => &[],
        }
    }

    fn select(&mut self, index: usize) {
        self.offset = index.min(self.rows().len().saturating_sub(1));
        self.scroll = 0;
    }

    fn save(&mut self, host: &dyn ClientHost) {
        let (filter, [x, y, scale, shape]) = (self.filter.text(), self.place);
        let cfg = config::get();
        if cfg.navFilter == filter
            && [cfg.navOverlayX, cfg.navOverlayY, cfg.navOverlayScale, cfg.navOverlayShape]
                == self.place
        {
            return;
        }
        config::update(host.config_files(), |c| {
            c.navFilter = filter;
            c.navOverlayX = x;
            c.navOverlayY = y;
            c.navOverlayScale = scale;
            c.navOverlayShape = shape;
        });
    }

    /// Takes what was typed as a filter term.
    fn enter(&mut self) {
        let word = std::mem::take(&mut self.input);
        if word.trim().is_empty() {
            return;
        }
        self.refused = !self.filter.add(&word);
        if self.refused {
            self.input = word;
        }
        self.refilter();
    }

    fn act(&mut self, host: &dyn ClientHost, act: Act) -> Reply {
        match act {
            Act::Row(i) => self.select(i),
            Act::Tier => PanelApi::next(self),
            Act::Lines(by) => self.read(by),
            Act::Tab(mode, view) => {
                self.save(host);
                self.show(mode, view);
            }
            Act::Search => {
                self.search();
            }
            Act::Track => return Reply::Track,
            Act::Shape => self.place[3] = (self.place[3] + 1) % 3,
            Act::Toggle(_) | Act::Ev(_) | Act::Clear => {
                match act {
                    Act::Toggle(word) => self.filter.toggle(&word),
                    Act::Ev(stat) => self.filter.toggle_ev(stat),
                    _ => self.filter.clear(),
                }
                self.refilter();
                self.save(host);
            }
        }
        Reply::Used
    }

    /// Moves the text of the detail page.
    fn read(&mut self, by: i32) {
        self.scroll = self.scroll.saturating_add_signed(by as isize).min(self.lines.saturating_sub(1));
    }

    fn hit(&mut self, f: &Frame, r: [f32; 4], act: Act) {
        self.hits.push((f.rect(r), act));
    }

    /// The pages of this device in the bar under the right page.
    fn draw_tabs(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, f: &Frame) {
        let tabs = self.tabs();
        let w = 137. / tabs.len().max(1) as f32;
        for (i, &(name, mode, view)) in tabs.iter().enumerate() {
            let on = mode == self.mode && view == self.view;
            let icon = match name {
                "title" => "tab_info",
                "radar" => "tab_locations",
                "find" => "tab_species",
                "filter" => "tab_stats",
                _ => "tab_size",
            };
            let x = 181. + w * i as f32;
            f.icon(d, icon, [16., 16.], [x + 4., 181.5], on);
            f.text(host, d, tr(&format!("cobblemon.explorer.{name}")), [x + 14., 183.], 0.75, w - 17.);
            if on {
                f.tex(d, "pokedex/select_arrow", [0., 0., 12., 6.], [x + 5., 177., 6., 3.]);
            }
            self.hit(f, [x, 180., w, 11.], Act::Tab(mode, view));
        }
    }

    /// A section of filter terms under one of the Pokédex's bars; returns where the next one starts.
    fn section(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, f: &Frame, title: &str, [x, y]: [f32; 2], items: Vec<(Text, bool, Act)>) -> f32 {
        f.tex(d, "pokedex/pokedex_screen_bar_category", [0., 0., 139., 11.], [x, y, 139., 9.]);
        f.text(host, d, tr(&format!("cobblemon.explorer.{title}")), [x + 4., y + 1.5], 0.75, 131.);
        let (mut cx, mut cy) = (x, y + 10.);
        for (label, on, act) in items {
            let icon = match &act {
                Act::Toggle(word) => word.strip_prefix("type:").map(str::to_owned),
                _ => None,
            };
            let pad = if icon.is_some() { 10. } else { 0. };
            let width = host.text_width(&label).unwrap_or(8) as f32;
            let w = if pad > 0. { 45.6 } else { (width * 0.6 + 8.).min(139.) };
            if cx + w > x + 139.5 && cx > x {
                cx = x;
                cy += 12.;
            }
            let r = [cx, cy, w, 11.];
            f.slot(d, r, on);
            if let Some(t) = icon {
                f.type_icon(d, &t, [cx + 1.5, cy + 1.], 9.);
            }
            let room = w - pad - 5.;
            f.text(host, d, label, [cx + 4. + pad, cy + 3.3], 0.6, room);
            self.hit(f, r, act);
            cx += w + 1.;
        }
        cy + 13.
    }

    fn draw_filter(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, f: &Frame) {
        f.dex(d, "pokedex_screen_bar_search", [139., 11.], [26., 28.]);
        f.icon(d, "search_icon", [14., 14.], [29., 30.], false);
        let shown = if self.input.is_empty() {
            tr("cobblemon.explorer.filter.type_here")
        } else {
            let t = Text::literal(format!("{}_", self.input));
            if self.refused { colored(t, "red") } else { t }
        };
        f.text(host, d, shown, [39., 30.], 0.75, 122.);
        let now = self.filter.clone();
        let word = |label: Text, word: &str| (label, now.has(word), Act::Toggle(word.to_owned()));
        let traits = ["shiny", "alpha", "uncaught"].map(|t| word(tr(&format!("cobblemon.explorer.{t}")), t));
        let mut y = self.section(host, d, f, "filter.look", [26., 41.], traits.into());
        let genders = [("male", "gender:m"), ("female", "gender:f"), ("genderless", "gender:n")]
            .map(|(k, w)| word(tr(&format!("cobblemon.gender.{k}")), w));
        y = self.section(host, d, f, "filter.gender", [26., y], genders.into());
        let sizes = ["XS", "S", "M", "L", "XL"].map(|s| word(Text::literal(s), &format!("size:{}", s.to_lowercase())));
        y = self.section(host, d, f, "size", [26., y], sizes.into());
        let evs = STATS.map(|s| (tr(&format!("cobblemon.explorer.ev.{s}")), now.has_ev(s), Act::Ev(s)));
        y = self.section(host, d, f, "evs", [26., y], evs.into());
        let tiers = TIERS.map(|t| word(tier_label(t), &format!("tier:{t}")));
        self.section(host, d, f, "filter.tier", [26., y], tiers.into());
        let types = TYPES.map(|t| word(tr(&format!("cobblemon.type.{t}")), &format!("type:{t}")));
        let y = self.section(host, d, f, "type", [180., 28.], types.into());
        let mut chips: Vec<_> = self.filter.words().iter()
            .map(|w| (Text::literal(format!("{w} ×")), true, Act::Toggle(w.clone())))
            .collect();
        let clear = if chips.is_empty() { "filter.everything" } else { "filter.clear" };
        let shown = chips.len().saturating_sub(6);
        chips.drain(..shown);
        chips.push((tr(&format!("cobblemon.explorer.{clear}")), false, Act::Clear));
        self.section(host, d, f, "filter.tracking", [180., y], chips);
        f.dex(d, "pokedex_screen_bar_category", [139., 11.], [180., 180.]);
    }

    /// The right page: the selected Pokémon or spawn on the Pokédex's stage, and its lines.
    fn draw_detail(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, f: &Frame, records: &api::Records) {
        let (x, y) = (180., 28.);
        f.dex(d, "pokedex_screen_info_overlay", [139., 163.], [x, y]);
        f.dex(d, "pokedex_screen_info_viewport", [139., 70.], [x, y + 24.]);
        let ball = (self.opened.elapsed().as_millis() / 150 % 16) as f32;
        f.tex(d, "pokedex/pokedex_screen_poke_ball", [0., ball * 109. + 20., 109., 68.], [x + 15., y + 25., 109., 68.]);
        f.tex(d, "pokedex/platform_base", [0., 0., 113., 24.], [x + 13., y + 69., 113., 24.]);
        let row = self.rows().get(self.offset).cloned().unwrap_or(Value::Null);
        let (tx, ty) = (x, y + 107.);
        let details = row[2].as_array().cloned().unwrap_or_default();
        let species = species_of(&row).first().map(|s| s.to_string());
        let hidden = row[0] == HIDDEN;
        let types: Vec<String> = row[4]["types"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect();
        let stage = types.first().map(String::as_str).or_else(|| details.first().map(conditions::ground));
        if let Some(t) = stage {
            f.tex(d, &format!("pokedex/platform_base_{t}"), [0., 0., 113., 27.], [x + 13., y + 66., 113., 27.]);
        }
        f.icon(d, "platform_shadow", [90., 20.], [x + 47., y + 76.5], false);
        let knowledge = species.as_deref().map_or(0, |id| self.known(&row, id, records));
        if let Some(id) = species.as_deref().filter(|_| !hidden) {
            let aspects: Vec<String> = row[4]["aspects"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect();
            let shadow = config::get().navSilhouettes && knowledge < 2;
            api::portrait(d, id, &aspects, shadow, f.rect([x + 31.5, y + 25., 76., 67.]));
        } else {
            f.tex(d, "pokedex/platform_unknown", [0., 0., 390., 444.], [x + 50.5, y + 39., 39., 45.]);
        }
        let bar = if types.len() > 1 { "type_bar_double" } else { "type_bar" };
        f.dex(d, bar, [139., 25.], [x, y + 14.]);
        for (i, t) in types.iter().take(2).enumerate().rev() {
            f.type_icon(d, t, [x + 3. + 15. * i as f32, y + 17.], 18.);
        }
        if row.is_null() {
            f.big(host, d, tr("cobblemon.ui.pokedex.info.entry"), [tx + 9., ty - 10.], 120.);
            return;
        }
        let level = row[4]["level"].as_u64().map(|n| Text::literal(n.to_string()));
        f.big(host, d, level.unwrap_or_else(|| Text::literal("·")), [x + 3., y + 1.], 18.);
        f.ink(host, d, display_key(row[0].as_str().unwrap_or("")), [x + 26., y + 1.], 1., 100., true);
        if knowledge == 2 {
            f.icon(d, "caught_icon", [14., 14.], [x + 129., y + 2.], false);
        }
        let action = if self.mode == "title" && !hidden && species.is_some() {
            Some(("search", Act::Search))
        } else if self.live() {
            Some(("follow", Act::Track))
        } else {
            None
        };
        f.big(host, d, tr("cobblemon.ui.pokedex.info.entry"), [tx + 5., ty - 10.], 50.);
        if let Some((key, act)) = action {
            let r = [tx + 62., ty - 10.5, 75., 10.];
            f.button(host, d, tr(&format!("cobblemon.explorer.{key}")), r, true);
            self.hit(f, r, act);
        }
        let lines = if self.live() {
            card(&row[4])
        } else if row[2].is_null() {
            vec![tr("cobblemon.explorer.unknown")]
        } else {
            conditions::lines(&details)
        };
        const ROOM: usize = 7;
        self.lines = lines.len();
        self.scroll = self.scroll.min(lines.len().saturating_sub(ROOM));
        for (i, line) in lines.into_iter().skip(self.scroll).take(ROOM).enumerate() {
            f.ink(host, d, line, [tx + 5., ty + 2. + 5.7 * i as f32], 0.6, 122., false);
        }
        if self.lines > ROOM {
            f.tex(d, "pokedex/info_scrollbar_track", [0., 0., 8., 8.], [tx + 135., ty + 3., 1., 36.]);
            let size = (36. * ROOM as f32 / self.lines as f32).max(8.);
            let top = ty + 3. + (36. - size) * self.scroll as f32 / (self.lines - ROOM) as f32;
            f.tex(d, "pokedex/info_scrollbar_slide", [0., 0., 8., 8.], [tx + 134., top, 3., size]);
            self.hit(f, [tx, ty, 139., 21.], Act::Lines(-3));
            self.hit(f, [tx, ty + 21., 139., 21.], Act::Lines(3));
        }
    }

    /// 0 never met, 1 seen, 2 caught.
    fn known(&self, row: &Value, species: &str, records: &api::Records) -> u64 {
        let told = if self.live() { &row[5] } else { &row[3] };
        told.as_u64().unwrap_or_else(|| api::species_knowledge(records, species) as u64)
    }

    /// The left page: one slot for each entry, as the Pokédex lists its Pokémon.
    fn draw_slots(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, f: &Frame, records: &api::Records) {
        let count = self.rows().len();
        let rows = count.div_ceil(SLOTS);
        let first = (self.offset / SLOTS + 1).saturating_sub(PAGE);
        for i in first * SLOTS..count.min((first + PAGE) * SLOTS) {
            let row = self.rows()[i].clone();
            let r = [26. + 27. * (i % SLOTS) as f32, 42. + 27. * (i / SLOTS - first) as f32, 25., 25.];
            f.dex(d, "pokedex_slot", [25., 25.], [r[0], r[1]]);
            if i == self.offset {
                f.tex(d, "pokedex/slot_select", [0., 0., 25., 25.], r);
            }
            let key = row[0].as_str().unwrap_or("");
            let id = species_of(&row).first().map(|s| s.to_string()).filter(|_| key != HIDDEN);
            if let Some(id) = &id {
                let aspects: Vec<String> = row[4]["aspects"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect();
                let known = self.known(&row, id, records);
                let shadow = config::get().navSilhouettes && known < 2;
                api::portrait(d, id, &aspects, shadow, f.rect([r[0] + 1., r[1] + 1., 23., 22.]));
                if known == 2 {
                    f.icon(d, "caught_icon_small", [11., 11.], [r[0] + 18., r[1] + 1.5], false);
                } else if !key.starts_with('#') && listed(records, id) {
                    f.text(host, d, Text::literal("✓"), [r[0] + 18.5, r[1] + 1.5], 0.6, 6.);
                }
            } else {
                f.dex(d, "pokedex_slot_unknown", [8., 10.], [r[0] + 8.5, r[1] + 9.]);
            }
            let number = match (row[1].as_str(), row[1].as_f64().unwrap_or(0.)) {
                (Some(label), _) => label.to_owned(),
                (_, pct) if pct < 0.01 => "<0.01%".into(),
                (_, pct) if pct < 10. => format!("{pct:.2}%"),
                (_, pct) => format!("{pct:.1}%"),
            };
            f.text(host, d, Text::literal(number), [r[0] + 1.5, r[1] + 19.5], 0.6, 22.);
            for (key, mark, color, at) in [("shiny", "★", "yellow", 1.5), ("alpha", "α", "red", 7.5)] {
                if row[4][key] == true {
                    f.text(host, d, colored(Text::literal(mark), color), [r[0] + at, r[1] + 1.5], 0.6, 6.);
                }
            }
            self.hit(f, r, Act::Row(i));
        }
        if rows > PAGE {
            f.tex(d, "pokedex/scrollbar_track", [0., 0., 8., 8.], [162., 42., 3., 135.]);
            let size = (135. * PAGE as f32 / rows as f32).max(16.);
            let top = 42. + (135. - size) * first as f32 / (rows - PAGE) as f32;
            f.tex(d, "pokedex/scrollbar_slide", [0., 0., 8., 8.], [162., top, 3., size]);
        }
    }
}

/// The overlay's rectangle for a place in thousandths of the free screen.
fn overlay_rect([sw, sh]: [f32; 2], [x, y, scale, shape]: [i32; 4]) -> [f32; 4] {
    let s = scale.clamp(50, 200) as f32 / 100.;
    let [w, h] = [[62., 30.], [64., 76.], [124., 11.]][shape.clamp(0, 2) as usize];
    let (w, h) = (w * s, h * s);
    let at = |p: i32, free: f32| free.max(0.) * p.clamp(0, 1000) as f32 / 1000.;
    [at(x, sw - w), at(y, sh - h), w, h]
}

fn draw_overlay(host: &dyn ClientHost, d: &mut dyn DrawContext, place: [i32; 4], rows: &[Value], waiting: bool) -> Option<()> {
    let [x, y, w, h] = overlay_rect(d.size(), place);
    let s = place[2].clamp(50, 200) as f32 / 100.;
    let cfg = config::get();
    let me = host.local_player()?.entity();
    let (pos, [yaw, _]) = (me.position(host)?, me.rotation(host)?);
    let to = |row: &Value| -> Option<[f64; 3]> {
        let c = &row[3];
        Some([
            c[0].as_f64()? - pos[0],
            c[1].as_f64()? - pos[1],
            c[2].as_f64()? - pos[2],
        ])
    };
    let distance = |v: [f64; 3]| v[0].hypot(v[1]).hypot(v[2]);
    let nearest = rows
        .iter()
        .filter_map(|r| to(r).map(|v| (distance(v), r)))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let f = Frame::at(x, y, s);
    let name = |row: &Value| display_key(row[0].as_str().unwrap_or(""));
    let none = tr(if waiting { "cobblemon.explorer.wait" } else { "cobblemon.explorer.overlay.none" });
    let caption = match nearest {
        Some((far, row)) => name(row).append(Text::literal(format!("  {far:.0} m"))),
        None => none.clone(),
    };
    let reach = cfg.navRadarWidth.clamp(8, 64) as f64;
    match place[3] {
        1 => {
            f.dial(d, 64.);
            for row in rows {
                let Some(v) = to(row) else { continue };
                let Some([right, front, _]) = project(v, yaw as f64) else { continue };
                let far = (distance(v) / reach).min(1.) as f32 * 20.;
                let color = if row[4]["shiny"] == true {
                    0xffffe066
                } else if row[4]["alpha"] == true {
                    0xffff6060
                } else {
                    0xffffffff
                };
                let (px, py) = (32. + right * far, 32. - front * far);
                f.fill(d, [px - 2., py - 2., 4., 4.], 0xff2d2d2d);
                f.fill(d, [px - 1.5, py - 1.5, 3., 3.], color);
                if cfg.navRadarNames {
                    f.text(host, d, name(row), [px + 3., py - 2.], 0.45, 30.);
                }
            }
            f.strip(host, d, caption, [0., 65.], 64.);
        }
        2 => {
            let count = if rows.is_empty() { String::new() } else { format!("{} · ", rows.len()) };
            f.strip(host, d, Text::literal(count).append(caption), [0., 0.], 124.);
        }
        _ => {
            // The team's box: portrait, name, and the bar that tells how close the nearest one is.
            let turned = x + w / 2. > d.size()[0] / 2.;
            let side = |at: f32, width: f32| if turned { 62. - at - width } else { at };
            let portrait = [side(22., 21.), 2., 21., 21.];
            f.tex(d, "party/party_slot_portrait_background", [0., 0., 21., 21.], portrait);
            // Light behind it: an uncaught Pokémon is a black shape.
            f.fill(d, portrait, 0xff6aa3b2);
            if let Some(species) = nearest.and_then(|(_, row)| species_of(row).first().map(|s| s.to_string())) {
                let known = nearest.and_then(|(_, r)| r[5].as_u64()) == Some(2);
                api::portrait(d, &species, &[], cfg.navSilhouettes && !known, f.rect([portrait[0] - 5., -6.5, 31., 29.5]));
            } else {
                f.dex(d, "pokedex_slot_unknown", [8., 10.], [portrait[0] + 6.5, 8.]);
            }
            f.team_box(d, turned);
            let left = side(2.5, 19.);
            f.text(host, d, Text::literal(format!("×{}", rows.len())), [left, 5.], 0.6, 19.);
            if let Some((far, row)) = nearest {
                f.text(host, d, Text::literal(format!("{far:.0} m")), [left, 16.], 0.5, 11.);
                if let Some(v) = to(row) {
                    let look = [-(yaw as f64).to_radians().sin(), 0., (yaw as f64).to_radians().cos()];
                    f.text(host, d, Text::literal(pointer(look, v)), [left + 12.5, 15.], 0.75, 6.);
                }
                let close = (1. - far / reach).clamp(0.05, 1.) as f32 * 18.;
                f.fill(d, [side(46., 2.), 23. - close, 2., close], 0xff44cc44);
            }
            f.text(host, d, nearest.map_or(none, |(_, row)| name(row)), [side(2.5, 50.), 25.], 0.5, 50.);
        }
    }
    Some(())
}

impl PanelApi for Panel {
    fn scan(&self) -> (u64, Instant) {
        (self.id, self.started)
    }
    fn tracked(&self) -> Option<&(u32, String)> {
        self.tracked.as_ref()
    }

    fn pending(&mut self) -> Option<Vec<u8>> {
        // A null reply (e.g. no finder in hand) must not leave the last
        // locations selectable forever while the foreground panel is open.
        if self.live()
            && self.report.as_ref().is_some_and(Value::is_array)
            && self.fresh.elapsed() >= RADAR_TTL
        {
            self.raw = Some(Value::Null);
            self.report = Some(Value::Null);
            self.tracked = None;
            self.offset = 0;
        }
        if self.sent {
            let wait = Duration::from_millis(if self.live() { 1200 } else { 3300 });
            // An area is asked for again only while nothing came back.
            if self.started.elapsed() < wait || !self.live() && self.report.is_some() {
                return None;
            }
            self.id = SERIAL.fetch_add(1, Ordering::Relaxed);
        }
        self.sent = true;
        self.started = Instant::now();
        let mode = match self.mode {
            "find" => format!("find:{}", self.wanted),
            "radar" if self.filter.needs_tiers() => "radar:tiers".into(),
            mode => mode.into(),
        };
        Some(
            json!({"op":"habitat","request":self.id,"mode":mode})
                .to_string()
                .into_bytes(),
        )
    }
    fn receive(&mut self, id: Option<u64>, v: &Value) {
        if id != Some(self.id) || v.is_null() || self.report.is_some() && !self.live() {
            return;
        }
        let selected = self.selected();
        self.raw = Some(v.clone());
        self.refilter();
        if self.live() {
            if let Some(index) = self
                .rows()
                .iter()
                .position(|r| identity(r).is_some_and(|id| Some(id) == selected))
            {
                self.offset = index;
            }
            if self.tracked.is_some() && self.target().is_none() {
                self.tracked = None;
            }
            self.fresh = Instant::now();
        }
        self.offset = self.offset.min(self.rows().len().saturating_sub(1));
    }
    fn mirror_scan(&mut self, panel: &dyn PanelApi, request: Option<u64>, response: &Value) {
        // The foreground finder owns the radar channel while open. Keep the
        // previous target alive without issuing a second request.
        let (id, started) = panel.scan();
        if panel.radar_panel() && request == Some(id) && !response.is_null() {
            self.id = id;
            self.started = started;
            self.sent = true;
            self.receive(request, response);
        }
    }

    fn next(&mut self) {
        self.tier = (self.tier + 1) % self.groups().len().max(1);
        self.select(0);
    }
    fn step(&mut self, down: bool) {
        if self.view == View::Place {
            let step = if down { -5 } else { 5 };
            self.place[2] = (self.place[2] + step).clamp(50, 200);
            return;
        }
        self.select(if down {
            self.offset + 1
        } else {
            self.offset.saturating_sub(1)
        });
    }

    fn typed(&mut self, ch: char) {
        if self.view == View::Filter && self.input.chars().count() < 40 && ch != ',' {
            self.input.push(ch);
            self.refused = false;
        }
    }

    fn key(&mut self, host: &dyn ClientHost, key: &str) -> Reply {
        let key = key.strip_prefix("key.keyboard.").unwrap_or(key);
        if key == "tab" && !self.tabs().is_empty() {
            let tabs = self.tabs();
            let now = tabs
                .iter()
                .position(|t| t.1 == self.mode && t.2 == self.view)
                .unwrap_or(0);
            let (_, mode, view) = tabs[(now + 1) % tabs.len()];
            return self.act(host, Act::Tab(mode, view));
        }
        match (self.view, key) {
            (View::Main, "left") => self.select(self.offset.saturating_sub(1)),
            (View::Main, "right") => self.select(self.offset + 1),
            (View::Main, "up") => self.select(self.offset.saturating_sub(SLOTS)),
            (View::Main, "down") => self.select(self.offset + SLOTS),
            (View::Main, "pageup" | "page.up") => self.read(-3),
            (View::Main, "pagedown" | "page.down") => self.read(3),
            (View::Main, "enter" | "keypad.enter") if self.mode == "title" => {
                self.search();
            }
            (View::Main, _) => return Reply::Ignored,
            (_, "escape") => {
                self.save(host);
                self.view = View::Main;
            }
            (View::Filter, "enter" | "keypad.enter") => {
                self.enter();
                self.save(host);
            }
            (View::Filter, "backspace") => {
                self.refused = false;
                if self.input.pop().is_none() {
                    if let Some(last) = self.filter.words().last().cloned() {
                        self.filter.remove(&last);
                        self.refilter();
                        self.save(host);
                    }
                }
            }
            (View::Place, "enter" | "keypad.enter") => {
                self.save(host);
                self.view = View::Main;
            }
            (View::Place, "s") => self.place[3] = (self.place[3] + 1) % 3,
            (View::Place, "left" | "right" | "up" | "down") => {
                let (axis, step) = match key {
                    "left" => (0, -10),
                    "right" => (0, 10),
                    "up" => (1, -10),
                    _ => (1, 10),
                };
                self.place[axis] = (self.place[axis] + step).clamp(0, 1000);
            }
            _ => {}
        }
        Reply::Used
    }

    fn click(&mut self, host: &dyn ClientHost, mouse: [f32; 2]) -> Reply {
        let hit = self.hits.iter().rev().find(|(r, _)| hovered(mouse, *r));
        if let Some(act) = hit.map(|h| h.1.clone()) {
            return self.act(host, act);
        }
        if self.view == View::Place {
            let [_, _, w, h] = overlay_rect(self.size, self.place);
            for (i, (free, half)) in [(self.size[0] - w, w / 2.), (self.size[1] - h, h / 2.)]
                .into_iter()
                .enumerate()
            {
                if free > 0. {
                    self.place[i] = (((mouse[i] - half) / free) * 1000.).clamp(0., 1000.) as i32;
                }
            }
        }
        Reply::Used
    }

    fn draw(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, records: &api::Records) {
        self.size = d.size();
        self.hits.clear();
        let [sw, sh] = self.size;
        if self.view == View::Place {
            let _ = draw_overlay(host, d, self.place, self.rows(), false);
            let f = Frame::at((sw - 220.) / 2., sh / 2. - 20., 1.);
            let [px, py, scale, shape] = self.place;
            let state = Text::literal(format!("X {}% · Y {}% · {scale}% · {}/3", px / 10, py / 10, shape + 1));
            f.strip(host, d, tr("cobblemon.explorer.place.help"), [0., 0.], 220.);
            f.strip(host, d, state, [40., 13.], 140.);
            for (key, x, act) in [("place.shape", 40., Act::Shape), ("radar", 112., Act::Tab("radar", View::Main))] {
                let r = [x, 27., 68., 13.];
                f.button(host, d, tr(&format!("cobblemon.explorer.{key}")), r, true);
                self.hit(&f, r, act);
            }
            return;
        }
        let f = Frame::case(self.size);
        f.draw_case(d, &self.case);
        f.icon(d, if self.view == View::Filter { "filter_icon" } else { "globe_icon" }, [14., 14.], [26., 15.], false);
        let many = self.groups().len() > 1 && self.view == View::Main;
        f.big(host, d, tr(&format!("cobblemon.explorer.{}", self.mode)), [36., 14.], if many { 56. } else { 64. });
        if self.view == View::Filter {
            self.draw_filter(host, d, &f);
            let found = tr("cobblemon.explorer.filter.matches").append(Text::literal(format!(": {}", self.rows().len())));
            f.text(host, d, found, [252., 15.], 0.8, 66.);
            self.draw_tabs(host, d, &f);
            f.text(host, d, tr("cobblemon.explorer.filter.help"), [15., 209.], 0.8, 315.);
            return;
        }
        let group = self.groups().get(self.tier).cloned();
        self.draw_detail(host, d, &f, records);
        f.dex(d, "pokedex_screen_bar_search", [139., 11.], [26., 28.]);
        f.dex(d, "pokedex_screen_bar_category", [139., 11.], [26., 180.]);
        f.icon(d, "category_icon", [14., 14.], [29., 182.], false);
        self.draw_tabs(host, d, &f);
        let Some(group) = group else {
            let key = if self.report.is_none() && self.opened.elapsed().as_secs() < 5 { "wait" } else { "retry" };
            f.text(host, d, tr(&format!("cobblemon.explorer.{key}")), [39., 182.], 0.75, 122.);
            return;
        };
        if let Some((name, rgb)) = group[3][0].as_str().zip(group[3][1].as_u64()) {
            f.fill(d, [252., 14.5, 3., 8.], 0xff000000 | (rgb as u32 & 0xffffff));
            f.text(host, d, Text::literal(name), [258., 15.5], 0.8, 62.);
        }
        f.icon(d, "search_icon", [14., 14.], [29., 30.], false);
        let heading = if self.live() {
            tr("cobblemon.explorer.overlay.found").append(Text::literal(format!(": {}", self.rows().len())))
        } else {
            tier_label(group[0].as_str().unwrap_or("")).append(Text::literal(format!("  {}/{}", self.tier + 1, self.groups().len())))
        };
        f.big(host, d, heading, [39., 29.], 110.);
        if many {
            for (tex, y) in [("arrow_up", 30.), ("arrow_down", 35.)] {
                f.icon(d, tex, [8., 6.], [157., y], false);
            }
            self.hit(&f, [26., 28., 139., 11.], Act::Tier);
        }
        if self.rows().is_empty() {
            let key = if self.live() { "cobblemon.explorer.overlay.none" } else { "cobblemon.command.checkspawns.nothing" };
            f.text(host, d, tr(key), [30., 48.], 0.8, 130.);
        }
        self.draw_slots(host, d, &f, records);
        let note = match self.mode {
            "fish" if group[2] == true => "equipped",
            "fish" => "rod",
            "radar" => "range",
            "find" => "best",
            _ => "relative",
        };
        f.text(host, d, tr(&format!("cobblemon.explorer.{note}")), [39., 182.], 0.75, 122.);
        let help = if self.live() { "track" } else { "help" };
        f.text(host, d, tr(&format!("cobblemon.explorer.{help}")), [15., 209.], 0.8, 315.);
    }

    fn radar_panel(&self) -> bool {
        self.mode == "radar"
    }
    fn track(&mut self, previous: Option<&dyn PanelApi>) -> bool {
        if !self.live() {
            return false;
        }
        let Some(key) = self.selected() else {
            return false;
        };
        self.tracked = (previous.and_then(|p| p.tracked()) != Some(&key)).then_some(key);
        true
    }

    fn active(&self) -> bool {
        self.tracked.is_some() && self.fresh.elapsed() < RADAR_TTL && enabled()
    }

    fn overlay(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, _: &api::Records) {
        if !enabled() || host.mod_screen().is_some() || api::battle_active() {
            return;
        }
        let cfg = config::get();
        let place = [cfg.navOverlayX, cfg.navOverlayY, cfg.navOverlayScale, cfg.navOverlayShape];
        let waiting = !self.report.as_ref().is_some_and(Value::is_array);
        let _ = draw_overlay(host, d, place, self.rows(), waiting);
    }

    fn guide(&self, host: &dyn ClientHost, d: &mut dyn DrawContext) -> Option<()> {
        if !self.active() || host.mod_screen().is_some() || api::battle_active() {
            return None;
        }
        let row = self.target()?;
        let me = host.local_player()?.entity();
        let pos = me.position(host)?;
        let coords = &row[3];
        let delta = [
            coords[0].as_f64()? - pos[0],
            coords[1].as_f64()? - pos[1],
            coords[2].as_f64()? - pos[2],
        ];
        let (distance, label) = bearing_within(delta, 128.)?;
        let [yaw, _] = me.rotation(host)?;
        let [w, h] = d.size();
        if w < 155. || h < 110. {
            return None;
        }
        let x = w - 104.;
        let y = (h * 0.36 + config::get().navArrowOffset as f32).clamp(0., h - 42.);
        let f = Frame::at(x, y, 1.);
        f.strip(host, d, tr(row[0].as_str()?), [34., 9.], 68.);
        f.strip(host, d, Text::literal(label), [34., 21.], 68.);
        f.dial(d, 42.);
        if distance >= 0.5 {
            arrow(d, [x + 21., y + 21.], project(delta, yaw as f64)?);
        } else {
            f.fill(d, [18., 18., 6., 6.], 0xffffffff);
        }
        Some(())
    }
}

#[test]
fn filters_apply_to_the_last_scan_at_once() {
    let mut p = Panel::new("radar");
    let row = |name: &str, id: u32, shiny: bool| {
        json!([format!("cobblemon.species.{name}.name"), "N 1m", id, [0, 0, 0], {"shiny": shiny}, 0, null])
    };
    p.receive(
        Some(p.id),
        &json!([["32 m", [row("pidgey", 1, false), row("eevee", 2, true)]]]),
    );
    assert_eq!(p.rows().len(), 2);
    p.filter.toggle("shiny");
    p.refilter();
    assert_eq!(p.selected().unwrap().0, 2);
    p.input = "pidgey".into();
    p.enter();
    assert_eq!((p.rows().len(), p.input.as_str()), (2, ""));
    p.input = "type:cheese".into();
    p.enter();
    assert!(p.refused && p.input == "type:cheese");
    p.filter.clear();
    p.refilter();
    assert_eq!(p.rows().len(), 2);
}

#[test]
fn searching_a_spawn_asks_for_its_species_only() {
    let mut p = Panel::new("title");
    p.pending().unwrap();
    p.receive(
        Some(p.id),
        &json!([["rare", [["#herd:pidgey,pidgeotto,pidgeot", 60], [HIDDEN, 40]]]]),
    );
    p.step(true);
    assert!(!p.search(), "a hidden spawn has no name to search");
    p.step(false);
    assert!(p.search());
    let packet = p.pending().unwrap();
    assert!(packet.len() <= 128);
    let packet: Value = serde_json::from_slice(&packet).unwrap();
    assert_eq!(packet["mode"], "find:pidgey,pidgeotto,pidgeot");
    // Even the longest herd stays inside the server's limit.
    for detail in api::spawn_details() {
        let Some(key) = detail["n"].as_str().and_then(herd_key) else { continue };
        let mut p = Panel::new("title");
        p.report = Some(json!([["rare", [[key, 100]]]]));
        assert!(p.search());
        p.id = u32::MAX as u64;
        assert!(p.pending().unwrap().len() <= 128);
    }
}

#[test]
fn unknown_spawns_follow_the_server_rules() {
    let mut records = api::Records::new();
    records.insert(
        "cobblemon:pidgey".into(),
        json!({"formRecords":{"normal":{"knowledge":"OWNED"}}}),
    );
    let spawns = || {
        let detail = json!({"p":"grounded","l":[1,2],"w":1,"c":[],"a":[]});
        ["pidgey", "eevee"]
            .map(|s| (format!("cobblemon.species.{s}.name"), 1.0, vec![detail.clone()]))
            .to_vec()
    };
    let open = Secrecy { names: false, conditions: false, natural: true, herd: 50 };
    let rows = reveal(spawns(), &records, open);
    assert!(rows.iter().all(|r| r[2].is_array() && r[0] != HIDDEN));
    let rows = reveal(spawns(), &records, Secrecy { names: true, conditions: true, ..open });
    let hidden: Vec<_> = rows.iter().filter(|r| r[0] == HIDDEN).collect();
    assert_eq!(hidden.len(), 1);
    assert!(hidden[0][2].is_null() && !json!(rows).to_string().contains("eevee"));
    // One known member of three is under half of the herd.
    let herd = || vec![("#pidgey-herd-1".to_owned(), 1.0, vec![])];
    let rule = Secrecy { names: true, ..open };
    assert_eq!(reveal(herd(), &records, rule)[0][0], HIDDEN);
    assert_ne!(reveal(herd(), &records, Secrecy { herd: 30, ..rule })[0][0], HIDDEN);
}

#[test]
fn best_pokemon_follow_the_configured_weights() {
    let shiny = json!({"shiny": true, "perfect": 0});
    let strong = json!({"perfect": 4, "hidden": true, "egg": "tackle"});
    let usual = "shiny=10,ivs=1,ability=2,egg=2";
    assert_eq!((score(&shiny, usual), score(&strong, usual)), (10.0, 8.0));
    assert!(score(&shiny, "shiny=1,ivs=1") < score(&strong, "shiny=1,ivs=1"));
    assert_eq!(score(&strong, "ivs=NaN,ability"), 0.0);
}

#[test]
fn overlay_stays_on_screen_everywhere() {
    for shape in 0..3 {
        for scale in [50, 100, 200] {
            for p in [0, 500, 1000] {
                let [x, y, w, h] = overlay_rect([427., 240.], [p, p, scale, shape]);
                assert!(x >= 0. && y >= 0. && x + w <= 427.1 && y + h <= 240.1);
            }
        }
    }
}

#[test]
fn relative_chances_include_empty_spawns() {
    let rows = percentages(vec![
        ("".into(), 1.0),
        ("first".into(), 3.0),
        ("bad".into(), f64::NAN),
    ]);
    assert_eq!(rows, vec![("first".into(), 75.0), ("".into(), 25.0)]);
    assert!(percentages(vec![("zero".into(), 0.0)]).is_empty());
}
#[test]
fn one_request_per_view_and_ignore_stale_replies() {
    let mut p = Panel::new("title");
    assert!(p.pending().unwrap().len() <= 128);
    assert!(p.pending().is_none());
    p.receive(Some(p.id + 1), &json!([]));
    assert!(p.report.is_none());
    p.receive(
        Some(p.id),
        &json!([["common", [["a", 55], ["b", 45]]], ["rare", []]]),
    );
    p.step(true);
    p.step(true);
    assert_eq!(p.offset, 1);
    p.next();
    assert_eq!(p.offset, 0);
    assert!(p.rows().is_empty());
    p.next();
    assert_eq!(p.rows().len(), 2);
}

#[test]
fn radar_directions_and_range() {
    for (delta, label) in [
        ([0., 0., -6.], "N 6m"),
        ([-3., 0., -3.], "NW 4m"),
        ([0., -3., 4.], "S↓ 5m"),
        ([32., 0., 0.], "E 32m"),
    ] {
        assert_eq!(bearing(delta).unwrap().1, label);
    }
    assert!(bearing([26., 0., 26.]).is_none());
    assert!(bearing([f64::NAN, 0., 0.]).is_none());
}

#[test]
fn fishing_and_radar_requests_are_distinct() {
    for mode in ["fish", "radar", "title"] {
        let mut panel = Panel::new(mode);
        let packet: Value = serde_json::from_slice(&panel.pending().unwrap()).unwrap();
        assert_eq!(packet["mode"], mode);
        assert!(panel.pending().is_none());
    }
}

#[test]
fn radar_tracks_heading_and_rejects_old_scan() {
    assert_eq!(pointer([0., 0., -1.], [1., 0., 0.]), "→");
    assert_eq!(pointer([0., 0., 1.], [1., 0., 0.]), "←");
    assert_eq!(pointer([1., 0., 0.], [1., 0., 0.]), "↑");
    let mut p = Panel::new("radar");
    let first = p.id;
    p.pending().unwrap();
    p.receive(Some(first), &json!([["32 m", [["a", "1m"], ["b", "2m"]]]]));
    p.step(true);
    p.started -= Duration::from_secs(2);
    assert!(p.pending().is_some());
    p.receive(Some(p.id), &json!([["32 m", []]]));
    p.receive(Some(first), &json!([["32 m", [["c", "1m"]]]]));
    assert!(p.rows().is_empty());
    assert_eq!(p.offset, 0);
}

/// Navigators beyond the seven Pokédex colours. The worn-out one is only a crafting part.
const NAVIGATORS: [&str; 12] = [
    "orange", "magenta", "light_blue", "lime", "gray", "light_gray", "cyan", "purple", "brown",
    "gholdengo", "netherite", "wanderer",
];

pub(super) fn holds_finder(host: &dyn ClientHost) -> bool {
    if !config::get().navOverlay || api::battle_active() {
        return false;
    }
    let Some(living) = host.local_player().and_then(|p| host.living(p.entity())) else {
        return false;
    };
    [Hand::Main, Hand::Off].into_iter().any(|h| {
        living
            .hand_item(host, h)
            .is_some_and(|s| variant(&s.item().id(host)).is_some_and(|v| v.0 == "radar"))
    })
}

pub(super) fn variant(item: &str) -> Option<(&'static str, &'static str)> {
    let id = item.strip_prefix("cobblemon_explorer:explorer_")?;
    let (kind, custom) = id.split_once('_').map_or((id, None), |(a, b)| (a, Some(b)));
    let (mode, default) = match kind {
        "navigator" => ("title", "green"),
        "finder" => ("radar", "red"),
        "fishing" if custom.is_none() => ("fish", "blue"),
        _ => return None,
    };
    let color = match custom {
        Some(c) if c != default => {
            let extra: &[&str] = if kind == "navigator" { &NAVIGATORS } else { &[] };
            api::COLORS.iter().chain(extra).copied().find(|&v| v == c)?
        }
        Some(_) => return None,
        None => default,
    };
    Some((mode, color))
}

fn allowed(item: &str, mode: &str) -> bool {
    matches!(mode, "title" | "find" | "fish" | "radar")
        && (api::is_pokedex(item)
            // A navigator also searches for what its list shows.
            || variant(item).is_some_and(|v| v.0 == mode || v.0 == "title" && mode == "find"))
}

fn identity(row: &Value) -> Option<(u32, String)> {
    Some((
        u32::try_from(row[2].as_u64()?).ok()?,
        row[0].as_str()?.to_owned(),
    ))
}

// Rotate a unit world-space vector into the player's horizontal frame.
// Orthographic projection onto a tilted compass preserves height.
fn project([x, y, z]: [f64; 3], yaw: f64) -> Option<[f32; 3]> {
    let length = x.hypot(y).hypot(z);
    if !length.is_finite() || !yaw.is_finite() || length < 1e-6 {
        return None;
    }
    let (s, c) = yaw.to_radians().sin_cos();
    Some([
        (-(c * x + s * z) / length) as f32,
        ((c * z - s * x) / length) as f32,
        (y / length) as f32,
    ])
}

fn arrow(d: &mut dyn DrawContext, [x, y]: [f32; 2], [r, f, u]: [f32; 3]) {
    let [dx, dy] = [r, -0.8 * f - 0.6 * u];
    let length = dx.hypot(dy);
    let (nx, ny) = if length < 0.001 {
        (1., 0.)
    } else {
        (-dy / length, dx / length)
    };
    let v = |axial: f32, side: f32, lift: f32| {
        [
            x + axial * dx + side * nx,
            y + axial * dy + side * ny - lift,
        ]
    };
    let tip = v(18., 0., 0.);
    let tail = v(-11., 0., 0.);
    let ridge = v(-4., 0., 3.);
    let left = v(-10., -7., 0.);
    let right = v(-10., 7., 0.);
    for (a, b, color) in [
        (tip, left, 0xff31bab1),
        (right, tip, 0xff8bffdb),
        (left, tail, 0xff289a99),
        (tail, right, 0xff51dcc6),
    ] {
        triangle(d, [a, b, ridge], color);
    }
}

fn triangle(d: &mut dyn DrawContext, pts: [[f32; 2]; 3], color: u32) {
    let mut sorted = pts;
    sorted.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let [a, b, c] = sorted;
    for y in a[1].ceil() as i32..c[1].ceil() as i32 {
        let y = y as f32;
        let at = |p: [f32; 2], q: [f32; 2]| p[0] + (q[0] - p[0]) * (y - p[1]) / (q[1] - p[1]);
        let first = at(a, c);
        let second = if y < b[1] { at(a, b) } else { at(b, c) };
        d.fill(
            [first.min(second), y, (first - second).abs().max(1.), 1.],
            color,
        );
    }
}

#[test]
fn explorer_device_permissions() {
    for (id, mode) in [
        ("navigator", "title"),
        ("finder", "radar"),
        ("fishing", "fish"),
    ] {
        let item = format!("cobblemon_explorer:explorer_{id}");
        for request in ["title", "radar", "fish"] {
            assert_eq!(allowed(&item, request), mode == request);
            assert!(allowed("cobblemon:pokedex_red", request));
        }
        assert!(!allowed(&item, "invalid"));
        assert!(!allowed("minecraft:paper", mode));
    }
}

#[test]
fn tracking_preserves_individual_and_expires_on_loss() {
    let mut panel = Panel::new("radar");
    panel.receive(
        Some(panel.id),
        &json!([[
            "32 m",
            [["a", "1m", 21, [1, 0, 0]], ["a", "2m", 42, [2, 0, 0]]]
        ]]),
    );
    panel.step(true);
    assert!(panel.track(None));
    panel.receive(
        Some(panel.id),
        &json!([[
            "32 m",
            [["a", "1m", 42, [1, 0, 0]], ["a", "2m", 21, [2, 0, 0]]]
        ]]),
    );
    assert_eq!(panel.offset, 0);
    assert_eq!(panel.target().unwrap()[2], 42);
    let mut next = Panel::new("radar");
    next.receive(Some(next.id), panel.report.as_ref().unwrap());
    assert!(next.track(Some(&panel)));
    assert!(next.tracked.is_none());
    panel.receive(
        Some(panel.id),
        &json!([["32 m", [["b", "1m", 42, [1, 0, 0]]]]]),
    );
    assert!(panel.tracked.is_none());
}

#[test]
fn explorer_3d_frame_resolves_heading_and_altitude() {
    assert_eq!(project([0., 0., 8.], 0.), Some([0., 1., 0.]));
    assert_eq!(project([0., -4., 0.], 0.), Some([0., 0., -1.]));
    let [right, front, height] = project([-3., 4., 0.], 90.).unwrap();
    assert!(right.abs() < 1e-6 && (front - 0.6).abs() < 1e-6 && (height - 0.8).abs() < 1e-6);
    assert!(project([0.; 3], 0.).is_none());
    assert!(project([f64::NAN; 3], 0.).is_none());
}

fn listed(records: &serde_json::Map<String, Value>, id: &str) -> bool {
    records
        .get(&format!("cobblemon:{id}"))
        .and_then(|rec| rec["explorerListed"].as_bool())
        .unwrap_or_else(|| api::species_knowledge(records, id) > 0)
}

// A catalogue override must never award a capture or alter dex progression.
fn mark(records: &mut serde_json::Map<String, Value>, id: &str, on: bool) {
    let rec = records
        .entry(format!("cobblemon:{id}"))
        .or_insert_with(|| json!({"aspects":[],"formRecords":{}}));
    rec["explorerListed"] = json!(on);
}

pub(super) fn catalogue(
    host: &mut dyn ServerHost,
    records: &mut api::Records,
    verb: &str,
    id: &str,
) -> (Text, bool) {
    let id = id.strip_prefix("cobblemon:").unwrap_or(id);
    let mut ids = api::species();
    if verb == "list" {
        ids.retain(|key| listed(records, key));
        ids.sort_unstable();
        for line in ids.chunks(12) {
            let _ = host.commands().feedback(Text::literal(line.join(", ")));
        }
        return (Text::literal(format!("Explorer · {}", ids.len())), false);
    }
    if id != "all" {
        ids.retain(|&key| key == id);
    }
    if ids.is_empty() || !matches!(verb, "grant" | "revoke") {
        return (Text::literal("Unknown catalogue entry"), false);
    }
    for key in &ids {
        mark(records, key, verb == "grant");
    }
    (
        Text::literal(format!("Explorer · {verb} · {}", ids.len())),
        true,
    )
}

#[test]
fn catalogue_does_not_grant_dex_knowledge() {
    let mut records = serde_json::Map::new();
    mark(&mut records, "pidgey", true);
    assert!(listed(&records, "pidgey"));
    assert_eq!(api::species_knowledge(&records, "pidgey"), 0);
    records.get_mut("cobblemon:pidgey").unwrap()["formRecords"] =
        json!({"normal":{"knowledge":"OWNED"}});
    mark(&mut records, "pidgey", false);
    assert!(!listed(&records, "pidgey"));
    assert_eq!(api::species_knowledge(&records, "pidgey"), 2);
}

#[test]
fn explorer_variants_match_native_devices() {
    for (kind, mode, base) in [("navigator", "title", "green"), ("finder", "radar", "red")] {
        for color in api::COLORS {
            let suffix = if color == base {
                String::new()
            } else {
                format!("_{color}")
            };
            let id = format!("cobblemon_explorer:explorer_{kind}{suffix}");
            assert_eq!(variant(&id), Some((mode, color)));
            assert!(allowed(&id, mode));
        }
    }
    for name in NAVIGATORS {
        let id = format!("cobblemon_explorer:explorer_navigator_{name}");
        assert_eq!(variant(&id), Some(("title", name)));
        assert!(variant(&id.replace("navigator", "finder")).is_none());
    }
    for id in [
        "navigator_old",
        "navigator_green",
        "finder_red",
        "finder_typo",
        "fishing_black",
        "navigator_",
    ] {
        assert!(variant(&format!("cobblemon_explorer:explorer_{id}")).is_none());
    }
}

#[test]
fn foreground_radar_keeps_background_tracking_current() {
    let mut active = Panel::new("radar");
    active.receive(
        Some(active.id),
        &json!([["32 m", [["a", "1m", 3, [1, 0, 0]]]]]),
    );
    assert!(active.track(None));
    let mut visible = Panel::new("radar");
    visible.pending().unwrap();
    let packet = json!([["32 m", [["a", "3m", 3, [3, 0, 0]]]]]);
    active.mirror_scan(&visible, Some(visible.id + 1), &packet);
    assert_eq!(active.target().unwrap()[1], "1m");
    active.mirror_scan(&visible, Some(visible.id), &packet);
    assert_eq!(active.target().unwrap()[1], "3m");
    assert!(active.pending().is_none());
    active.started -= Duration::from_secs(2);
    assert!(active.pending().is_some());
}

#[test]
fn explorer_resolves_herds_and_merges_equal_reports_only() {
    let rows = percentages(vec![
        ("#pidgey-herd-1".into(), 1.),
        ("#pidgey-herd-2".into(), 2.),
        ("cobblemon.species.pidgey.name".into(), 1.),
    ]);
    assert_eq!(
        rows,
        vec![
            ("#herd:pidgey,pidgeotto,pidgeot".into(), 75.),
            ("cobblemon.species.pidgey.name".into(), 25.)
        ]
    );
    assert_eq!(
        herd_key("sentret-herd-1").as_deref(),
        Some("#herd:sentret,furret")
    );
    assert!(
        herd_key("mareep-herd-1")
            .unwrap()
            .starts_with("#herd:mareep")
    );
    for detail in api::spawn_details() {
        if let Some(name) = detail["n"].as_str() {
            assert!(herd_key(name).is_some(), "{name}");
        }
    }
}

#[test]
fn stale_finder_drops_positions_and_recovers_after_new_scan() {
    let mut panel = Panel::new("radar");
    let report = json!([["32 m", [["a", "1m", 1], ["b", "2m", 2]]]]);
    panel.pending().unwrap();
    panel.receive(Some(panel.id), &report);
    panel.step(true);
    assert!(panel.track(None));
    panel.receive(Some(panel.id), &Value::Null);
    assert!(panel.target().is_some());
    panel.fresh -= RADAR_TTL;
    panel.started -= RADAR_TTL;
    panel.pending().unwrap();
    assert!(panel.rows().is_empty());
    assert!(panel.tracked.is_none());
    assert!(!panel.track(None));
    assert_eq!(panel.offset, 0);
    panel.receive(Some(panel.id), &report);
    assert_eq!(panel.rows().len(), 2);
    assert!(panel.tracked.is_none());
}
