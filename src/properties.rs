//! PokemonProperties (api/pokemon/PokemonProperties.kt): parse, apply, matches and create, with every property
//! key of 1.8.4 and the custom property types Cobblemon registers (species features, aspect/unaspect,
//! hiddenability, uncatchable, battle_clone, label, freeze_frame, no_ai, held_item_visible).
//! Values the Pokemon struct has no field for (labels, custom flags but held_item_visible) live in `Pokemon.extra` under EXTRA_KEYS'
//! names; the rest use the struct's own fields.
//! `moveset_builders` picks one of the named builders (ai/moveset.rs).
//! `originaltrainer=<name or UUID>` reads the server's profile cache through `lookup_ot` (apply has no host).
use serde_json::{json, Value};

use crate::battle::team::MoveSlot;
use crate::party::{self, move_data, rand, species, Pokemon};

/// The `extra` keys apply writes.
pub const EXTRA_KEYS: &[&str] = &["labels"];
/// Stats.PERMANENT's names as property prefixes, in the struct's order (hp, atk, def, spa, spd, spe).
const STATS: [&str; 6] = ["hp", "attack", "defence", "special_attack", "special_defence", "speed"];
/// Statuses' persistent ids and their Showdown names.
const STATUSES: &[(&str, &str)] = &[("poison", "psn"), ("poisonbadly", "tox"), ("paralysis", "par"), ("sleep", "slp"), ("frozen", "frz"), ("burn", "brn")];
const TYPES: &[&str] = &["normal", "fire", "water", "grass", "electric", "ice", "fighting", "poison", "ground", "flying", "psychic", "bug", "rock", "ghost", "dragon", "dark", "steel", "fairy"];
/// TeraTypes: the elemental ones and stellar.
const TERA: &[&str] = &["normal", "fire", "water", "grass", "electric", "ice", "fighting", "poison", "ground", "flying", "psychic", "bug", "rock", "ghost", "dragon", "dark", "steel", "fairy", "stellar"];
/// The flag custom properties kept in `extra` (key aliases → stored name).
const FLAGS: &[(&[&str], &str)] = &[
    (&["uncatchable"], "uncatchable"),
    (&["battle_clone", "battleclone"], "battle_clone"),
    (&["freeze_frame", "freezeframe"], "freeze_frame"),
    (&["no_ai", "noai"], "no_ai"),
    (&["held_item_visible", "helditemvisible"], "held_item_visible"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Properties {
    pub original: String,
    pub species: Option<String>,
    pub nickname: Option<String>,
    pub form: Option<String>,
    pub shiny: Option<bool>,
    /// M, F or N.
    pub gender: Option<String>,
    pub level: Option<u32>,
    pub friendship: Option<u32>,
    pub fullness: Option<i32>,
    pub pokeball: Option<String>,
    pub nature: Option<String>,
    pub ability: Option<String>,
    /// Showdown name.
    pub status: Option<String>,
    pub elemental_type: Option<String>,
    pub tera_type: Option<String>,
    pub dmax_level: Option<i32>,
    pub gmax_factor: Option<bool>,
    pub tradeable: Option<bool>,
    /// OriginalTrainerType: "none", "player" or "npc".
    pub ot_type: Option<String>,
    pub ot: Option<String>,
    /// The profile cache's entry for `ot` (by name or UUID), filled by `lookup_ot`.
    pub ot_profile: Option<(u128, String)>,
    pub moves: Option<Vec<String>>,
    pub moveset_builders: Option<Vec<String>>,
    pub held_item: Option<String>,
    pub min_perfect_ivs: Option<u32>,
    pub scale_modifier: Option<f64>,
    pub alpha: Option<bool>,
    pub ivs: [Option<u32>; 6],
    pub evs: [Option<u32>; 6],
    pub hidden_ability: Option<bool>,
    pub aspects_add: Vec<String>,
    pub aspects_remove: Vec<String>,
    pub labels: Vec<String>,
    pub flags: Vec<(&'static str, bool)>,
    /// Leftover words, tried as the species' features (SpeciesFeatures' property types).
    pub features: Vec<(String, Option<String>)>,
}

/// String.splitMap(" ", "="): keys lowercased, `key="quoted value"` and `"quoted word"` kept whole.
fn split_map(s: &str) -> Vec<(String, Option<String>)> {
    let mut out = vec![];
    let mut joiner: Option<String> = None;
    for arg in s.split(' ') {
        if let Some(j) = joiner.as_mut() {
            if arg.ends_with('"') {
                j.push(' ');
                j.push_str(&arg[..arg.len() - 1]);
                let j = joiner.take().unwrap();
                let mut parts = j.split('=');
                let key = parts.next().unwrap_or("").to_lowercase();
                out.push((key, j.contains('=').then(|| parts.next().unwrap_or("").to_string())));
            } else {
                j.push(' ');
                j.push_str(arg);
            }
        } else if let Some(i) = arg.find('=') {
            let (key, value) = (arg[..i].to_lowercase(), &arg[i + 1..]);
            if let Some(v) = value.strip_prefix('"') {
                if v.ends_with('"') && !v.is_empty() {
                    out.push((key, Some(v[..v.len() - 1].to_string())));
                } else {
                    joiner = Some(format!("{key}={v}"));
                }
            } else {
                out.push((key, Some(value.to_string())));
            }
        } else if arg.len() >= 2 && arg.starts_with('"') && arg.ends_with('"') {
            out.push((arg.to_lowercase()[1..arg.len() - 1].to_string(), None));
        } else if !arg.contains('"') {
            out.push((arg.to_lowercase(), None));
        }
    }
    // `"a b".split(" ")` yields empty strings for repeated spaces, which Kotlin keeps as empty keys; they match nothing.
    out.retain(|(k, _)| !k.is_empty());
    out
}

type Pairs = Vec<(String, Option<String>)>;

fn find_last(pairs: &Pairs, labels: &[&str]) -> Option<usize> {
    pairs.iter().rposition(|(k, _)| labels.contains(&k.as_str()))
}

/// parseString: the value, when not blank.
fn string(pairs: &Pairs, labels: &[&str]) -> Option<String> {
    find_last(pairs, labels).and_then(|i| pairs[i].1.clone()).filter(|v| !v.trim().is_empty())
}

fn int(pairs: &Pairs, labels: &[&str]) -> Option<i32> {
    string(pairs, labels)?.parse::<f64>().ok().map(|d| d as i32)
}

/// parseBooleanProperty: removes the pair; bare is true.
fn boolean(pairs: &mut Pairs, labels: &[&str]) -> Option<bool> {
    let i = find_last(pairs, labels)?;
    let (_, v) = pairs.remove(i);
    match v.map(|v| v.to_lowercase()).as_deref() {
        None | Some("true" | "yes") => Some(true),
        Some("false" | "no") => Some(false),
        _ => None,
    }
}

/// asIdentifierDefaultingNamespace's path when the namespace is cobblemon's (or none).
fn cobblemon_path(v: &str) -> Option<String> {
    let v = v.to_lowercase();
    match v.split_once(':') {
        Some(("cobblemon", p)) => Some(p.into()),
        Some(_) => None,
        None => Some(v),
    }
}

/// parsePropertyOfCollection with labels optional: `gender=female` or a bare `female`.
fn collection(pairs: &mut Pairs, labels: &[&str], values: &[&str]) -> Option<String> {
    if let Some(i) = find_last(pairs, labels) {
        let v = pairs[i].1.as_ref()?.to_lowercase();
        let hit = values.iter().find(|x| **x == v)?;
        pairs.remove(i);
        return Some(hit.to_string());
    }
    let i = pairs.iter().position(|(k, v)| v.is_none() && values.contains(&k.as_str()))?;
    Some(pairs.remove(i).0)
}

fn clean_species(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == ':').collect()
}

/// parseSpeciesIdentifier: `species=<id>`, or the first bare word naming a species (or `random`).
fn parse_species(pairs: &mut Pairs) -> Option<String> {
    if let Some(i) = find_last(pairs, &["species"]) {
        let v = clean_species(pairs[i].1.as_ref()?);
        if v == "random" {
            return Some(v);
        }
        return cobblemon_path(&v).filter(|p| species(p).is_some());
    }
    let i = pairs.iter().position(|(k, v)| (v.is_none() && k == "random") || cobblemon_path(&clean_species(k)).is_some_and(|p| species(&p).is_some()))?;
    let (k, _) = pairs.remove(i);
    if k == "random" { Some(k) } else { cobblemon_path(&clean_species(&k)) }
}

/// The display form id compared to `form=`: Form.formOnlyShowdownId (lowercase, no separators, "" standard).
fn form_id(name: &str) -> String {
    if name == "Normal" { String::new() } else { name.to_lowercase().replace(['-', ' ', '_'], "") }
}

impl Properties {
    /// PokemonProperties.parse.
    /// server.profileCache for `ot`: by name for a 3-16 character one, by UUID for a 36 character one.
    pub fn lookup_ot(mut self, host: &dyn mod_api::ServerHost) -> Self {
        let profile = match self.ot.as_deref() {
            Some(o) if (3..=16).contains(&o.len()) => host.profile_by_name(o),
            Some(o) => u128::from_str_radix(&o.replace('-', ""), 16).ok().and_then(|u| host.profile_by_uuid(u)),
            None => None,
        };
        self.ot_profile = profile.map(|g| (g.uuid, g.name));
        self
    }

    pub fn parse(s: &str) -> Properties {
        let cfg = crate::config::get();
        let mut pairs = split_map(s);
        let mut p = Properties { original: s.into(), ..Default::default() };
        // Custom properties first, as Kotlin registers them: they take their pairs out.
        let take_all = |pairs: &mut Pairs, keys: &[&str]| -> Vec<Option<String>> {
            let mut out = vec![];
            pairs.retain(|(k, v)| if keys.contains(&k.as_str()) { out.push(v.clone()); false } else { true });
            out
        };
        p.aspects_add = take_all(&mut pairs, &["aspect"]).into_iter().flatten().collect();
        p.aspects_remove = take_all(&mut pairs, &["unaspect"]).into_iter().flatten().collect();
        p.labels = take_all(&mut pairs, &["label"]).into_iter().flatten().map(|l| l.to_lowercase()).collect();
        p.hidden_ability = take_all(&mut pairs, &["hiddenability", "ha"]).into_iter().last().and_then(|v| match v.as_deref().map(str::to_lowercase).as_deref() {
            None | Some("true" | "yes") => Some(true),
            Some("false" | "no") => Some(false),
            _ => None,
        });
        for (keys, name) in FLAGS {
            if let Some(v) = take_all(&mut pairs, keys).into_iter().last() {
                p.flags.push((name, !matches!(v.as_deref().map(str::to_lowercase).as_deref(), Some("false" | "no"))));
            }
        }
        p.gender = collection(&mut pairs, &["gender"], &["male", "female", "genderless"]).map(|g| match g.as_str() { "male" => "M", "female" => "F", _ => "N" }.into());
        p.level = int(&pairs, &["level", "lvl", "l"]).map(|l| l.clamp(1, cfg.maxPokemonLevel) as u32);
        p.shiny = boolean(&mut pairs, &["shiny", "s"]);
        p.alpha = boolean(&mut pairs, &["alpha", "is_alpha"]);
        p.species = parse_species(&mut pairs);
        p.form = find_last(&pairs, &["form"]).map(|i| pairs.remove(i)).and_then(|(_, v)| v);
        p.friendship = int(&pairs, &["friendship"]).map(|f| f.clamp(0, cfg.maxPokemonFriendship) as u32);
        p.fullness = int(&pairs, &["fullness"]);
        p.pokeball = string(&pairs, &["pokeball"]).and_then(|v| cobblemon_path(&v)).filter(|b| crate::ball::BALLS.contains(&b.as_str())).map(|b| format!("cobblemon:{b}"));
        p.nature = string(&pairs, &["nature"]).and_then(|v| cobblemon_path(&v)).filter(|n| party::NATURES.contains(&n.as_str()));
        p.ability = string(&pairs, &["ability"]).map(|a| a.to_lowercase());
        p.status = string(&pairs, &["status"]).and_then(|v| {
            let v = v.to_lowercase();
            let v = v.strip_prefix("cobblemon:").unwrap_or(&v).to_string();
            STATUSES.iter().find(|(id, sd)| *id == v || *sd == v).map(|s| s.1.to_string())
        });
        p.nickname = string(&pairs, &["nickname", "nick"]);
        p.elemental_type = string(&pairs, &["type", "elemental_type"]).map(|t| t.to_lowercase()).filter(|t| TYPES.contains(&t.as_str()));
        p.tera_type = string(&pairs, &["tera_type", "tera"]).and_then(|v| cobblemon_path(&v)).filter(|t| TERA.contains(&t.as_str()));
        p.dmax_level = int(&pairs, &["dmax_level", "dmax"]).map(|d| d.clamp(0, cfg.maxDynamaxLevel));
        p.gmax_factor = boolean(&mut pairs, &["gmax_factor", "gmax"]);
        p.tradeable = boolean(&mut pairs, &["tradeable", "tradable"]);
        p.ot_type = collection(&mut pairs, &["originaltrainertype", "ottype"], &["none", "player", "npc"]);
        p.ot = find_last(&pairs, &["originaltrainer", "ot"]).map(|i| pairs.remove(i)).and_then(|(_, v)| v).filter(|s| (3..=16).contains(&s.len()) || (s.len() == 36 && s.matches('-').count() == 4));
        p.moves = string(&pairs, &["moves"]).map(|m| m.split(',').map(str::to_owned).collect());
        p.moveset_builders = string(&pairs, &["moveset_builders", "movesetbuilders", "moveset_builder", "movesetbuilder"]).map(|m| m.split(',').map(str::to_owned).collect());
        p.held_item = string(&pairs, &["helditem", "held_item"]);
        p.min_perfect_ivs = int(&pairs, &["min_perfect_ivs"]).map(|n| n.clamp(0, 6) as u32);
        p.scale_modifier = string(&pairs, &["scale_modifier"]).and_then(|v| v.parse().ok());
        for (i, stat) in STATS.iter().enumerate() {
            p.ivs[i] = int(&pairs, &[&format!("{stat}_iv")]).map(|v| v.clamp(0, 31) as u32);
            p.evs[i] = int(&pairs, &[&format!("{stat}_ev")]).map(|v| v.clamp(0, 252) as u32);
        }
        // What no standard key reads is left for the species features (applied once the species is known).
        const STANDARD: &[&str] = &["level", "lvl", "l", "friendship", "fullness", "pokeball", "nature", "ability", "status", "nickname", "nick", "type",
            "elemental_type", "tera_type", "tera", "dmax_level", "dmax", "moves", "moveset_builders", "movesetbuilders", "moveset_builder", "movesetbuilder",
            "helditem", "held_item", "min_perfect_ivs", "scale_modifier"];
        p.features = pairs.into_iter().filter(|(k, _)| !STANDARD.contains(&k.as_str()) && !(k.ends_with("_iv") || k.ends_with("_ev"))).collect();
        p
    }

    fn species_now(&self) -> Option<String> {
        match self.species.as_deref() {
            Some("random") => {
                let all: Vec<&str> = crate::species::SPECIES.iter().map(|s| s.0).filter(|s| species(s).is_some()).collect();
                all.get(rand(all.len() as u32) as usize).map(|s| s.to_string())
            }
            s => s.map(str::to_owned),
        }
    }

    /// PokemonProperties.apply (commonApply with the custom properties).
    pub fn apply(&self, p: &mut Pokemon) {
        // Pokemon.species/form setters: attemptAbilityUpdate, checkGender, HP kept as a ratio (form_changed below).
        let (before, ratio) = (p.data(), p.hp as f32 / p.max_hp().max(1) as f32);
        if let Some(to) = self.species_now().filter(|s| *s != p.species && species(s).is_some()) {
            p.species = to.clone();
            p.aspects = crate::aspects::defaults(&to);
        }
        if let Some(n) = &self.nickname {
            p.nickname = n.chars().take(party::MAX_NAME_LENGTH).collect();
        }
        if let Some(form) = &self.form {
            if let Some(sp) = crate::pokedex::data().species.get(p.species.as_str()) {
                if let Some(f) = sp.forms.iter().find(|f| form_id(f.name).eq_ignore_ascii_case(form)) {
                    let all: Vec<&str> = sp.forms.iter().flat_map(|f| f.aspects.iter().copied()).collect();
                    p.aspects.retain(|a| !all.contains(&a.as_str()));
                    p.aspects.extend(f.aspects.iter().map(|a| a.to_string()));
                }
            }
        }
        if let Some(s) = self.shiny {
            p.shiny = s;
        }
        if let Some(g) = &self.gender {
            p.gender = g.clone();
        }
        if let Some(l) = self.level {
            set_level(p, l);
        }
        if let Some(a) = self.alpha {
            p.set_alpha(a);
        }
        if let Some(f) = self.friendship {
            p.friendship = f.min(crate::config::get().maxPokemonFriendship as u32);
        }
        if let Some(f) = self.fullness {
            p.set_fullness(f as i64);
        }
        if let Some(b) = &self.pokeball {
            p.caught_ball = b.clone();
        }
        if let Some(n) = &self.nature {
            p.nature = n.clone();
        }
        // Custom properties (species features, aspects, flags) run between the nature and the ability.
        for (k, v) in &self.features {
            // IntSpeciesFeature.apply: only a Pokémon whose species has the feature takes the value.
            if let Some(n) = crate::gilded::int_feature(k, v.as_deref()) {
                if crate::aspects::has_feature(&p.species, k) {
                    p.int_features.insert(k.clone(), n);
                }
                continue;
            }
            crate::aspects::apply(&p.species.clone(), &mut p.aspects, k, v.as_deref());
        }
        for a in &self.aspects_add {
            if !p.aspects.contains(a) {
                p.aspects.push(a.clone());
            }
        }
        p.aspects.retain(|a| !self.aspects_remove.contains(a));
        p.form_changed(before, ratio);
        if !self.labels.is_empty() {
            let mut labels: Vec<Value> = p.extra.get("labels").and_then(Value::as_array).cloned().unwrap_or_default();
            labels.extend(self.labels.iter().filter(|l| !labels_has(p, l)).map(|l| json!(l)));
            p.extra.insert("labels".into(), Value::Array(labels));
        }
        for (name, on) in &self.flags {
            if *name == "held_item_visible" {
                p.held_item_visible = *on;
            } else {
                p.extra.insert((*name).into(), json!(on));
            }
        }
        if let Some(ha) = self.hidden_ability {
            let pool = p.data().map_or(vec![], |d| if ha { d.hidden_abilities.clone() } else { d.abilities.clone() });
            if !pool.is_empty() {
                let a = pool[rand(pool.len() as u32) as usize].clone();
                p.set_ability(&a);
            }
        }
        if let Some(a) = &self.ability {
            p.set_ability(a);
        }
        if let Some(s) = &self.status {
            p.status = s.clone();
        }
        for i in 0..6 {
            if let Some(v) = self.ivs[i] {
                p.ivs[i] = v;
            }
        }
        if let Some(n) = self.min_perfect_ivs {
            let mut stats: Vec<usize> = (0..6).collect();
            for i in 0..n as usize {
                let j = i + rand((6 - i) as u32) as usize;
                stats.swap(i, j);
                p.ivs[stats[i]] = 31;
            }
        }
        for i in 0..6 {
            if let Some(v) = self.evs[i] {
                p.evs[i] = v;
            }
        }
        if let Some(t) = &self.tera_type {
            p.tera_type = t.to_string();
        }
        if let Some(d) = self.dmax_level {
            p.dmax_level = (d.max(0) as u32).min(party::MAX_DMAX_LEVEL);
        }
        if let Some(g) = self.gmax_factor {
            p.gmax_factor = g;
        }
        if let Some(t) = self.tradeable {
            p.tradeable = t;
        }
        let mut ot = self.ot.clone();
        if self.ot_type.as_deref() == Some("none") {
            p.ot.clear();
            p.ot_name.clear();
            ot = None;
        }
        if let Some(ot) = ot {
            // The Pokémon's OriginalTrainerType: a stored UUID is a player, a name alone an NPC (a fake trainer).
            let current = if !p.ot.is_empty() { "player" } else if !p.ot_name.is_empty() { "npc" } else { "none" };
            match self.ot_type.as_deref().unwrap_or(current) {
                "player" => {
                    let uuid = match ot.len() {
                        3..=16 => self.ot_profile.as_ref().map(|(u, _)| *u),
                        _ => u128::from_str_radix(&ot.replace('-', ""), 16).ok(),
                    };
                    if let Some(u) = uuid {
                        p.ot = party::uuid_string(u);
                    }
                }
                "npc" => {
                    p.ot.clear();
                    p.ot_name = ot;
                }
                _ => {}
            }
            // refreshOriginalTrainer: a player's name from the profile cache (kept when it has none).
            if !p.ot.is_empty() {
                if let Some((u, name)) = &self.ot_profile {
                    if party::uuid_string(*u) == p.ot {
                        p.ot_name = name.clone();
                    }
                }
            } else if self.ot_type.as_deref().unwrap_or(current) == "none" {
                p.ot_name.clear();
            }
        }
        if let Some(moves) = &self.moves {
            if p.moves.is_empty() {
                crate::ai::moveset::initialize_default(p);
            }
            insert_moves(p, moves);
        }
        if let Some(builders) = &self.moveset_builders {
            crate::ai::moveset::apply_builders(p, builders);
        }
        if let Some(item) = &self.held_item {
            // ItemParser: a bare id is minecraft's.
            let id = if item.contains(':') { item.to_lowercase() } else { format!("minecraft:{}", item.to_lowercase()) };
            p.set_held_item(id, false);
        }
        if let Some(s) = self.scale_modifier {
            p.set_scale_modifier(s as f32);
        }
        p.hp = p.hp.min(p.max_hp());
    }

    /// PokemonProperties.matches (commonMatches and the custom properties' matches).
    pub fn matches(&self, p: &Pokemon) -> bool {
        let extra = |k: &str| p.extra.get(k).cloned().unwrap_or(Value::Null);
        let ok = self.level.is_none_or(|l| l == p.level)
            && self.shiny.is_none_or(|s| s == p.shiny)
            && self.gender.as_ref().is_none_or(|g| *g == p.gender)
            && match self.species.as_deref() {
                None => true,
                Some("random") => true,
                Some(s) => s == p.species,
            }
            && self.nickname.as_ref().is_none_or(|n| p.nickname == *n)
            && self.form.as_ref().is_none_or(|f| {
                crate::pokedex::data().species.get(p.species.as_str()).is_some_and(|sp| {
                    let aspects = p.all_aspects();
                    sp.form(&aspects).name.eq_ignore_ascii_case(f)
                })
            })
            && self.friendship.is_none_or(|f| f == p.friendship)
            && self.fullness.is_none_or(|f| p.fullness as i64 == f as i64)
            && self.pokeball.as_ref().is_none_or(|b| p.caught_ball == *b)
            && self.nature.as_ref().is_none_or(|n| *n == p.nature)
            && self.ability.as_ref().is_none_or(|a| *a == p.ability)
            && self.alpha.is_none_or(|a| p.is_alpha == a)
            && self.status.as_ref().is_none_or(|s| *s == p.status)
            && self.min_perfect_ivs.is_none_or(|n| p.ivs.iter().filter(|v| **v == 31).count() >= n as usize)
            && (0..6).all(|i| self.ivs[i].is_none_or(|v| v == p.ivs[i]) && self.evs[i].is_none_or(|v| v == p.evs[i]))
            && self.elemental_type.as_ref().is_none_or(|t| p.data().is_some_and(|s| s.types.iter().any(|x| x.eq_ignore_ascii_case(t))))
            && self.tera_type.as_ref().is_none_or(|t| p.tera_type.eq_ignore_ascii_case(t))
            && self.dmax_level.is_none_or(|d| p.dmax_level as i32 == d)
            && self.gmax_factor.is_none_or(|g| p.gmax_factor == g)
            && self.tradeable.is_none_or(|t| t == p.tradeable)
            && self.ot.as_ref().is_none_or(|o| if p.ot.is_empty() { *o == p.ot_name } else { *o == p.ot })
            && self.moves.as_ref().is_none_or(|ms| ms.iter().all(|m| p.moves.iter().any(|x| x.id == move_id(m))))
            && self.held_item.as_ref().is_none_or(|i| {
                let id = if i.contains(':') { i.to_lowercase() } else { format!("minecraft:{}", i.to_lowercase()) };
                id == p.held_item
            })
            && self.scale_modifier.is_none_or(|s| p.scale_modifier == s as f32);
        if !ok {
            return false;
        }
        // Custom properties: features, aspects, labels, flags, hidden ability.
        let features_ok = self.features.iter().all(|(k, v)| {
            // IntSpeciesFeature.matches: the Pokémon's own feature holds that value.
            if let Some(n) = crate::gilded::int_feature(k, v.as_deref()) {
                return crate::aspects::has_feature(&p.species, k) && p.int_features.get(k).copied().unwrap_or(0) == n;
            }
            let mut c = p.aspects.clone();
            !crate::aspects::apply(&p.species, &mut c, k, v.as_deref()) || {
                c.sort();
                let mut a = p.aspects.clone();
                a.sort();
                c == a
            }
        });
        features_ok
            && self.aspects_add.iter().all(|a| p.aspects.contains(a))
            && self.aspects_remove.iter().all(|a| !p.aspects.contains(a))
            && self.labels.iter().all(|l| labels_has(p, l))
            && self.flags.iter().all(|(n, on)| {
                if *n == "held_item_visible" { p.held_item_visible == *on } else { extra(n).as_bool().unwrap_or(false) == *on }
            })
            && self.hidden_ability.is_none_or(|ha| p.hidden_ability == ha)
    }

    /// PokemonProperties.create: a new Pokémon with these properties (level 1 unless named; a random species is
    /// rolled when `random`). None without a species.
    pub fn create(&self) -> Option<Pokemon> {
        let sp = self.species_now()?;
        let mut p = Pokemon::new(&sp, self.level.unwrap_or(1))?;
        // Pokemon(): an empty moveset, so apply's `moves` and initialize() build from the applied form.
        p.moves.clear();
        // roll(): the shiny chance only when the properties leave it open (Pokemon::new rolls it already).
        self.apply(&mut p);
        // initialize(): initializeMovesetFromDefault when the moveset is still empty (alpha builder for an alpha).
        if p.moves.is_empty() {
            crate::ai::moveset::initialize_default(&mut p);
        }
        if self.scale_modifier.is_none() {
            p.initialize_scale();
        }
        if self.tera_type.is_none() {
            // roll(): teraTypeRate's chance of a random tera type, else one of the Pokémon's own types.
            let types = p.data().map(|s| s.types.clone()).unwrap_or_default();
            let rate = crate::config::get().teraTypeRate;
            let t = if rate > 0.0 && (rand(1_000_000) as f64 / 1_000_000.0) < 1.0 / rate {
                loop {
                    let t = TERA[rand(TERA.len() as u32) as usize];
                    if !types.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                        break t.to_string();
                    }
                }
            } else {
                types.get(rand(types.len().max(1) as u32) as usize).map(|t| t.to_lowercase()).unwrap_or("normal".into())
            };
            p.tera_type = t.to_string();
        }
        p.hp = p.max_hp();
        Some(p)
    }
}

fn labels_has(p: &Pokemon, l: &str) -> bool {
    p.extra.get("labels").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(l)))
}

