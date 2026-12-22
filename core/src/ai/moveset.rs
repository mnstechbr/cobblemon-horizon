//! Moveset builders (MovesetBuilder, DefaultMovesetBuilder, MoveSelector) over moveset_builders/*.json and
//! move_weights.json (moveset_data.rs, tools/convert_moveset.py): Pokemon.initializeMovesetFromDefault builds a new
//! Pokémon's moves with `cobblemon:wild` (`cobblemon:alpha` for an alpha), and the `moveset_builders` property picks
//! one of the named builders (PokemonProperties.apply).
//! Builds from the Pokémon's form (its aspects): the form's learnset, types and base stats. No species uses
//! signatureMoves or defaultWildMovesetBuilder in 1.8.4, so neither is read.
use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use super::moveset_data;
use crate::battle::team::MoveSlot;
use crate::party::{self, rand, Pokemon};

pub const WILD: &str = "cobblemon:wild";
pub const ALPHA: &str = "cobblemon:alpha";

fn builders() -> &'static HashMap<String, Vec<Vec<String>>> {
    static B: OnceLock<HashMap<String, Vec<Vec<String>>>> = OnceLock::new();
    B.get_or_init(|| serde_json::from_str(moveset_data::BUILDERS).unwrap_or_default())
}

/// MoveTemplate.weight: move_weights.json, else 50 (Moves.load).
fn weight(m: &str) -> f32 {
    static W: OnceLock<HashMap<String, Value>> = OnceLock::new();
    W.get_or_init(|| serde_json::from_str(moveset_data::WEIGHTS).unwrap_or_default()).get(m).and_then(Value::as_f64).map_or(50.0, |w| w as f32)
}

/// A builder id the way MovesetBuilderReferenceAdapter reads it (namespace defaulting to cobblemon).
fn key(id: &str) -> String {
    if id.contains(':') { id.to_lowercase() } else { format!("cobblemon:{}", id.to_lowercase()) }
}

pub fn exists(id: &str) -> bool {
    builders().contains_key(&key(id))
}

/// The form's Learnset: level-up moves by level, TM and egg moves (unknown moves left out, as Moves.getByName does).
struct Learnset {
    level: Vec<(u32, &'static str)>,
    tm: Vec<&'static str>,
    egg: Vec<&'static str>,
}

fn learnset(species: &str, form: &str) -> Learnset {
    let known = |m: &&str| party::move_data(m).is_some();
    let lines: Vec<Vec<&'static str>> = crate::pokedex::extra::LEARNSETS.lines().map(|l| l.split('|').collect::<Vec<_>>()).filter(|f| f.first() == Some(&species)).collect();
    let line = lines.iter().find(|f| f.get(1) == Some(&form)).or_else(|| lines.iter().find(|f| f.get(1) == Some(&"Normal"))).or(lines.first());
    let list = |i: usize| line.and_then(|f| f.get(i)).map_or(vec![], |s| s.split(',').filter(|m| !m.is_empty()).collect::<Vec<_>>());
    let level = match line {
        Some(_) => list(2).into_iter().filter_map(|e| e.split_once(':').and_then(|(l, m)| Some((l.parse().ok()?, m)))).filter(|(_, m)| known(m)).collect(),
        None => party::species(species).map(|s| s.level_moves.iter().map(|(l, m)| (*l, m.as_str())).filter(|(_, m)| known(m)).collect()).unwrap_or_default(),
    };
    Learnset { level, tm: list(3).into_iter().filter(known).collect(), egg: list(4).into_iter().filter(known).collect() }
}

fn category(m: &str) -> &'static str {
    party::move_data(m).map_or("status", |d| d.category.as_str())
}

