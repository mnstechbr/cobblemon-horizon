//! Optional Battle+ information. The server counts only public field events.
//! Counting from the first active turn avoids guessing hidden duration modifiers.
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub(crate) struct Timeline {
    pub(crate) turn: u32,
    occupants: BTreeMap<String, String>,
    memory: BTreeMap<String, PublicSlot>,
    slots: BTreeMap<String, PublicSlot>,
    effects: BTreeMap<String, u32>,
    sides: BTreeMap<(u8, String), (u32, u32)>,
    /// The last abilities announced: running number, position and ability id.
    abilities: Vec<(u32, String, String)>,
    /// Gimmicks each actor ("p1") has spent.
    gimmicks: BTreeMap<String, Vec<&'static str>>,
}

const WEATHER: &[&str] = &["raindance", "sunnyday", "sandstorm", "snowscape", "hail"];
const TERRAIN: &[&str] = &[
    "electricterrain",
    "grassyterrain",
    "mistyterrain",
    "psychicterrain",
];
const ROOMS: &[&str] = &["trickroom", "magicroom", "wonderroom"];

include!("extra_roll.rs");

#[test]
fn timeline_announces_abilities_and_spent_gimmicks() {
    let mut t = Timeline::default();
    t.event(&["-ability", "p1a: x", "Intimidate", "boost"]);
    t.event(&["-weather", "Sandstorm", "[from] ability: Sand Stream", "[of] p2a: y"]);
    t.event(&["-immune", "p2b: z", "[from] ability: Levitate"]);
    t.event(&["-weather", "Sandstorm", "[upkeep]"]);
    let seen: Vec<_> = t.abilities.iter().map(|a| (a.0, a.1.as_str(), a.2.as_str())).collect();
    assert_eq!(seen, [(1, "p1a", "intimidate"), (2, "p2a", "sandstream"), (3, "p2b", "levitate")]);
    t.event(&["-damage", "p1a: x", "", "[from] ability: Rough Skin", "[of] p2a: y"]);
    t.event(&["-heal", "p2a: y", "", "[from] ability: Water Absorb", "[of] p1a: x"]);
    t.event(&["-damage", "p1a: x", "", "[from] item: Life Orb"]);
    let seen: Vec<_> = t.abilities.iter().skip(2).map(|a| (a.1.as_str(), a.2.as_str())).collect();
    assert_eq!(seen, [("p2a", "roughskin"), ("p2a", "waterabsorb")]);
    t.event(&["-terastallize", "p2a: y", "Water"]);
    t.event(&["-start", "p1a: x", "Dynamax"]);
    t.event(&["-start", "p1a: x", "confusion"]);
    t.event(&["-mega", "p1a: x", "Charizard", "Charizardite X"]);
    assert_eq!(t.gimmicks["p1"], ["max", "mega"]);
    assert_eq!(t.gimmicks["p2"], ["terastal"]);
}

#[derive(Default, Clone, Debug)]
struct PublicSlot {
    stages: BTreeMap<String, i8>,
    types: Vec<String>,
    tera: bool,
    moves: Vec<String>,
    ability: String,
    item: String,
    volatile: BTreeMap<String, u32>,
}

fn slot(ident: &str) -> Option<&str> {
    let pos = ident.split(':').next()?;
    matches!(pos.as_bytes(), [b'p', b'1'..=b'4', b'a'..=b'c']).then_some(pos)
}

impl Timeline {
    pub(crate) fn depart(&mut self, ident: &str) {
        if let Some(pos) = slot(ident) {
            if let (Some(key), Some(mut data)) =
                (self.occupants.remove(pos), self.slots.remove(pos))
            {
                data.stages.clear();
                data.volatile.clear();
                if !data.tera {
                    data.types.clear();
                }
                self.memory.insert(key, data);
            }
        }
    }

    pub(crate) fn arrive(&mut self, ident: &str) {
        self.depart(ident);
        let Some(pos) = slot(ident) else { return };
        let Some((_, uuid)) = ident.split_once(": ").filter(|(_, u)| !u.is_empty()) else {
            return;
        };
        let key = format!("{}:{uuid}", &pos[..2]);
        if let Some(data) = self.memory.remove(&key) {
            self.slots.insert(pos.into(), data);
        }
        self.occupants.insert(pos.into(), key);
    }

    pub(crate) fn reveal_move(&mut self, ident: &str, name: &str) {
        let Some(pos) = slot(ident) else { return };
        let id = super::wild::effect(name).1;
        if cobblemon::battle_api::party::move_data(&id).is_none() {
            return;
        }
        let moves = &mut self.slots.entry(pos.into()).or_default().moves;
        moves.retain(|m| m != &id);
        moves.push(id);
        if moves.len() > 4 {
            moves.remove(0);
        }
    }

