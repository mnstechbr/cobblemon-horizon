//! RidingProperties of a species or form (seats, a behaviour per RidingStyle with its stat ranges) and the
//! behaviour settings resolved against CobblemonRideSettings, from the generated data.rs.
use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    Land,
    Liquid,
    Air,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Land, Style::Liquid, Style::Air];
    pub fn name(self) -> &'static str {
        match self {
            Style::Land => "LAND",
            Style::Liquid => "LIQUID",
            Style::Air => "AIR",
        }
    }
    pub fn parse(s: &str) -> Option<Style> {
        Style::ALL.into_iter().find(|x| x.name().eq_ignore_ascii_case(s))
    }
}

/// The behaviours species use (RidingBehaviours keys without the `cobblemon:<style>/` prefix).
/// shortcut: glider, helicopter, burst, vehicle, minekart and composite have no species in 1.8.4's data and aren't
/// ported; add them when a species uses one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Horse,
    Bird,
    Hover,
    Jet,
    Rocket,
    Dolphin,
    Submarine,
    Boat,
}

impl Key {
    pub fn name(self) -> &'static str {
        match self {
            Key::Horse => "horse",
            Key::Bird => "bird",
            Key::Hover => "hover",
            Key::Jet => "jet",
            Key::Rocket => "rocket",
            Key::Dolphin => "dolphin",
            Key::Submarine => "submarine",
            Key::Boat => "boat",
        }
    }
    pub(super) fn parse(s: &str) -> Option<Key> {
        [Key::Horse, Key::Bird, Key::Hover, Key::Jet, Key::Rocket, Key::Dolphin, Key::Submarine, Key::Boat].into_iter().find(|k| k.name() == s)
    }
}

/// RidingBehaviourSettings of one style: its behaviour, stat ranges (RidingStat -> IntRange) and the species' own
/// setting expressions.
#[derive(Clone, Debug)]
pub struct StyleData {
    pub key: Key,
    pub stats: HashMap<String, [i32; 2]>,
    pub set: HashMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Props {
    pub seats: usize,
    /// Each seat's locator in the form's model at rest, in blocks before baseScale, entity-facing (+z forward).
    pub locs: Vec<Option<[f64; 3]>>,
    /// Pokemon.rideBoosts (RidingStat name -> points), read by the stats; empty until [Props::with_boosts].
    pub boosts: HashMap<String, f32>,
    /// PokemonEntity.rideStatOverrides (RidingStatsDebugGUI's Save): a style's stat set outright, boosts ignored.
    pub overrides: HashMap<(Style, String), f64>,
    pub styles: HashMap<Style, StyleData>,
    /// behaviour.moving.walk.walkSpeed.
    pub walk_speed: f64,
    /// !canWalk && canFly: PokemonEntity.onGround is always false.
    pub flier: bool,
}

impl Props {
    pub fn rideable(&self) -> bool {
        self.seats > 0 && !self.styles.is_empty()
    }

    pub fn with_boosts(mut self, boosts: HashMap<String, f32>) -> Self {
        self.boosts = boosts;
        self
    }

    /// RidingBehaviourSettings.calculate: the range's start plus the boost, at most the range's end; 0 without the
    /// stat or the style.
    pub fn calculate(&self, stat: &str, style: Style) -> f64 {
        let Some(st) = self.styles.get(&style) else { return 0.0 };
        let stat = stat.to_ascii_uppercase();
        let boost = self.boosts.get(&stat).copied().unwrap_or(0.0) as f64;
        st.stats.get(&stat).map_or(0.0, |r| (r[0] as f64 + boost).min(r[1] as f64))
    }

    /// PokemonEntity.getRideStat: the calculated stat scaled from `base_min` (stat 0) to `base_max` (stat 100), at
    /// least 1e-6; 0 for a style it has no behaviour for.
    pub fn ride_stat(&self, stat: &str, style: Style, base_min: f64, base_max: f64) -> f64 {
        if let Some(v) = self.overrides.get(&(style, stat.to_ascii_uppercase())) {
            return (base_max - base_min) / 100.0 * v + base_min;
        }
        if !self.styles.contains_key(&style) {
            return 0.0;
        }
        ((base_max - base_min) / 100.0 * self.calculate(stat, style) + base_min).max(1e-6)
    }