/// Moves.getByName: the Showdown id.
fn move_id(m: &str) -> String {
    m.trim_start_matches("cobblemon:").to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect()
}

/// The `moves` property: the listed moves (shuffled) into random slots that hold none of them.
fn insert_moves(p: &mut Pokemon, moves: &[String]) {
    let mut templates: Vec<String> = moves.iter().map(|m| move_id(m)).filter(|m| move_data(m).is_some()).collect();
    shuffle(&mut templates);
    let mut replaceable: Vec<usize> = (0..4).filter(|i| p.moves.get(*i).is_none_or(|m| !templates.contains(&m.id))).collect();
    shuffle(&mut replaceable);
    let insertable: Vec<String> = templates.into_iter().filter(|t| !p.moves.iter().any(|m| m.id == *t)).collect();
    for (slot, mv) in replaceable.into_iter().zip(insertable) {
        let pp = move_data(&mv).map_or(10, |d| d.pp);
        let m = MoveSlot { id: mv, pp, max_pp: pp };
        if slot < p.moves.len() { p.moves[slot] = m } else { p.moves.push(m) }
    }
}

fn shuffle<T>(v: &mut [T]) {
    for i in (1..v.len()).rev() {
        v.swap(i, rand(i as u32 + 1) as usize);
    }
}