    fn public_event(&mut self, parts: &[&str]) {
        let Some(&event) = parts.first() else { return };
        if event == "-clearallboost" {
            for data in self.slots.values_mut() {
                data.stages.clear();
            }
            return;
        }
        let Some(pos) = parts.get(1).and_then(|s| slot(s)) else {
            return;
        };
        let arg = |i: usize| parts.get(i).copied().unwrap_or("");
        if matches!(event, "-swapboost" | "-copyboost") {
            let Some(other) = slot(arg(2)) else { return };
            let mut a = self
                .slots
                .get(pos)
                .map(|v| v.stages.clone())
                .unwrap_or_default();
            let mut b = self
                .slots
                .get(other)
                .map(|v| v.stages.clone())
                .unwrap_or_default();
            for key in ["atk", "def", "spa", "spd", "spe", "accuracy", "evasion"] {
                if !arg(3).is_empty()
                    && !arg(3).starts_with('[')
                    && !arg(3).split(',').any(|s| s.trim() == key)
                {
                    continue;
                }
                let left = a.remove(key);
                if let Some(&value) = b.get(key) {
                    a.insert(key.into(), value);
                }
                if event == "-swapboost" {
                    b.remove(key);
                    if let Some(value) = left {
                        b.insert(key.into(), value);
                    }
                }
            }
            self.slots.entry(pos.into()).or_default().stages = a;
            self.slots.entry(other.into()).or_default().stages = b;
            return;
        }
        let data = self.slots.entry(pos.into()).or_default();
        match event {
            "-ability" | "-item" | "-enditem" => {
                let raw = super::wild::effect(arg(2)).2;
                if raw.len() <= 48
                    && raw
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || " '.:".contains(c))
                {
                    if event == "-ability" {
                        data.ability = raw;
                    } else if event == "-item" {
                        data.item = raw;
                    } else {
                        data.item.clear();
                    }
                }
            }
            "-boost" | "-unboost" | "-setboost" => {
                let key = arg(2);
                if !matches!(
                    key,
                    "atk" | "def" | "spa" | "spd" | "spe" | "accuracy" | "evasion"
                ) {
                    return;
                }
                let Ok(delta) = arg(3).parse::<i8>() else {
                    return;
                };
                let value = data.stages.entry(key.into()).or_default();
                *value = match event {
                    "-boost" => value.saturating_add(delta),
                    "-unboost" => value.saturating_sub(delta),
                    _ => delta,
                }
                .clamp(-6, 6);
                if *value == 0 {
                    data.stages.remove(key);
                }
            }
            "-clearboost" => data.stages.clear(),
            "-clearnegativeboost" => data.stages.retain(|_, v| *v > 0),
            "-clearpositiveboost" => data.stages.retain(|_, v| *v < 0),
            "-invertboost" => data.stages.values_mut().for_each(|v| *v = -*v),
            "-terastallize" | "-start"
                if event == "-terastallize" || (arg(2) == "typechange" && !data.tera) =>
            {
                let values = if event == "-terastallize" {
                    arg(2)
                } else {
                    arg(3)
                };
                let kinds: Vec<_> = values
                    .split('/')
                    .map(|k| k.trim().to_ascii_lowercase())
                    .collect();
                if kinds.len() <= 2
                    && kinds
                        .iter()
                        .all(|k| super::strong_ai::TYPES.contains(&k.as_str()))
                {
                    data.types = kinds;
                    data.tera = event == "-terastallize";
                }
            }
            "-end" if arg(2) == "typechange" && !data.tera => data.types.clear(),
            "-start" | "-end" => {
                let key = super::wild::effect(arg(2)).1;
                if matches!(
                    key.as_str(),
                    "confusion"
                        | "substitute"
                        | "leechseed"
                        | "taunt"
                        | "encore"
                        | "disable"
                        | "torment"
                        | "yawn"
                        | "curse"
                        | "magnetrise"
                        | "embargo"
                        | "healblock"
                        | "aquaring"
                        | "ingrain"
                        | "attract"
                        | "focusenergy"
                        | "saltcure"
                ) {
                    if event == "-end" {
                        data.volatile.remove(&key);
                    } else {
                        data.volatile.insert(key, self.turn.max(1));
                    }
                }
            }
            _ => {}
        }
    }

    fn public_view(&self) -> Value {
        let mut slots = json!({});
        for (pos, data) in &self.slots {
            if data.moves.is_empty()
                && data.stages.is_empty()
                && data.types.is_empty()
                && data.volatile.is_empty()
                && data.item.is_empty()
                && data.ability.is_empty()
            {
                continue;
            }
            slots[pos.as_str()] = json!({"moves":data.moves,"stages":data.stages,"types":data.types, "volatile":data.volatile,"item":data.item,"ability":data.ability,"tera":data.tera});
        }
        slots
    }

    fn announce(&mut self, parts: &[&str]) {
        let (Some(&event), Some(&who)) = (parts.first(), parts.get(1)) else { return };
        // The ability's holder: `[of]` where the line is about someone it acted on, else the line's own Pokémon.
        let owner = parts
            .iter()
            .find_map(|p| p.strip_prefix("[of] "))
            .filter(|_| matches!(event, "-weather" | "-item" | "-fieldstart" | "-damage" | "-status"))
            .unwrap_or(who);
        let found = if event == "-ability" {
            parts.get(2).map(|a| (who, *a))
        } else {
            parts.iter().find_map(|p| p.strip_prefix("[from] ability:")).map(|a| (owner, a))
        };
        if let Some((pos, name)) = found.and_then(|(who, name)| Some((slot(who)?, name))) {
            let id = super::wild::effect(name.trim()).1;
            if !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                let next = self.abilities.last().map_or(1, |a| a.0 + 1);
                self.abilities.push((next, pos.to_owned(), id));
                let extra = self.abilities.len().saturating_sub(4);
                self.abilities.drain(..extra);
            }
        }
        let used = match event {
            "-mega" => "mega",
            "-burst" => "ultra",
            "-zpower" => "zmove",
            "-terastallize" => "terastal",
            "-start" if parts.get(2).is_some_and(|e| super::wild::effect(e).1 == "dynamax") => "max",
            _ => return,
        };
        if let Some(pos) = slot(who) {
            let list = self.gimmicks.entry(pos[..2].to_owned()).or_default();
            if !list.contains(&used) {
                list.push(used);
            }
        }
    }

    pub(crate) fn event(&mut self, parts: &[&str]) {
        self.announce(parts);
        self.public_event(parts);
        let [event, raw, ..] = parts else { return };
        if matches!(*event, "-sidestart" | "-sideend") {
            let side = match raw.get(..2) {
                Some("p1" | "p3") => 0,
                Some("p2" | "p4") => 1,
                _ => return,
            };
            let Some(effect) = parts.get(2) else { return };
            let id = super::wild::effect(effect).1;
            let limit = match id.as_str() {
                "spikes" => 3,
                "toxicspikes" => 2,
                "stealthrock" | "stickyweb" => 1,
                "reflect" | "lightscreen" | "auroraveil" | "tailwind" | "safeguard" | "mist" => 0,
                _ => return,
            };
            if *event == "-sideend" {
                self.sides.remove(&(side, id));
            } else {
                let entry = self.sides.entry((side, id)).or_default();
                *entry = (self.turn.max(1), (entry.1 + 1).min(limit));
            }
            return;
        }
        if !matches!(*event, "-weather" | "-fieldstart" | "-fieldend") {
            return;
        }
        let mut id = super::wild::effect(raw).1;
        if *event == "-weather" {
            if parts.contains(&"[upkeep]") {
                return;
            }
            self.effects.retain(|k, _| !WEATHER.contains(&k.as_str()));
            if id == "snow" {
                id = "snowscape".into();
            }
            if !WEATHER.contains(&id.as_str()) {
                return;
            }
        } else if *event == "-fieldend" {
            self.effects.remove(&id);
            return;
        } else if TERRAIN.contains(&id.as_str()) {
            self.effects.retain(|k, _| !TERRAIN.contains(&k.as_str()));
        } else if !ROOMS.contains(&id.as_str()) {
            return;
        }
        self.effects.insert(id, self.turn.max(1));
    }

    fn elapsed(&self) -> Vec<(&str, u32)> {
        self.effects
            .iter()
            .map(|(id, start)| (id.as_str(), self.turn.saturating_sub(*start) + 1))
            .collect()
    }

    pub(crate) fn view(&self) -> Value {
        if self.turn == 0 || !cobblemon::battle_api::config::get().battleExtras {
            return Value::Null;
        }
        let sides: Vec<_> = self
            .sides
            .iter()
            .map(|((side, id), (start, layers))| {
                json!([side, id, self.turn.saturating_sub(*start) + 1, layers])
            })
            .collect();
        json!({"turn": self.turn, "effects": self.elapsed(), "sides": sides, "slots":self.public_view(), "abilities": self.abilities, "gimmicks": self.gimmicks})
    }
}

