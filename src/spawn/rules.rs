//! Spawn rules (api/spawning/rules: CobblemonSpawnRules, SpawnRule and its components) over data/cobblemon/spawn_rules
//! (tools/convert_spawn_rules.py). The enabled rules' components are influences of the player and Poké Snack
//! spawners (PlayerSpawnerFactory, PokeSnackSpawnerFactory): WeightTweakRuleComponent.affectWeight,
//! FilterRuleComponent.affectSpawnable and LocationRuleCalculator.isAllowedPosition, each over MoLang with the
//! detail and position structs (SpawnDetail.struct, SpawnablePositionMoLangFunctions) as variables.
//! 1.8.4 ships one rule, pikachu_bright, disabled.
use std::cell::RefCell;
use std::sync::OnceLock;

use serde_json::Value;

use super::{spawn_rules_data, Ctx, Spawner, Spot, TYPES};
use crate::molang::{self, Expr, Query, Val};

enum DetailSel {
    All,
    Expr(Expr),
}

enum PosSel {
    All,
    Expr(Expr),
    /// ConditionalSpawnablePositionSelector.
    Cond { conds: Vec<Value>, antis: Vec<Value> },
}

enum Component {
    Weight { detail: DetailSel, pos: PosSel, weight: Expr },
    Filter { detail: DetailSel, pos: PosSel, allow: Expr },
    Location { allow: Expr },
}

struct Rule {
    id: String,
    enabled: bool,
    components: Vec<Component>,
}

fn expr(id: &str, text: &str) -> Option<Expr> {
    // malformed MoLang leaves its component out (logged), where Cobblemon's loading would throw
    match molang::parse(text) {
        Ok(e) => Some(e),
        Err(err) => {
            eprintln!("[cobblemon] spawn rule {id}: {err} in `{text}`, component skipped");
            None
        }
    }
}

fn component(id: &str, c: &Value) -> Option<Component> {
    let detail = match c["detail"].as_str() {
        Some(t) => DetailSel::Expr(expr(id, t)?),
        None => DetailSel::All,
    };
    let pos = match &c["pos"] {
        Value::Object(o) if o.contains_key("e") => PosSel::Expr(expr(id, o["e"].as_str().unwrap_or("true"))?),
        Value::Object(o) => PosSel::Cond {
            conds: o.get("c").and_then(Value::as_array).cloned().unwrap_or_default(),
            antis: o.get("a").and_then(Value::as_array).cloned().unwrap_or_default(),
        },
        _ => PosSel::All,
    };
    let text = |k: &str, d: &str| c[k].as_str().unwrap_or(d).to_owned();
    Some(match c["type"].as_str()? {
        "weight" => Component::Weight { detail, pos, weight: expr(id, &text("weight", "v.weight"))? },
        "filter" => Component::Filter { detail, pos, allow: expr(id, &text("allow", "true"))? },
        "location" => Component::Location { allow: expr(id, &text("allow", "true"))? },
        _ => return None,
    })
}

fn load(json: &str) -> Vec<Rule> {
    serde_json::from_str::<Vec<Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let id = r["id"].as_str().unwrap_or("").to_owned();
            let components = r["components"].as_array().map(|a| a.iter().filter_map(|c| component(&id, c)).collect()).unwrap_or_default();
            Rule { enabled: r["enabled"].as_bool().unwrap_or(true), id, components }
        })
        .collect()
}

/// CobblemonSpawnRules.rules.
fn rules() -> &'static [Rule] {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| load(spawn_rules_data::JSON))
}

/// The spawner's rule components: enabled rules' for the player and Poké Snack spawners, none for the others.
fn components(spawner: Spawner) -> impl Iterator<Item = &'static Component> {
    let on = matches!(spawner, Spawner::Player | Spawner::Snack);
    rules().iter().filter(move |r| on && r.enabled).flat_map(|r| r.components.iter())
}

/// True when some enabled rule applies to the spawner (lets callers skip the work).
pub(crate) fn any(spawner: Spawner) -> bool {
    components(spawner).next().is_some()
}

