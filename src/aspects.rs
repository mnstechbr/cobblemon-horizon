//! A Pokémon's aspects (Pokemon.updateAspects): its species features (FlagSpeciesFeatureProvider,
//! ChoiceSpeciesFeatureProvider and the weighted kind), "shiny", and its gender; and the form they pick
//! (Species.getForm). Data from tools/convert_aspects.py.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::party::rand;

mod data {
    include!("aspects_data.rs");
}

/// Cobblemon config shinyRate: one in this many.
#[allow(non_snake_case)]
pub fn SHINY_RATE() -> u32 {
    crate::config::get().shinyRate.max(1.0) as u32
}

struct Feature {
    keys: Vec<&'static str>,
    flag: bool,
    default: &'static str,
    /// (choice, weight); empty for a flag.
    choices: Vec<(&'static str, u32)>,
    format: &'static str,
}

impl Feature {
    fn aspect(&self, choice: &str) -> String {
        if self.flag { self.keys[0].to_string() } else { self.format.replace("{{choice}}", choice) }
    }
    /// Every aspect this feature can give, to drop the old one before setting another.
    fn all(&self) -> Vec<String> {
        if self.flag { vec![self.keys[0].into()] } else { self.choices.iter().map(|c| self.aspect(c.0)).collect() }
    }
}

/// A form: its aspects, hitbox (width, height), baseScale and eye height (a fraction of the height).
pub struct Form {
    pub aspects: Vec<&'static str>,
    pub hitbox: [f32; 2],
    pub base_scale: f32,
    pub eye: f32,
}

struct Species {
    features: Vec<&'static str>,
    standard: Form,
    forms: Vec<Form>,
}

struct Tables {
    features: HashMap<&'static str, Feature>,
    species: HashMap<&'static str, Species>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables { features: HashMap::new(), species: HashMap::new() };
        let list = |s: &'static str, sep: char| s.split(sep).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        for l in data::TABLE.lines() {
            let f: Vec<&'static str> = l.split('|').collect();
            let num = |i: usize| f.get(i).and_then(|v| v.parse().ok()).unwrap_or(1.0);
            // FormData.eyeHeight: standingEyeHeight, else 0.85.
            let eye = f.get(6).and_then(|v| v.parse().ok()).unwrap_or(0.85);
            let form = |aspects| Form { aspects, hitbox: [num(3), num(4)], base_scale: num(5), eye };
            match f[0] {
                "F" => {
                    let choices = f.get(5).map_or(vec![], |c| {
                        list(c, ',').into_iter().filter_map(|c| c.split_once(':')).map(|(c, w)| (c, w.parse().unwrap_or(1))).collect()
                    });
                    t.features.insert(f[1], Feature { keys: list(f[3], ','), flag: f[2] == "flag", default: f[4], choices, format: f.get(6).copied().unwrap_or("{{choice}}") });
                }
                "S" => { t.species.insert(f[1], Species { features: list(f[2], ','), standard: form(vec![]), forms: vec![] }); }
                "O" => if let Some(s) = t.species.get_mut(f[1]) { s.forms.push(form(list(f[2], '+'))) },
                _ => {}
            }
        }
        t
    })
}

fn features_of(species: &str) -> impl Iterator<Item = &'static Feature> {
    let t = tables();
    t.species.get(species).into_iter().flat_map(|s| &s.features).filter_map(|f| t.features.get(f))
}

/// The aspects a new Pokémon's features start with (each provider's `default`; "random" picks by weight).
pub fn defaults(species: &str) -> Vec<String> {
    let mut out = vec![];
    for f in features_of(species) {
        let choice = if f.flag {
            match f.default {
                "true" => Some(""),
                "random" if rand(2) == 0 => Some(""),
                _ => None,
            }
        } else if f.choices.iter().any(|c| c.0 == f.default) {
            Some(f.default)
        } else if f.default == "random" {
            let total: u32 = f.choices.iter().map(|c| c.1).sum();
            let mut r = rand(total.max(1));
            f.choices.iter().find(|c| { let hit = r < c.1; r = r.saturating_sub(c.1); hit }).map(|c| c.0)
        } else {
            None
        };
        if let Some(c) = choice {
            out.push(f.aspect(c));
        }
    }
    out.extend(crate::interactions::default_aspects(species));
    out
}