/// `weightedSelection { it.getSelectionWeight(form) }` (CollectionUtils): None when every weight is 0.
fn weighted(moves: &[&'static str], roll: &mut dyn FnMut() -> f32) -> Option<&'static str> {
    let sum: f32 = moves.iter().map(|m| weight(m).max(0.0)).sum();
    let chosen = roll() * sum;
    let mut acc = 0.0;
    for m in moves {
        let w = weight(m);
        if w > 0.0 {
            acc += w;
            if acc >= chosen {
                return Some(*m);
            }
        }
    }
    None
}

/// MoveSelector.selectors[name](form, learnset, level, chosenMoves).
fn select(name: &str, types: &[String], base: [u32; 6], ls: &Learnset, level: u32, chosen: &[&str], roll: &mut dyn FnMut() -> f32) -> Option<&'static str> {
    let fresh = |m: &&str| !chosen.contains(m);
    // learnset.getLevelUpMovesUpTo(level): by ascending level, distinct.
    let mut upto: Vec<&'static str> = vec![];
    let mut sorted = ls.level.clone();
    sorted.sort_by_key(|(l, _)| *l);
    for (l, m) in sorted {
        if l <= level && !upto.contains(&m) {
            upto.push(m);
        }
    }
    // The last level (from the highest at or below `level`) with a fitting move not chosen yet.
    let last = |ok: &dyn Fn(&str) -> bool, roll: &mut dyn FnMut() -> f32| -> Option<&'static str> {
        let mut levels: Vec<u32> = ls.level.iter().map(|(l, _)| *l).filter(|l| *l <= level).collect();
        levels.sort_unstable_by(|a, b| b.cmp(a));
        levels.dedup();
        for lv in levels {
            let mut moves: Vec<&'static str> = vec![];
            for (_, m) in ls.level.iter().filter(|(l, m)| *l == lv && ok(m) && fresh(m)) {
                if !moves.contains(m) {
                    moves.push(*m);
                }
            }
            if !moves.is_empty() {
                return weighted(&moves, roll);
            }
        }
        None
    };
    let stab = |m: &str| party::move_data(m).is_some_and(|d| types.iter().any(|t| *t == d.kind));
    let pick = |pool: Vec<&'static str>, roll: &mut dyn FnMut() -> f32| weighted(&pool, roll);
    let from_upto = |ok: &dyn Fn(&str) -> bool| upto.iter().copied().filter(|m| fresh(m) && ok(m)).collect::<Vec<_>>();
    let not_upto = |list: &[&'static str], ok: &dyn Fn(&str) -> bool| list.iter().copied().filter(|m| fresh(m) && !upto.contains(m) && ok(m)).collect::<Vec<_>>();
    match name {
        "last_levelup" => last(&|_| true, roll),
        "last_offensive" => last(&|m| category(m) != "status", roll),
        "last_suitable_offensive" => {
            let (atk, spa) = (base[1], base[3]);
            last(&move |m| match category(m) {
                "physical" => atk >= spa,
                "special" => spa >= atk,
                _ => false,
            }, roll)
        }
        "last_status" => last(&|m| category(m) == "status", roll),
        "levelup" => pick(from_upto(&|_| true), roll),
        "stab" => pick(from_upto(&|m| stab(m) && category(m) != "status"), roll),
        "stab_physical" => pick(from_upto(&|m| stab(m) && category(m) == "physical"), roll),
        "stab_special" => pick(from_upto(&|m| stab(m) && category(m) == "special"), roll),
        "physical" => pick(from_upto(&|m| category(m) == "physical"), roll),
        "special" => pick(from_upto(&|m| category(m) == "special"), roll),
        "offensive" => pick(from_upto(&|m| category(m) != "status"), roll),
        "status" => pick(from_upto(&|m| category(m) == "status"), roll),
        "tm" => pick(not_upto(&ls.tm, &|_| true), roll),
        "stab_tm" => pick(not_upto(&ls.tm, &stab), roll),
        "egg" => pick(not_upto(&ls.egg, &|_| true), roll),
        _ => None,
    }
}

fn roll_f() -> f32 {
    rand(1 << 24) as f32 / (1u32 << 24) as f32
}

/// DefaultMovesetBuilder.build(pokemon.form, pokemon.level): the first selector of each slot that finds a move;
/// tackle when none did (Moves.getExceptional).
pub fn build(builder: &str, p: &Pokemon) -> Vec<MoveSlot> {
    let form = crate::pokedex::data().species.get(p.species.as_str()).map(|s| s.form(&p.all_aspects()));
    build_with(builder, &p.species, form, p.level, &mut roll_f)
}

fn build_with(builder: &str, species: &str, form: Option<&crate::pokedex::Form>, level: u32, roll: &mut dyn FnMut() -> f32) -> Vec<MoveSlot> {
    let slots = builders().get(&key(builder)).or_else(|| builders().get(WILD)).cloned().unwrap_or_default();
    let (types, base) = match form {
        Some(f) => (f.types.iter().map(|t| t.to_lowercase()).collect(), f.stats),
        None => party::species(species).map_or((vec![], [50; 6]), |s| (s.types.clone(), s.base)),
    };
    let ls = learnset(species, form.map_or("Normal", |f| f.name));
    let mut chosen: Vec<&'static str> = vec![];
    for slot in &slots {
        if let Some(m) = slot.iter().find_map(|sel| select(sel, &types, base, &ls, level, &chosen, roll)) {
            chosen.push(m);
        }
    }
    if chosen.is_empty() {
        chosen.push("tackle");
    }
    chosen
        .into_iter()
        .map(|m| {
            let pp = party::move_data(m).map_or(10, |d| d.pp);
            MoveSlot { id: m.into(), pp, max_pp: pp }
        })
        .collect()
}

/// Pokemon.isAlpha.
pub fn is_alpha(p: &Pokemon) -> bool {
    p.is_alpha
}

/// Pokemon.initializeMovesetFromDefault: `cobblemon:alpha` for an alpha, else the wild builder.
pub fn initialize_default(p: &mut Pokemon) {
    p.moves = build(if is_alpha(p) { ALPHA } else { WILD }, p);
}

/// PokemonProperties.apply's movesetBuilders: one of the known builders at random (unknown ids are skipped).
/// True when one was applied.
pub fn apply_builders(p: &mut Pokemon, ids: &[String]) -> bool {
    let known: Vec<&String> = ids.iter().filter(|i| exists(i)).collect();
    let Some(id) = known.get(rand(known.len().max(1) as u32) as usize) else { return false };
    p.moves = build(id, p);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moveset_builders() {
        let mut half = || 0.5;
        // bulbasaur 5: tackle/growl at 1, vinewhip at 3. wild: last_offensive -> vinewhip, then the level 1 pair.
        let m: Vec<String> = build_with(WILD, "bulbasaur", None, 5, &mut half).into_iter().map(|s| s.id).collect();
        assert_eq!(m.first().map(String::as_str), Some("vinewhip"));
        assert_eq!(m.len(), 3);
        assert!(m.contains(&"tackle".into()) && m.contains(&"growl".into()));
        // no moves at all: tackle
        assert_eq!(build_with(WILD, "notaspecies", None, 5, &mut half).into_iter().map(|s| s.id).collect::<Vec<_>>(), ["tackle"]);
        // alpha: TM slots never repeat level-up moves
        let a = build_with(ALPHA, "bulbasaur", None, 20, &mut half);
        assert!(a.len() == 4 && a.iter().all(|s| a.iter().filter(|t| t.id == s.id).count() == 1));
        assert!(exists("alpha") && exists("cobblemon:wild") && !exists("nope"));
        assert_eq!(weight("terablast"), 0.0);
        assert_eq!(weight("tackle"), 50.0);
        assert_eq!(weighted(&["terablast"], &mut half), None);
        // the form's learnset: Alolan Vulpix gets powdersnow, Kantonian ember
        let mut v = Pokemon::new("vulpix", 1).unwrap();
        let ids = |v: &Pokemon| build_with(WILD, "vulpix", crate::pokedex::data().species.get("vulpix").map(|s| s.form(&v.all_aspects())), 1, &mut || 0.5).into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert!(ids(&v).contains(&"ember".into()));
        v.aspects = vec!["alolan".into()];
        assert!(ids(&v).contains(&"powdersnow".into()) && !ids(&v).contains(&"ember".into()));
    }
}