    /// PokemonEntity.getRawRideStat: the override, else the stat without boosts.
    pub fn raw_stat(&self, stat: &str, style: Style) -> f64 {
        let stat = stat.to_ascii_uppercase();
        self.overrides.get(&(style, stat.clone())).copied().unwrap_or_else(|| {
            self.styles.get(&style).and_then(|st| st.stats.get(&stat)).map_or(0.0, |r| r[0].min(r[1]) as f64)
        })
    }

    /// The behaviour's setting expressions (RideSettingsEditorGUI.getExpressionVariables): the species' own, else
    /// CobblemonRideSettings'.
    /// shortcut: listed by name, not in the settings class's field order (the generated data keeps no order).
    pub fn setting_exprs(&self, style: Style) -> Vec<(String, String)> {
        let Some(st) = self.styles.get(&style) else { return vec![] };
        let global = data()["settings"][st.key.name()].as_object();
        global.into_iter().flatten().map(|(k, g)| (k.clone(), st.set.get(k).cloned().unwrap_or_else(|| g.as_str().unwrap_or("novalue").to_string()))).collect()
    }

    /// The settings of `style`'s behaviour, every expression evaluated (they hold no per-tick queries).
    pub fn settings(&self, style: Style) -> Option<Settings> {
        let st = self.styles.get(&style)?;
        let global = data()["settings"][st.key.name()].as_object()?;
        let mut vals = HashMap::new();
        for (k, g) in global {
            let e = st.set.get(k).map(String::as_str).or(g.as_str()).unwrap_or("0");
            vals.insert(k.clone(), self.eval(e));
        }
        Some(Settings { key: st.key, vals })
    }

    /// A settings expression: `true`/`false`, numbers and arithmetic, with `q.get_ride_stats('STAT', 'STYLE', max, min)`
    /// (PokemonEntity's MoLang function) replaced by its value first.
    pub fn eval(&self, expr: &str) -> f64 {
        // MoLang names are case-insensitive; the settings write `Q.get_ride_stats`
        let mut s = expr.trim().replace("Q.", "q.");
        match s.as_str() {
            "true" => return 1.0,
            "false" => return 0.0,
            _ => {}
        }
        const CALL: &str = "q.get_ride_stats(";
        while let Some(at) = s.find(CALL) {
            let start = at + CALL.len();
            let (mut depth, mut args, mut cur, mut end) = (0, vec![], String::new(), None);
            for (i, c) in s[start..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        end = Some(start + i);
                        break;
                    }
                    ')' => depth -= 1,
                    ',' if depth == 0 => {
                        args.push(std::mem::take(&mut cur));
                        continue;
                    }
                    _ => {}
                }
                cur.push(c);
            }
            args.push(cur);
            let Some(end) = end else { break };
            let arg = |i: usize| args.get(i).map(|a| a.trim().trim_matches(|c| c == '\'' || c == '"').to_string()).unwrap_or_default();
            let num = |i: usize| crate::molang::parse(&arg(i)).map(|e| e.eval(0.0)).unwrap_or(0.0);
            let v = match Style::parse(&arg(1)) {
                Some(style) => self.ride_stat(&arg(0), style, num(3), num(2)),
                None => 0.0,
            };
            s.replace_range(at..=end, &format!("({v:?})"));
        }
        match crate::molang::parse(&s) {
            Ok(e) => e.eval(0.0),
            Err(e) => {
                eprintln!("[cobblemon] ride setting `{expr}` not understood: {e}");
                0.0
            }
        }
    }
}

/// A behaviour's settings with every value resolved; booleans are 1 or 0.
#[derive(Clone, Debug)]
pub struct Settings {
    pub key: Key,
    vals: HashMap<String, f64>,
}

impl Settings {
    pub fn f(&self, name: &str) -> f64 {
        self.vals.get(name).copied().unwrap_or(0.0)
    }
    pub fn b(&self, name: &str) -> bool {
        self.f(name) != 0.0
    }
}

fn data() -> &'static Value {
    static D: OnceLock<Value> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(super::data::DATA).unwrap_or_default())
}

