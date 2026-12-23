//! What the radar should point out. Terms are alternatives: one match is enough.
//! They are kept as text (`shiny,type:fire,level:<20`), so the settings file can hold them.
use cobblemon::explorer_api as api;
use serde_json::Value;

pub(super) const STATS: [&str; 6] = ["hp", "atk", "def", "spa", "spd", "spe"];
pub(super) const TIERS: [&str; 5] = ["common", "uncommon", "rare", "ultra-rare", "boss"];
pub(super) const TYPES: [&str; 18] = [
    "normal", "fire", "water", "grass", "electric", "ice", "fighting", "poison", "ground",
    "flying", "psychic", "bug", "rock", "ghost", "dragon", "dark", "steel", "fairy",
];
const MAX_TERMS: usize = 32;

#[derive(Clone, Debug, PartialEq)]
enum Term {
    Species(String),
    Shiny,
    Alpha,
    Uncaught,
    Type(String),
    Ability(String),
    Gender(&'static str),
    Level(u64, u64),
    Size(String),
    Ev([bool; 6]),
    Label(String),
    Tier(String),
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn level(text: &str) -> Option<Term> {
    let number = |s: &str| s.trim().parse::<u64>().ok();
    if let Some(n) = text.strip_prefix('<') {
        return Some(Term::Level(0, number(n)?.checked_sub(1)?));
    }
    if let Some(n) = text.strip_prefix('>') {
        return Some(Term::Level(number(n)?.checked_add(1)?, u64::MAX));
    }
    if let Some((a, b)) = text.split_once('-') {
        let (a, b) = (number(a)?, number(b)?);
        return Some(Term::Level(a.min(b), a.max(b)));
    }
    number(text).map(|n| Term::Level(n, n))
}

fn term(text: &str) -> Option<Term> {
    let Some((kind, value)) = text.split_once(':') else {
        return match text {
            "shiny" => Some(Term::Shiny),
            "alpha" => Some(Term::Alpha),
            "uncaught" => Some(Term::Uncaught),
            _ => Some(plain(text)).filter(|s| !s.is_empty()).map(Term::Species),
        };
    };
    let name = plain(value);
    if name.is_empty() {
        return None;
    }
    match kind {
        "type" => TYPES.contains(&name.as_str()).then_some(Term::Type(name)),
        "ability" => Some(Term::Ability(name)),
        "gender" => match name.as_str() {
            "m" | "male" => Some(Term::Gender("M")),
            "f" | "female" => Some(Term::Gender("F")),
            "n" | "genderless" => Some(Term::Gender("N")),
            _ => None,
        },
        "level" => level(value),
        "size" => ["xs", "s", "m", "l", "xl"]
            .contains(&name.as_str())
            .then_some(Term::Size(name)),
        "ev" => {
            let mut wanted = [false; 6];
            for part in value.split('+') {
                wanted[STATS.iter().position(|s| *s == part)?] = true;
            }
            Some(Term::Ev(wanted))
        }
        "label" => Some(Term::Label(name)),
        "tier" => TIERS
            .contains(&value)
            .then(|| Term::Tier(value.to_owned())),
        _ => None,
    }
}

impl Term {
    /// `known` is the player's dex knowledge of the species, `tiers` where it can spawn around them.
    fn fits(&self, species: &str, info: &Value, known: u64, tiers: &Value) -> bool {
        let has = |list: &Value, name: &str| {
            list.as_array()
                .is_some_and(|l| l.iter().filter_map(Value::as_str).any(|s| plain(s) == name))
        };
        match self {
            // "mew" is a species of its own, "char" is a search.
            Term::Species(s) if api::species().contains(&s.as_str()) => species == s,
            Term::Species(s) => species.contains(s.as_str()),
            Term::Shiny => info["shiny"] == true,
            Term::Alpha => info["alpha"] == true,
            Term::Uncaught => known < 2,
            Term::Type(t) => has(&info["types"], t),
            Term::Ability(a) => info["ability"].as_str().is_some_and(|s| plain(s) == *a),
            Term::Gender(g) => info["gender"].as_str() == Some(*g),
            Term::Level(lo, hi) => info["level"].as_u64().is_some_and(|l| (*lo..=*hi).contains(&l)),
            Term::Size(s) => info["size"].as_str().is_some_and(|v| v.eq_ignore_ascii_case(s)),
            Term::Ev(wanted) => wanted
                .iter()
                .enumerate()
                .all(|(i, w)| !w || info["ev"][i].as_u64().is_some_and(|n| n > 0)),
            Term::Label(l) => has(&info["labels"], l),
            Term::Tier(t) => tiers
                .as_array()
                .is_some_and(|l| l.iter().any(|v| v.as_str() == Some(t))),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filter {
    words: Vec<String>,
    terms: Vec<Term>,
}

impl Filter {
    pub(super) fn parse(text: &str) -> Self {
        let mut filter = Self::default();
        for word in text.split(',') {
            filter.add(word);
        }
        filter
    }
    pub(super) fn text(&self) -> String {
        self.words.join(",")
    }
    pub(super) fn words(&self) -> &[String] {
        &self.words
    }
    pub(super) fn has(&self, word: &str) -> bool {
        self.words.iter().any(|w| w == word)
    }
    pub(super) fn needs_tiers(&self) -> bool {
        self.terms.iter().any(|t| matches!(t, Term::Tier(_)))
    }
    /// False when the text means nothing.
    pub(super) fn add(&mut self, word: &str) -> bool {
        let word = word.trim().to_lowercase();
        let Some(term) = term(&word).filter(|_| word.chars().count() <= 40) else {
            return false;
        };
        if !self.has(&word) && self.words.len() < MAX_TERMS {
            self.words.push(word);
            self.terms.push(term);
        }
        true
    }
    pub(super) fn remove(&mut self, word: &str) {
        if let Some(i) = self.words.iter().position(|w| w == word) {
            self.words.remove(i);
            self.terms.remove(i);
        }
    }
    pub(super) fn toggle(&mut self, word: &str) {
        if self.has(word) {
            self.remove(word);
        } else {
            self.add(word);
        }
    }
    fn ev_word(&self) -> Option<&String> {
        self.words.iter().find(|w| w.starts_with("ev:"))
    }
    pub(super) fn has_ev(&self, stat: &str) -> bool {
        self.ev_word()
            .is_some_and(|w| w[3..].split('+').any(|s| s == stat))
    }
    /// EVs form one term: the Pokémon must give all of them.
    pub(super) fn toggle_ev(&mut self, stat: &str) {
        let old = self.ev_word().cloned();
        let on: Vec<_> = STATS
            .into_iter()
            .filter(|s| self.has_ev(s) != (*s == stat))
            .collect();
        if let Some(old) = old {
            self.remove(&old);
        }
        if !on.is_empty() {
            self.add(&format!("ev:{}", on.join("+")));
        }
    }
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    /// A radar row: name key, label, entity, position, info, knowledge, tiers.
    pub(super) fn keeps(&self, row: &Value) -> bool {
        let species = row[0]
            .as_str()
            .and_then(|k| k.strip_prefix("cobblemon.species."))
            .and_then(|k| k.strip_suffix(".name"))
            .unwrap_or_default();
        self.terms.is_empty()
            || self
                .terms
                .iter()
                .any(|t| t.fits(species, &row[4], row[5].as_u64().unwrap_or(0), &row[6]))
    }
}

#[cfg(test)]
fn row(species: &str, info: Value) -> Value {
    serde_json::json!([format!("cobblemon.species.{species}.name"), "", 1, [0, 0, 0], info, 2, ["rare"]])
}

#[test]
fn any_term_is_enough_and_no_term_shows_everything() {
    let info = serde_json::json!({"level": 14, "gender": "F", "shiny": false, "alpha": true,
        "types": ["fire", "flying"], "ability": "blaze", "size": "XL", "ev": [0, 0, 0, 1, 0, 2],
        "labels": ["gen1", "not_modeled"]});
    let row = row("charizard", info);
    assert!(Filter::default().keeps(&row));
    for yes in [
        "alpha", "char", "charizard", "type:flying", "ability:Blaze", "gender:female", "level:14",
        "level:<15", "level:>13", "level:20-10", "size:xl", "ev:spe", "ev:spa+spe", "label:gen1",
        "tier:rare", "shiny,type:fire",
    ] {
        assert!(Filter::parse(yes).keeps(&row), "{yes}");
    }
    for no in [
        "shiny", "uncaught", "mew", "type:water", "ability:torrent", "gender:m", "level:<14",
        "level:>14", "size:l", "ev:atk+spe", "label:legendary", "tier:common",
    ] {
        assert!(!Filter::parse(no).keeps(&row), "{no}");
    }
}

#[test]
fn species_names_win_over_searches() {
    let filter = Filter::parse("mew");
    assert!(filter.keeps(&row("mew", Value::Null)));
    assert!(!filter.keeps(&row("mewtwo", Value::Null)));
    assert!(Filter::parse("Mr. Mime").keeps(&row("mrmime", Value::Null)));
}

#[test]
fn filters_survive_the_settings_file_and_drop_nonsense() {
    let mut filter = Filter::parse("shiny,,type:cheese,level:x,level:<0,size:huge,ev:luck,color:red, Type:Fire ,shiny");
    assert_eq!(filter.text(), "shiny,type:fire");
    filter.toggle("shiny");
    filter.toggle_ev("atk");
    filter.toggle_ev("spe");
    assert_eq!(filter.text(), "type:fire,ev:atk+spe");
    filter.toggle_ev("atk");
    assert!(filter.has_ev("spe") && !filter.has_ev("atk"));
    filter.toggle_ev("spe");
    assert_eq!(Filter::parse(&filter.text()), filter);
    assert_eq!(filter.text(), "type:fire");
}