/// The MoLang variables a component sees.
struct Vars<'a, 'b> {
    detail: Option<&'a Value>,
    spot: Option<&'a Spot>,
    weight: f64,
    /// LocationRuleCalculator: the position and the calculator's name.
    loc: Option<([i32; 3], &'static str)>,
    cx: RefCell<&'a mut Ctx<'b>>,
}

impl Vars<'_, '_> {
    /// SpawnDetail.struct and PokemonSpawnDetail's pokemon / min_level / max_level.
    fn detail(&self, field: &str) -> Val {
        let Some(d) = self.detail else { return Val::N(0.0) };
        let num = |v: &Value| Val::N(v.as_f64().unwrap_or(0.0));
        let props = || crate::properties::Properties::parse(d["q"].as_str().or(d["s"].as_str()).unwrap_or(""));
        match field {
            "weight" => num(&d["w"]),
            // SpawnDetail.percentage defaults to -1.
            "percentage" => Val::N(d["pc"].as_f64().unwrap_or(-1.0)),
            // shortcut: only herd and habitat details carry their id here (spawns.rs drops the others'); upgrade the
            // converter if a rule needs it.
            "id" => Val::S(d["n"].as_str().unwrap_or("").to_owned()),
            "bucket" => Val::S(d["b"].as_str().unwrap_or("").to_owned()),
            "width" => num(&d["z"][0]),
            "height" => num(&d["z"][1]),
            "spawnable_position_type" => Val::S(d["p"].as_str().unwrap_or("").to_owned()),
            "min_level" => num(&d["l"][0]),
            "max_level" => num(&d["l"][1]),
            // PokemonPropertiesMoLangFunctions.
            "pokemon.species" => Val::S(props().species.unwrap_or_default()),
            "pokemon.level" => Val::N(props().level.unwrap_or(0) as f64),
            "pokemon.shiny" => Val::N(props().shiny.unwrap_or(false) as u8 as f64),
            "pokemon.gender" => Val::S(props().gender.unwrap_or_default()),
            "pokemon.form" => Val::S(props().form.unwrap_or_default()),
            "pokemon.friendship" => Val::N(props().friendship.unwrap_or(0) as f64),
            _ => Val::N(0.0),
        }
    }

    /// SpawnablePositionMoLangFunctions.
    fn position(&self, field: &str) -> Val {
        let Some(s) = self.spot else { return Val::N(0.0) };
        let cx = self.cx.borrow();
        match field {
            "light" => Val::N(s.light as f64),
            "sky_light" => Val::N(s.sky as f64),
            "x" => Val::N(s.p[0] as f64),
            "y" => Val::N(s.p[1] as f64),
            "z" => Val::N(s.p[2] as f64),
            "moon_phase" => Val::N((cx.day_time / 24000).rem_euclid(8) as f64),
            "can_see_sky" => Val::N(s.see_sky as u8 as f64),
            // shortcut: biome and world read as their ids (their is_in / is_of functions are below); no player.
            "biome" => Val::S(s.biome.clone()),
            "world" => Val::S(cx.dim.clone()),
            _ => Val::N(0.0),
        }
    }
}

impl Query for Vars<'_, '_> {
    fn var(&self, name: &str) -> Val {
        match name {
            "true" => return Val::N(1.0),
            "false" => return Val::N(0.0),
            _ => {}
        }
        let Some(v) = name.strip_prefix("v.") else { return Val::N(0.0) };
        if v == "weight" {
            return Val::N(self.weight);
        }
        if let Some(f) = v.strip_prefix("spawn_detail.").or_else(|| v.strip_prefix("spawn.")) {
            return self.detail(f);
        }
        if let Some((p, calc)) = self.loc {
            return match v {
                "x" => Val::N(p[0] as f64),
                "y" => Val::N(p[1] as f64),
                "z" => Val::N(p[2] as f64),
                "spawnable_position" => Val::S(calc.to_owned()),
                "world" => Val::S(self.cx.borrow().dim.clone()),
                _ => Val::N(0.0),
            };
        }
        match v.strip_prefix("spawnable_position.") {
            Some(f) => self.position(f),
            None => Val::N(0.0),
        }
    }