/// The aspects AbstractPokedexManager.getHighestKnowledgeFor exempts as form-selecting: the species' form aspects
/// and every value of a choice feature that gives one of them.
pub fn form_selecting(species: &str) -> Vec<String> {
    let Some(s) = tables().species.get(species) else { return vec![] };
    let forms: Vec<&str> = s.forms.iter().flat_map(|f| f.aspects.iter().copied()).collect();
    let mut out: Vec<String> = forms.iter().map(|a| a.to_string()).collect();
    for f in features_of(species).filter(|f| !f.flag) {
        let all = f.all();
        if all.iter().any(|a| forms.contains(&a.as_str())) {
            out.extend(all);
        }
    }
    out
}

/// Does the species list this feature (code-defined ones such as `sheared` included)?
pub fn has_feature(species: &str, key: &str) -> bool { tables().species.get(species).is_some_and(|s| s.features.iter().any(|f| *f == key)) }

/// Whether any registered feature provider takes `key` (SpeciesFeatures' property parsers, species aside).
pub fn known_feature(key: &str) -> bool { tables().features.values().any(|f| f.keys.contains(&key)) || crate::gilded::int_feature(key, Some("0")).is_some() }

/// PokemonProperties' feature words: a bare flag key (`alolan`), `flag=true|false`, or `choicekey=choice`.
/// False when no feature of the species takes it.
pub fn apply(species: &str, aspects: &mut Vec<String>, key: &str, value: Option<&str>) -> bool {
    let Some(f) = features_of(species).find(|f| f.keys.contains(&key)) else { return false };
    let on = if f.flag {
        match value {
            None | Some("true" | "yes") => Some(""),
            Some("false" | "no") => None,
            _ => return false,
        }
    } else {
        match value.and_then(|v| f.choices.iter().find(|c| c.0 == v)) {
            Some(c) => Some(c.0),
            None => return false,
        }
    };
    let old = f.all();
    aspects.retain(|a| !old.contains(a));
    if let Some(c) = on {
        aspects.push(f.aspect(c));
    }
    true
}

/// Pokemon.aspects: feature aspects, then "shiny", then the gender's.
pub fn full(features: &[String], shiny: bool, gender: &str) -> Vec<String> {
    let mut a = features.to_vec();
    if shiny {
        a.push("shiny".into());
    }
    a.push(match gender { "M" => "male", "F" => "female", _ => "genderless" }.into());
    a
}

/// Species.getForm: the last form whose aspects are all present, else the standard form.
pub fn form(species: &str, aspects: &[String]) -> Option<&'static Form> {
    let s = tables().species.get(species)?;
    Some(s.forms.iter().rev().find(|f| f.aspects.iter().all(|a| aspects.iter().any(|x| x == a))).unwrap_or(&s.standard))
}

#[cfg(test)]
#[test]
fn features_and_forms() {
    let mut a = defaults("vulpix");
    assert!(a.is_empty(), "{a:?}");
    assert!(apply("vulpix", &mut a, "alolan", None));
    assert_eq!(a, ["alolan"]);
    assert!(!apply("vulpix", &mut a, "galarian", None));
    assert_eq!(form("vulpix", &a).unwrap().base_scale, 0.6);
    assert_eq!(form("vulpix", &[]).unwrap().base_scale, 0.7);
    assert_eq!(form("vulpix", &[]).unwrap().eye, 0.85);
    assert_eq!(form("arbok", &[]).unwrap().eye, 0.9);
    assert_eq!(form("exeggutor", &["alolan".into()]).unwrap().eye, 0.96);
    assert!(apply("vulpix", &mut a, "alolan", Some("false")) && a.is_empty());
    let mut b = defaults("basculin");
    assert_eq!(b, ["redstriped"]);
    assert!(apply("basculin", &mut b, "striped", Some("blue")));
    assert_eq!(b, ["bluestriped"]);
    assert_eq!(full(&b, true, "F"), ["bluestriped", "shiny", "female"]);
}