static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn hidden() -> bool {
    HIDDEN.load(std::sync::atomic::Ordering::Relaxed)
}

pub(super) fn toggle_odds() {
    HIDDEN.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
}

pub(super) fn held_ball(host: &dyn ClientHost) -> Option<&'static str> {
    let stack = host
        .living(host.local_player()?.entity())?
        .hand_item(host, mod_api::Hand::Main)?;
    let key = stack.item().id(host);
    let id = key.strip_prefix("cobblemon:")?;
    cobblemon::battle_api::ball::BALLS.iter().copied().find(|b| *b == id)
}

/// Keys that place the catch panel outside battles. All can be rebound in Controls.
const PANEL_KEYS: [(&str, &str); 6] = [
    ("catch_left", "key.keyboard.keypad.4"),
    ("catch_right", "key.keyboard.keypad.6"),
    ("catch_up", "key.keyboard.keypad.8"),
    ("catch_down", "key.keyboard.keypad.2"),
    ("catch_anchor", "key.keyboard.keypad.5"),
    ("catch_reset", "key.keyboard.keypad.0"),
];

pub(super) fn register_keys(r: &mut dyn mod_api::Registrar) {
    use cobblemon::battle_api::{COMPARE_KEY, TOGGLE_KEY};
    for (id, key) in [(TOGGLE_KEY, "key.keyboard.k"), (COMPARE_KEY, "key.keyboard.g")]
        .into_iter()
        .chain(PANEL_KEYS)
    {
        r.register_key_mapping(
            mod_api::KeyRegistration::new(id, key).label(&format!("key.cobblemon_battle_plus.{id}")),
        );
    }
}

/// The new anchor and offsets after one of `PANEL_KEYS`.
fn place(id: &str, anchor: i32, [x, y]: [i32; 2]) -> (i32, [i32; 2]) {
    const STEP: i32 = 5;
    let moved = |dx: i32, dy: i32| (anchor, [(x + dx).clamp(-500, 500), (y + dy).clamp(-500, 500)]);
    match id {
        "catch_left" => moved(-STEP, 0),
        "catch_right" => moved(STEP, 0),
        "catch_up" => moved(0, -STEP),
        "catch_down" => moved(0, STEP),
        "catch_anchor" => ((anchor + 1) % 5, [0, 0]),
        _ => (0, [0, 0]),
    }
}

#[test]
fn panel_keys_move_cycle_and_reset() {
    assert_eq!(place("catch_left", 2, [0, 7]), (2, [-5, 7]));
    assert_eq!(place("catch_down", 2, [0, 498]), (2, [0, 500]));
    assert_eq!(place("catch_anchor", 4, [9, 9]), (0, [0, 0]));
    assert_eq!(place("catch_reset", 3, [9, 9]), (0, [0, 0]));
}