    fn call(&self, name: &str, args: &[Val]) -> Val {
        let arg = args.first().and_then(Val::str).unwrap_or("");
        let b = |x: bool| Val::N(x as u8 as f64);
        match name {
            // WorldMoLangFunctions.is_of: the dimension's id.
            "v.world.is_of" | "v.spawnable_position.world.is_of" => b(self.cx.borrow().dim == arg),
            // BiomeMoLangFunctions.is_in / is_of: a tag (#) or the biome's id.
            "v.spawnable_position.biome.is_in" | "v.spawnable_position.biome.is_of" => {
                let Some(s) = self.spot else { return b(false) };
                b(self.cx.borrow_mut().biome_fits(arg, &s.biome))
            }
            _ => Val::N(0.0),
        }
    }
}

fn truthy(v: Val) -> bool {
    match v {
        Val::N(n) => n != 0.0,
        Val::S(s) => s == "true",
    }
}

/// SpawningCondition.isSatisfiedBy for a selector's condition: its type must fit the position's (basic: any, area:
/// any area position, else the same type), then the condition's fields.
fn condition_fits(c: &Value, s: &Spot, cx: &mut Ctx) -> bool {
    let kind = TYPES[s.kind];
    let type_ok = match c["t"].as_str().unwrap_or("basic") {
        "basic" | "area" => true,
        t => t == kind,
    };
    type_ok && super::fits(c, s, cx)
}

fn detail_selects(sel: &DetailSel, d: &Value, cx: &mut Ctx) -> bool {
    match sel {
        DetailSel::All => true,
        DetailSel::Expr(e) => truthy(e.value(0.0, &Vars { detail: Some(d), spot: None, weight: 0.0, loc: None, cx: RefCell::new(&mut *cx) })),
    }
}

fn pos_selects(sel: &PosSel, s: &Spot, cx: &mut Ctx) -> bool {
    match sel {
        PosSel::All => true,
        PosSel::Expr(e) => truthy(e.value(0.0, &Vars { detail: None, spot: Some(s), weight: 0.0, loc: None, cx: RefCell::new(&mut *cx) })),
        PosSel::Cond { conds, antis } => {
            if !conds.is_empty() && !conds.iter().any(|c| condition_fits(c, s, cx)) {
                return false;
            }
            !(!antis.is_empty() && antis.iter().any(|c| condition_fits(c, s, cx)))
        }
    }
}

/// WeightTweakRuleComponent.affectWeight, every rule in turn.
pub(crate) fn affect_weight(spawner: Spawner, d: &Value, s: &Spot, cx: &mut Ctx, mut weight: f64) -> f64 {
    for c in components(spawner) {
        if let Component::Weight { detail, pos, weight: w } = c {
            if detail_selects(detail, d, cx) && pos_selects(pos, s, cx) {
                // The detail and position structs are both set, as Cobblemon's runtime keeps the selectors' variables.
                weight = w.value(0.0, &Vars { detail: Some(d), spot: Some(s), weight, loc: None, cx: RefCell::new(&mut *cx) }).num();
            }
        }
    }
    weight
}

/// FilterRuleComponent.affectSpawnable: false when a selected rule's `allow` is false.
pub(crate) fn allows(spawner: Spawner, d: &Value, s: &Spot, cx: &mut Ctx) -> bool {
    components(spawner).all(|c| match c {
        Component::Filter { detail, pos, allow } if detail_selects(detail, d, cx) && pos_selects(pos, s, cx) => {
            truthy(allow.value(0.0, &Vars { detail: Some(d), spot: Some(s), weight: 0.0, loc: None, cx: RefCell::new(&mut *cx) }))
        }
        _ => true,
    })
}

/// LocationRuleCalculator.isAllowedPosition for the calculator `kind` (an index into TYPES) at `p`.
pub(crate) fn position_allowed(spawner: Spawner, p: [i32; 3], kind: usize, cx: &mut Ctx) -> bool {
    components(spawner).all(|c| match c {
        Component::Location { allow } => {
            truthy(allow.value(0.0, &Vars { detail: None, spot: None, weight: 0.0, loc: Some((p, TYPES[kind])), cx: RefCell::new(&mut *cx) }))
        }
        _ => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_load() {
        // The shipped example is there and disabled.
        let r = rules();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].id, "cobblemon:pikachu_bright");
        assert!(!r[0].enabled && r[0].components.len() == 3);
        assert!(!any(Spawner::Player) && !any(Spawner::Fishing));
        // An enabled copy parses into its three component kinds.
        let on = load(&spawn_rules_data::JSON.replace("\"enabled\":false", "\"enabled\":true"));
        assert!(on[0].enabled);
        assert!(matches!(on[0].components[0], Component::Weight { detail: DetailSel::Expr(_), pos: PosSel::Expr(_), .. }));
        assert!(matches!(on[0].components[1], Component::Filter { .. }));
        assert!(matches!(on[0].components[2], Component::Location { .. }));
        assert!(truthy(Val::S("true".into())) && !truthy(Val::N(0.0)));
    }
}