/// Pokemon.level's setter: the level's exp threshold, HP keeping its ratio (rounded up).
pub fn set_level(p: &mut Pokemon, level: u32) {
    let level = level.clamp(1, party::MAX_LEVEL());
    if level == p.level {
        return;
    }
    let ratio = p.hp as f32 / p.max_hp().max(1) as f32;
    p.level = level;
    p.exp = party::exp_for(p.exp_group(), level);
    p.hp = ((ratio * p.max_hp() as f32).ceil() as u32).min(p.max_hp());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_trainer() {
        let mut p = Properties::parse("bulbasaur").create().unwrap();
        // A player name resolved through the profile cache: UUID stored, name refreshed.
        let mut props = Properties::parse("originaltrainertype=player originaltrainer=Steve");
        props.ot_profile = Some((0x1234, "Steve".into()));
        props.apply(&mut p);
        assert_eq!((p.ot.as_str(), p.ot_name.as_str()), (party::uuid_string(0x1234).as_str(), "Steve"));
        // matches compares the raw `ot` with the stored UUID, as upstream does.
        assert!(!props.matches(&p));
        // An NPC trainer keeps only the name; NONE clears both.
        Properties::parse("originaltrainertype=npc originaltrainer=Prof").apply(&mut p);
        assert_eq!((p.ot.as_str(), p.ot_name.as_str()), ("", "Prof"));
        assert!(Properties::parse("originaltrainer=Prof").matches(&p));
        Properties::parse("originaltrainertype=none").apply(&mut p);
        assert_eq!((p.ot.as_str(), p.ot_name.as_str()), ("", ""));
    }

    #[test]
    fn parses_every_key() {
        let p = Properties::parse("pikachu lvl=12 shiny=no female friendship=999 nature=cobblemon:timid hp_iv=40 speed_ev=100 moves=thunderbolt,quickattack held_item=cobblemon:light_ball nickname=\"Sir Sparks\" tera=stellar dmax=12 gmax ha label=Boss uncatchable aspect=custom");
        assert_eq!(p.species.as_deref(), Some("pikachu"));
        assert_eq!((p.level, p.shiny, p.gender.as_deref(), p.friendship), (Some(12), Some(false), Some("F"), Some(255)));
        assert_eq!((p.nature.as_deref(), p.ivs[0], p.evs[5]), (Some("timid"), Some(31), Some(100)));
        assert_eq!(p.nickname.as_deref(), Some("Sir Sparks"));
        assert_eq!((p.tera_type.as_deref(), p.dmax_level, p.gmax_factor, p.hidden_ability), (Some("stellar"), Some(10), Some(true), Some(true)));
        assert_eq!((p.labels.clone(), p.flags.clone(), p.aspects_add.clone()), (vec!["boss".to_string()], vec![("uncatchable", true)], vec!["custom".to_string()]));
        assert!(p.features.is_empty(), "{:?}", p.features);
        assert_eq!(split_map("a=\"b c\" d"), vec![("a".into(), Some("b c".into())), ("d".into(), None)]);
    }

    #[test]
    fn applies_creates_and_matches() {
        let props = Properties::parse("bulbasaur level=5 moves=razorleaf hp_iv=31 nickname=Bulby pokeball=great_ball status=sleep");
        let p = props.create().unwrap();
        assert!(props.matches(&p));
        assert!(p.moves.iter().any(|m| m.id == "razorleaf") && p.moves.len() <= 4);
        assert_eq!((p.status.as_str(), p.caught_ball.as_str()), ("slp", "cobblemon:great_ball"));
        assert!(!Properties::parse("charmander").matches(&p));
        assert!(!Properties::parse("level=6").matches(&p));
        let v = Properties::parse("vulpix alolan").create().unwrap();
        assert_eq!(v.aspects, ["alolan"]);
        assert!(Properties::parse("alolan").matches(&v) && !Properties::parse("level=2").matches(&v));
        assert!(Properties::parse("level=5").create().is_none());
        assert!(Properties::parse("random").create().is_some());
    }

    #[test]
    fn int_species_features() {
        let mut g = Properties::parse("gimmighoul").create().unwrap();
        assert!(!Properties::parse("gimmighoul gimmighoul_coins=999").matches(&g));
        Properties::parse("gimmighoul_coins=999 gimmighoul_netherite=300").apply(&mut g);
        assert_eq!((g.int_features.get("gimmighoul_coins"), g.int_features.get("gimmighoul_netherite")), (Some(&999), None));
        assert!(Properties::parse("gimmighoul gimmighoul_coins=999").matches(&g));
        assert!(!Properties::parse("gimmighoul_netherite=256").matches(&g));
        let mut b = Properties::parse("bulbasaur").create().unwrap();
        Properties::parse("gimmighoul_coins=5").apply(&mut b);
        assert!(b.int_features.is_empty() && !Properties::parse("gimmighoul_coins=0").matches(&b));
    }
}