pub(super) fn input_key(host: &mut dyn ClientHost, ev: &mut mod_api::InputKeyEvent<'_>) {
    use cobblemon::battle_api::{ADDON, config};
    if matches!(ev.action, mod_api::KeyAction::Release)
        || !host.playing()
        || hidden()
        || !config::get().catchRateDisplay
        || held_ball(host).is_none()
    {
        return;
    }
    let pressed = PANEL_KEYS
        .iter()
        .find(|(id, _)| host.mod_key(ADDON, id).is_some_and(|(k, _)| k == ev.key));
    if let Some((id, _)) = pressed {
        config::update(host.config_files(), |c| {
            let (anchor, [x, y]) = place(id, c.captureAnchor, [c.captureOffsetX, c.captureOffsetY]);
            (c.captureAnchor, c.captureOffsetX, c.captureOffsetY) = (anchor, x, y);
        });
    }
}

fn unknown_label(ball: &str) -> Text {
    label(
        "ball",
        vec![
            Text::translate(format!("item.cobblemon.{ball}"), vec![]),
            Text::literal("???"),
        ],
    )
}

fn ball_label(ball: &str, p: f64) -> Text {
    label(
        "ball",
        vec![
            Text::translate(format!("item.cobblemon.{ball}"), vec![]),
            Text::literal(percent(p)),
        ],
    )
}

use cobblemon::battle_api::ui::metal_box;

fn panel_background() -> u32 {
    let opacity = cobblemon::battle_api::config::get().battlePanelOpacity.clamp(20, 100) as u32;
    (((opacity * 255 + 50) / 100) << 24) | 0x303032
}

fn ball_condition(ball: &str) -> Option<Text> {
    let name = ball.strip_suffix("_ball")?;
    if !matches!(
        name,
        "safari"
            | "fast"
            | "level"
            | "lure"
            | "heavy"
            | "love"
            | "moon"
            | "net"
            | "dive"
            | "nest"
            | "repeat"
            | "timer"
            | "dusk"
            | "quick"
            | "park"
            | "dream"
            | "beast"
    ) {
        return None;
    }
    Some(label(&format!("condition.{name}"), vec![]))
}

fn bonus_text(b: &Value) -> Option<Text> {
    if !cobblemon::battle_api::config::get().captureBreakdown {
        return None;
    }
    if b["certain"] == true {
        return Some(label("certain", vec![]));
    }
    let mut args = Vec::new();
    for i in 0..5 {
        let n = b[i].as_f64()?;
        let formatted = format!("{n:.2}");
        args.push(Text::literal(
            formatted
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned(),
        ));
    }
    args.push(Text::literal(percent(b[5].as_f64()?)));
    Some(label("bonus", args))
}

pub(super) fn draw_field(host: &dyn ClientHost, d: &mut dyn DrawContext, v: &Value) {
    if hidden() {
        return;
    }
    let Some(mod_api::CrosshairTarget::Entity { entity, .. }) = host.crosshair_target() else {
        return;
    };
    let Some(ball) = held_ball(host) else { return };
    if v["fieldTarget"].as_u64() != Some(entity.id() as u64) || v["ball"] != ball {
        return;
    }
    let Some(p) = v["chance"].as_f64() else {
        return;
    };
    let [w, h] = d.size();
    let cfg = cobblemon::battle_api::config::get();
    let unknown = cfg.captureHideUnknown && !cobblemon::battle_api::entity_known(entity.id());
    let mut lines = if unknown {
        vec![unknown_label(ball), label("unknown", vec![])]
    } else {
        vec![ball_label(ball, p)]
    };
    if !unknown && cobblemon::battle_api::comparing(host) {
        if let Some(info) = bonus_text(&v["bonus"]) {
            lines.push(info);
            if let Some(reason) = ball_condition(ball) {
                lines.push(reason);
            }
        }
        if let Some(odds) = v["odds"].as_array() {
            lines.extend(
                inventory_comparison(&v["stock"], odds, Some(ball))
                    .into_iter()
                    .take(cfg.captureComparisons as usize)
                    .map(|(id, p)| ball_label(id, p)),
            );
        }
    }
    let available = if cfg.captureAnchor == 0 {
        h * 0.5 - 36.
    } else {
        h - 44.
    };
    lines.truncate((available / 11.).floor().max(1.) as usize);
    let measures: Vec<_> = lines
        .iter()
        .map(|t| host.text_width(t).unwrap_or(1).max(1) as f32)
        .collect();
    let width = measures
        .iter()
        .copied()
        .fold(1., f32::max)
        .min(w * 0.85 / 0.8)
        * 0.8;
    let height = lines.len() as f32 * 11. + 2.;
    let [x, y] = field_position(
        [w, h],
        [width, height],
        cfg.captureAnchor,
        [cfg.captureOffsetX, cfg.captureOffsetY],
    );
    metal_box(d, [x - 3., y, width + 6., height], panel_background());
    for (i, (text, measure)) in lines.into_iter().zip(measures).enumerate() {
        let scale = (width / measure).min(0.8);
        super::ui::text(
            d,
            text,
            x + (width - measure * scale) * 0.5,
            y + 2. + i as f32 * 11.,
            scale,
            1.,
            true,
            None,
        );
    }
}
fn field_position(
    [w, h]: [f32; 2],
    [width, height]: [f32; 2],
    anchor: i32,
    offset: [i32; 2],
) -> [f32; 2] {
    let x = match anchor {
        1 | 3 => 6.,
        2 | 4 => w - width - 6.,
        _ => (w - width) * 0.5,
    };
    let y = match anchor {
        1 | 2 => 6.,
        3 | 4 => h - height - 26.,
        _ => h * 0.5 + 12.,
    };
    [
        (x + offset[0] as f32).clamp(3., (w - width - 3.).max(3.)),
        (y + offset[1] as f32).clamp(0., (h - height).max(0.)),
    ]
}
#[test]
fn catch_hud_stays_visible_near_edges() {
    for anchor in 0..=4 {
        for offset in [[-500, 500], [500, -500], [0, 0]] {
            let [x, y] = field_position([320., 180.], [145., 80.], anchor, offset);
            assert!((3.0..=172.0).contains(&x) && (0.0..=100.0).contains(&y));
        }
    }
}
fn inventory_comparison(
    stock: &Value,
    odds: &[Value],
    held: Option<&str>,
) -> Vec<(&'static str, f64)> {
    let available: Vec<_> = stock
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|b| Some(*b) != held)
        .collect();
    ranked(odds, &available)
}