/// The RidingProperties of `species` in the form whose aspects are `form` (joined with ","; "" for the species):
/// a form with its own `riding` replaces the species', as FormData.riding does.
pub fn props(species: &str, form: &str) -> Option<Props> {
    let sp = &data()["species"][species];
    let forms = sp["forms"].as_object()?;
    let r = forms.get(form).or(forms.get(""))?;
    let mut styles = HashMap::new();
    for (name, st) in r["styles"].as_object()? {
        let (Some(style), Some(key)) = (Style::parse(name), st["key"].as_str().and_then(Key::parse)) else { continue };
        let stats = st["stats"].as_object().map(|m| {
            m.iter().filter_map(|(k, v)| Some((k.clone(), [v[0].as_i64()? as i32, v[1].as_i64()? as i32]))).collect()
        });
        let set = st["set"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect());
        styles.insert(style, StyleData { key, stats: stats.unwrap_or_default(), set: set.unwrap_or_default() });
    }
    let locs = r["locs"].as_array().map(|a| {
        a.iter().map(|l| l.as_array().filter(|l| l.len() == 3).map(|l| [0, 1, 2].map(|i| l[i].as_f64().unwrap_or(0.0)))).collect()
    });
    Some(Props {
        seats: r["seats"].as_u64().unwrap_or(0) as usize,
        locs: locs.unwrap_or_default(),
        boosts: HashMap::new(),
        overrides: HashMap::new(),
        styles,
        walk_speed: sp["walk"].as_f64().unwrap_or(0.35),
        flier: sp["flier"].as_bool().unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charizard_settings() {
        let p = props("charizard", "").unwrap();
        assert!(p.rideable() && p.seats == 1);
        assert_eq!(p.styles[&Style::Air].key, Key::Bird);
        // SPEED AIR 30-65, `Q.get_ride_stats('SPEED', 'AIR', 20.0, 4.0)`: 4 + (20 - 4) * 0.30 at the range's start
        let bird = p.settings(Style::Air).unwrap();
        assert!((bird.f("speedExpr") - (4.0 + (20.0 - 4.0) * 0.30)).abs() < 1e-9, "{}", bird.f("speedExpr"));
        assert!(!bird.b("infiniteStamina") && bird.f("timeToRollCorrect") == 0.5);
        let horse = p.settings(Style::Land).unwrap();
        assert!(horse.b("canJump") && horse.f("lookYawLimit") == 90.0);
        // a style it has no behaviour for reads 0
        assert_eq!(p.ride_stat("SPEED", Style::Liquid, 1.0, 2.0), 0.0);
        // Mega X's own riding has no behaviours
        assert!(!props("charizard", "mega_x").unwrap().rideable());
        assert!(props("charizard", "unknown").unwrap().rideable());
        assert!(props("bulbasaur", "").is_none());
        // boosts add to the range's start, capped at its end (SPEED AIR 30-65)
        let boosted = p.clone().with_boosts(HashMap::from([("SPEED".into(), 20.0)]));
        assert_eq!(boosted.calculate("SPEED", Style::Air), 50.0);
        let maxed = p.clone().with_boosts(HashMap::from([("SPEED".into(), 99.0)]));
        assert_eq!(maxed.calculate("speed", Style::Air), 65.0);
        assert!((maxed.ride_stat("SPEED", Style::Air, 4.0, 20.0) - (4.0 + 16.0 * 0.65)).abs() < 1e-9);
        let t = props("tropius", "").unwrap();
        assert_eq!(t.seats, 2);
        assert_eq!(t.locs[1], Some([0.0, 1.76875, -0.90625]));
    }

    #[test]
    fn nested_expression_and_overrides() {
        let p = props("charizard", "").unwrap();
        let v = p.eval("q.get_ride_stats('ACCELERATION', 'AIR', (1.0 / (20.0 * 1.5)), (1.0 / (20.0 * 3.0))) * 0.5");
        let (max, min) = (1.0 / 30.0, 1.0 / 60.0);
        assert!((v - ((max - min) / 100.0 * 45.0 + min) * 0.5).abs() < 1e-9, "{v}");
        let over = data()["species"].as_object().unwrap().keys()
            .filter_map(|s| props(s, "")).find(|p| p.styles.get(&Style::Land).is_some_and(|l| l.set.get("canJump").is_some_and(|v| v == "false")))
            .unwrap();
        assert!(!over.settings(Style::Land).unwrap().b("canJump"));
    }
}