#[test]
fn server_inventory_shows_owned_alternatives_only() {
    let stock = json!(["ultra_ball", "master_ball", "master_ball", "stone"]);
    let odds: Vec<_> = cobblemon::battle_api::ball::BALLS
        .iter()
        .map(|b| {
            if *b == "master_ball" {
                json!(1.)
            } else {
                json!(0.5)
            }
        })
        .collect();
    assert_eq!(
        inventory_comparison(&stock, &odds, Some("ultra_ball")),
        vec![("master_ball", 1.)]
    );
    assert!(inventory_comparison(&Value::Null, &odds, None).is_empty());
}

fn ranked(odds: &[Value], available: &[&str]) -> Vec<(&'static str, f64)> {
    if odds.len() != cobblemon::battle_api::ball::BALLS.len() {
        return vec![];
    }
    let mut rows: Vec<_> = cobblemon::battle_api::ball::BALLS
        .iter()
        .copied()
        .zip(odds)
        .filter_map(|(id, v)| {
            let p = v.as_f64()?;
            (available.contains(&id) && (0.0..=1.0).contains(&p)).then_some((id, p))
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    rows
}

fn percent(p: f64) -> String {
    if p > 0.0 && p < 0.001 {
        return "<0.1%".into();
    }
    if p < 1.0 && p > 0.999 {
        return ">99.9%".into();
    }
    format!("{:.1}%", p * 100.0)
}

fn label(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.extra.{key}"), args)
}

fn matchup(kind: &str, mon: &Value) -> Option<f64> {
    let aspects: Vec<_> = mon["aspects"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let form = cobblemon::battle_api::party::form_data(mon["species"].as_str()?, &aspects)?;
    Some(
        form.types
            .iter()
            .map(|ty| super::strong_ai::mult(kind, ty))
            .product(),
    )
}

fn visible_matchup(kind: &str, mon: &Value, info: &Value) -> Option<f64> {
    if !super::strong_ai::TYPES.contains(&kind) {
        return None;
    }
    if let Some(pos) = mon["pnx"].as_str() {
        if let Some(types) = info["slots"][pos]["types"]
            .as_array()
            .filter(|v| !v.is_empty())
        {
            return Some(
                types
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|t| super::strong_ai::mult(kind, t))
                    .product(),
            );
        }
    }
    matchup(kind, mon)
}

fn inspect(host: &dyn ClientHost, state: &Value, tile: &Value, width: f32, rows: &mut Vec<Text>) {
    let Some(id) = tile["id"].as_str() else {
        return;
    };
    let Some(m) = cobblemon::battle_api::party::move_data(id) else {
        return;
    };
    let power = if m.power == 0 {
        "—".into()
    } else {
        m.power.to_string()
    };
    let accuracy = damage::adjusted_accuracy(state, tile, m.accuracy as u32);
    rows.push(label(
        "move",
        vec![
            Text::translate(format!("cobblemon.move.{id}"), vec![]),
            Text::literal(power),
            Text::literal(accuracy),
        ],
    ));
    let pp = tile["pp"].as_u64().unwrap_or(m.pp as u64);
    let max = tile["maxpp"].as_u64().unwrap_or(m.pp as u64);
    let mut details = format!("PP {pp}/{max}");
    for chance in &m.effect_chances {
        details.push_str(&format!(" · {chance}%"));
    }
    rows.push(label(
        "details",
        vec![
            Text::translate(
                format!(
                    "cobblemon.type.{}",
                    tile["type"].as_str().unwrap_or(&m.kind)
                ),
                vec![],
            ),
            Text::literal(details),
        ],
    ));
    let (priority, crit) = base_roll(id, m.category == "status");
    let chance = if crit == 0 {
        "—".into()
    } else {
        percent(1.0 / crit as f64)
    };
    rows.push(label(
        "roll",
        vec![
            Text::literal(format!("{priority:+}")),
            Text::literal(chance),
        ],
    ));
    if m.category != "status" {
        if let Some(foes) = state["sides"][1].as_array() {
            let kind = tile["type"].as_str().unwrap_or(&m.kind);
            let values: Vec<_> = foes
                .iter()
                .map(|mon| {
                    damage::effectiveness(id, kind, mon, &state["extras"])
                        .map_or_else(|| "—".into(), |v| format!("{v}×"))
                })
                .collect();
            if !values.is_empty() {
                rows.push(label("types", vec![Text::literal(values.join(" / "))]));
                for mon in foes
                    .iter()
                    .filter(|_| cobblemon::battle_api::config::get().moveDamagePreview)
                {
                    if let Some(rolls) = damage::effectiveness(id, kind, mon, &state["extras"])
                        .and_then(|e| damage::range(state, tile, mon, kind, e))
                    {
                        let name = Text::translate(
                            format!(
                                "cobblemon.species.{}.name",
                                mon["species"].as_str().unwrap_or("")
                            ),
                            vec![],
                        );
                        rows.push(label(
                            "damage",
                            vec![name, Text::literal(damage::describe(rolls))],
                        ));
                    }
                }
            }
        }
    }
    let desc = Text::translate(format!("cobblemon.move.{id}.desc"), vec![]);
    rows.extend(
        host.text_split(&desc, (width / 0.8) as i32)
            .unwrap_or_default(),
    );
}

/// Leave space for the top portraits, the action prompt and the bottom controls.
pub(super) fn reserved_top(state: &Value, height: f32) -> f32 {
    let count = state["sides"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .map(Vec::len)
        .max()
        .unwrap_or(1)
        .max(1);
    let extra_actors = state["actorsPerSide"]
        .as_u64()
        .unwrap_or(1)
        .saturating_sub(1);
    let portraits = 50.0 + (count - 1) as f32 * 30.0 + extra_actors as f32 * 10.0;
    portraits.max(height / 5.0 + 12.0)
}

fn layout(state: &Value, height: f32, requested: usize) -> Option<(usize, f32, f32)> {
    let available = height - 96.0 - reserved_top(state, height);
    let count = requested.min((available / 6.0) as usize);
    if count == 0 {
        return None;
    }
    let step = (available / count as f32).clamp(6.0, 10.0);
    Some((count, step, height - 96.0 - step * count as f32))
}

fn slot_info(state: &Value, rows: &mut Vec<Text>) {
    for side in [1usize, 0] {
        for mon in state["sides"][side].as_array().into_iter().flatten() {
            let Some(pos) = mon["pnx"].as_str() else {
                continue;
            };
            let data = &state["extras"]["slots"][pos];
            let stages = data["stages"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(id, val)| Some(format!("{} {:+}", id.to_uppercase(), val.as_i64()?)))
                .collect::<Vec<_>>();
            let name = || {
                Text::translate(
                    format!(
                        "cobblemon.species.{}.name",
                        mon["species"].as_str().unwrap_or("")
                    ),
                    vec![],
                )
            };
            let revealed: Vec<_> = ["ability", "item"]
                .iter()
                .filter_map(|k| data[*k].as_str().filter(|s| !s.is_empty()))
                .collect();
            if side == 0 && !revealed.is_empty() {
                rows.push(name().append(Text::literal(format!(" · {}", revealed.join(" / ")))));
            }
            for (key, start) in data["volatile"].as_object().into_iter().flatten() {
                let age = state["extras"]["turn"]
                    .as_u64()
                    .unwrap_or(1)
                    .saturating_sub(start.as_u64().unwrap_or(1))
                    + 1;
                let effect = if key == "confusion" {
                    label("confusion", vec![])
                } else {
                    Text::translate(format!("cobblemon.move.{key}"), vec![])
                };
                rows.push(
                    name()
                        .append(Text::literal(" · "))
                        .append(effect)
                        .append(Text::literal(format!(" · {age}"))),
                );
            }
            if !stages.is_empty() {
                rows.push(name().append(Text::literal(format!(" · {}", stages.join(" ")))));
            }
        }
    }
}

mod chart;
mod damage;
mod overlay;
mod plate;
pub(super) use plate::{gained, plate, summary};
mod speed;
pub(super) use overlay::{SKIN, overlay, overlay_reset, switch_color};
pub(super) use chart::draw as type_chart;
pub(super) use damage::switches;

static OFFSET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(super) fn scroll(amount: f64) {
    let old = OFFSET.load(std::sync::atomic::Ordering::Relaxed);
    let new = if amount > 0.0 {
        old.saturating_sub(1)
    } else {
        old.saturating_add(1)
    };
    OFFSET.store(new, std::sync::atomic::Ordering::Relaxed);
}

pub(super) fn reset_scroll() {
    OFFSET.store(0, std::sync::atomic::Ordering::Relaxed);
}

// The turn number already belongs to the log. It must never create a separate panel.
fn effect_rows(state: &Value, rows: &mut Vec<Text>) {
    let info = &state["extras"];
    if info["turn"].is_u64() {
        slot_info(state, rows);
        let ally = match state["sides"][0][0]["pnx"]
            .as_str()
            .and_then(|id| id.get(..2))
        {
            Some("p2" | "p4") => 1,
            _ => 0,
        };
        if let Some(sides) = info["sides"].as_array() {
            for entry in sides {
                let (Some(side), Some(id), Some(age), Some(layers)) = (
                    entry[0].as_u64(),
                    entry[1].as_str(),
                    entry[2].as_u64(),
                    entry[3].as_u64(),
                ) else {
                    continue;
                };
                let who = label(if side == ally { "ally" } else { "foe" }, vec![]);
                let name = Text::translate(format!("cobblemon.move.{id}"), vec![]);
                rows.push(label(
                    if layers == 0 { "screen" } else { "layers" },
                    vec![
                        who,
                        name,
                        Text::literal(if layers == 0 { age } else { layers }.to_string()),
                    ],
                ));
            }
        }
        if let Some(effects) = info["effects"].as_array() {
            for effect in effects {
                let (Some(id), Some(age)) = (effect[0].as_str(), effect[1].as_u64()) else {
                    continue;
                };
                rows.push(label(
                    "effect",
                    vec![
                        Text::translate(format!("cobblemon.move.{id}"), vec![]),
                        Text::literal(age.to_string()),
                    ],
                ));
            }
        }
    }
}

pub(super) fn panel(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    state: &Value,
    tile: Option<&Value>,
    capture: bool,
    reading_log: bool,
) {
    let [w, h] = d.size();
    let width = (w - 202.0).min(216.0);
    if width < 92.0 || h < 145.0 {
        return;
    }
    let mut rows = Vec::new();
    if let Some(tile) = tile {
        inspect(host, state, tile, width, &mut rows);
    } else if !hidden() && (capture || cobblemon::battle_api::comparing(host)) {
        if let Some(odds) = state["odds"].as_array() {
            let held = held_ball(host);
            let unknown = cobblemon::battle_api::config::get().captureHideUnknown
                && state["sides"][1][0]["species"]
                    .as_str()
                    .is_some_and(|s| !cobblemon::battle_api::species_known(s));
            if unknown {
                rows.extend(held.map(unknown_label));
                rows.push(label("unknown", vec![]));
            } else if let Some(ball) = held {
                if let Some((_, p)) = ranked(odds, &[ball]).first() {
                    rows.push(ball_label(ball, *p));
                    if let Some(info) = cobblemon::battle_api::ball::BALLS
                        .iter()
                        .position(|b| *b == ball)
                        .and_then(|i| bonus_text(&state["bonus"][i]))
                    {
                        rows.push(info);
                        if let Some(reason) = ball_condition(ball) {
                            rows.push(reason);
                        }
                    }
                }
            }
            let best = inventory_comparison(&state["stock"], odds, held);
            if !unknown && !best.is_empty() {
                rows.push(label("odds", vec![]));
                rows.extend(
                    best.into_iter()
                        .take(cobblemon::battle_api::config::get().captureComparisons as usize)
                        .map(|(id, p)| ball_label(id, p)),
                );
            }
        }
    }
    if reading_log {
        effect_rows(state, &mut rows);
    }
    if rows.is_empty() {
        reset_scroll();
        return;
    }
    let Some((count, step, y)) = layout(state, h, rows.len()) else {
        return;
    };
    let max = rows.len().saturating_sub(count);
    let offset = OFFSET
        .fetch_min(max, std::sync::atomic::Ordering::Relaxed)
        .min(max);
    rows.drain(..offset);
    rows.truncate(count);
    let width = rows
        .iter()
        .filter_map(|t| host.text_width(t).ok())
        .max()
        .map_or(width, |n| width.min(n as f32 * step * 0.08 + 1.));
    let height = rows.len() as f32 * step + 6.0;
    metal_box(d, [6.0, y, width + 8.0, height], panel_background());
    if max > 0 {
        let thumb = height * count as f32 / (max + count) as f32;
        d.fill(
            [
                width + 12.,
                y + (height - thumb) * offset as f32 / max as f32,
                2.,
                thumb,
            ],
            0xffbcbcbc,
        );
    }
    for (i, t) in rows.into_iter().enumerate() {
        let measured = host.text_width(&t).map_or(1.0, |n| (n as f32).max(1.0));
        super::ui::text(
            d,
            t,
            10.0,
            y + 3.0 + i as f32 * step,
            (width / measured).min(step * 0.08),
            1.0,
            true,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_alone_never_draws_a_second_panel() {
        let mut rows = Vec::new();
        let mut state = json!({"extras":{"turn":2,"effects":[],"slots":{},"sides":[]},"sides":[[{"pnx":"p1a"}],[{"pnx":"p2a"}]]});
        effect_rows(&state, &mut rows);
        assert!(rows.is_empty());
        state["extras"]["effects"] = json!([["raindance", 1]]);
        effect_rows(&state, &mut rows);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn compact_layout_preserves_tiles_and_controls() {
        let single = json!({"sides":[[{}],[{}]]});
        let (n, step, top) = layout(&single, 180.0, 9).unwrap();
        assert_eq!(n, 5);
        assert!(top >= 50.0 && top + step * n as f32 + 6.0 <= 90.01);
        let multi = json!({"sides":[[{},{}],[{},{}]],"actorsPerSide":2});
        assert!(layout(&multi, 180.0, 9).is_none());
        assert!(layout(&multi, 250.0, 9).unwrap().2 >= 90.0);
        assert!(layout(&single, 145.0, 1).is_none());
        assert!(layout(&single, 360.0, 0).is_none());
    }

    #[test]
    fn weather_refresh_and_room_end_are_independent() {
        let mut t = Timeline::default();
        t.event(&["-weather", "RainDance"]);
        t.turn = 2;
        t.event(&["-weather", "RainDance", "[upkeep]"]);
        t.event(&["-fieldstart", "move: Trick Room"]);
        assert_eq!(t.elapsed(), [("raindance", 2), ("trickroom", 1)]);
        t.event(&["-weather", "Snow"]);
        t.event(&["-fieldend", "move: Trick Room"]);
        assert_eq!(t.elapsed(), [("snowscape", 1)]);
        t.event(&["-weather", "none"]);
        assert!(t.elapsed().is_empty());
    }

    #[test]
    fn terrain_replaces_previous_without_leaking_unknown_fields() {
        let mut t = Timeline::default();
        t.event(&["-fieldstart", "move: Misty Terrain"]);
        t.event(&["-fieldstart", "move: Electric Terrain"]);
        t.event(&["-fieldstart", "unknown"]);
        assert_eq!(t.elapsed(), [("electricterrain", 1)]);
    }

    #[test]
    fn screens_are_side_specific_and_hazards_cap_layers() {
        let mut t = Timeline::default();
        t.turn = 2;
        t.event(&["-sidestart", "p1: A", "move: Light Screen"]);
        for _ in 0..5 {
            t.event(&["-sidestart", "p4: D", "Spikes"]);
        }
        assert_eq!(t.sides[&(0, "lightscreen".into())], (2, 0));
        assert_eq!(t.sides[&(1, "spikes".into())], (2, 3));
        t.event(&["-sideend", "p2: B", "Spikes"]);
        assert_eq!(t.sides.len(), 1);
    }

    #[test]
    fn public_slots_do_not_expose_identifiers_or_keep_switch_state() {
        let mut t = Timeline::default();
        let foe = "p2a: private-uuid";
        t.event(&["-boost", foe, "atk", "4"]);
        t.event(&["-boost", foe, "atk", "3"]);
        t.event(&["-unboost", foe, "spe", "1"]);
        t.event(&["-clearnegativeboost", foe]);
        t.event(&["-item", foe, "private-item"]);
        t.reveal_move(foe, "Quick Attack");
        t.reveal_move(foe, "Quick Attack");
        let view = t.public_view();
        assert_eq!(view["p2a"]["stages"], json!({"atk":6}));
        assert_eq!(view["p2a"]["moves"], json!(["quickattack"]));
        assert!(!view.to_string().contains("private"));
        t.event(&["-invertboost", foe]);
        t.event(&["-swapboost", foe, "p1a: private", "atk, def"]);
        assert_eq!(t.public_view()["p1a"]["stages"]["atk"], -6);
        t.event(&["-clearallboost"]);
        t.depart("p2a: new");
        assert_eq!(t.public_view(), json!({}));
    }

    #[test]
    fn public_type_changes_affect_preview_and_tera_has_precedence() {
        let mut t = Timeline::default();
        let mon = json!({"species":"charizard","aspects":[],"pnx":"p2a"});
        let preview =
            |t: &Timeline| visible_matchup("ground", &mon, &json!({"slots":t.public_view()}));
        t.event(&["-start", "p2a: xyz", "typechange", "Fire/Steel"]);
        assert_eq!(preview(&t), Some(4.0));
        t.event(&["-end", "p2a: xyz", "typechange"]);
        assert_eq!(preview(&t), Some(0.0));
        t.event(&["-terastallize", "p2a: xyz", "Electric"]);
        t.event(&["-start", "p2a: xyz", "typechange", "Flying"]);
        assert_eq!(preview(&t), Some(2.0));
    }

    #[test]
    fn gen9_base_priorities_and_critical_rates() {
        assert_eq!(base_roll("quickattack", false), (1, 24));
        assert_eq!(base_roll("protect", true), (4, 0));
        assert_eq!(base_roll("slash", false), (0, 8));
        assert_eq!(base_roll("frostbreath", false), (0, 1));
        assert_eq!(base_roll("trickroom", true), (-7, 0));
    }

    #[test]
    fn switching_restores_public_history_only() {
        let mut t = Timeline::default();
        t.arrive("p1a: private");
        t.reveal_move("p1a: private", "Tackle");
        for (event, value) in [
            ("-start", "confusion"),
            ("-ability", "Torrent"),
            ("-item", "Leftovers"),
            ("-terastallize", "Fire"),
        ] {
            t.event(&[event, "p1a: private", value]);
        }
        assert_eq!(t.public_view()["p1a"]["volatile"]["confusion"], 1);
        t.arrive("p1a: other");
        assert_eq!(t.public_view(), json!({}));
        t.arrive("p1b: private");
        let v = t.public_view();
        assert!(!v.to_string().contains("private"));
        let v = &v["p1b"];
        assert_eq!(v["volatile"], json!({}));
        assert_eq!(v["moves"][0], "tackle");
        assert_eq!(v["ability"], "Torrent");
        assert_eq!(v["item"], "Leftovers");
        assert_eq!(v["types"][0], "fire");
    }
    #[test]
    fn dual_types_and_immunity() {
        assert_eq!(
            matchup("fire", &json!({"species":"ferrothorn", "aspects":[]})),
            Some(4.0)
        );
        assert_eq!(
            matchup("ground", &json!({"species":"charizard", "aspects":[]})),
            Some(0.0)
        );
        assert_eq!(matchup("fire", &Value::Null), None);
    }

    #[test]
    fn rank_inventory_only_and_reject_partial_packet() {
        let mut odds = vec![json!(0.5); cobblemon::battle_api::ball::BALLS.len()];
        let pos = |id| cobblemon::battle_api::ball::BALLS.iter().position(|b| *b == id).unwrap();
        odds[pos("nest_ball")] = json!(0.75);
        odds[pos("master_ball")] = json!(1.0);
        assert_eq!(
            ranked(&odds, &["poke_ball", "nest_ball", "nest_ball"]),
            [("nest_ball", 0.75), ("poke_ball", 0.5)]
        );
        assert!(ranked(&odds[..6], &["master_ball"]).is_empty());
    }

    #[test]
    fn avoid_rounding_to_certain_or_impossible() {
        assert_eq!(percent(0.99999), ">99.9%");
        assert_eq!(percent(0.00001), "<0.1%");
        assert_eq!(percent(1.0), "100.0%");
    }
}

impl cobblemon::battle_api::History for Timeline {
    fn arrive(&mut self, id: &str) { Timeline::arrive(self, id); }
    fn depart(&mut self, id: &str) { Timeline::depart(self, id); }
    fn reveal_move(&mut self, id: &str, name: &str) { Timeline::reveal_move(self, id, name); }
    fn event(&mut self, parts: &[&str], turn: u32) {
        self.turn = turn;
        Timeline::event(self, parts);
    }
    fn view(&self) -> Value { Timeline::view(self) }
}
