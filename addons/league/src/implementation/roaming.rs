//! Optional trainers met while exploring. The built-in catalogue is our own: 192 people,
//! each found at eight stages of their career, with teams derived from the species data.
//! Nothing here is copied from another trainer collection.
use super::api;
use super::local_teams::member_level;
use mod_api::{Compound, Tag};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

pub(super) struct Kind {
    pub id: &'static str,
    types: &'static [&'static str],
    /// Parts of biome ids. Empty means everywhere.
    biomes: &'static [&'static str],
    pub color: u32,
    pub symbol: &'static str,
    /// A Trainer Spawner holding this item calls this kind of trainer.
    pub item: &'static str,
    pub loot: [&'static str; 3],
}

pub(super) const KINDS: &[Kind] = &[
    Kind { id: "explorer", types: &["normal", "flying"], biomes: &[], color: 0xffe0d3ae, symbol: "E", item: "minecraft:compass", loot: ["diverse", "balls", "medicine"] },
    Kind { id: "ranger", types: &["grass", "bug"], biomes: &["forest", "jungle", "taiga", "cherry", "grove"], color: 0xff86d36b, symbol: "R", item: "minecraft:oak_sapling", loot: ["nature", "berries", "balls"] },
    Kind { id: "angler", types: &["water"], biomes: &["river", "ocean", "beach", "swamp", "shore"], color: 0xff61b1f2, symbol: "A", item: "minecraft:fishing_rod", loot: ["fishing", "balls", "medicine"] },
    Kind { id: "climber", types: &["rock", "ground"], biomes: &["peak", "hill", "slope", "windswept", "badlands", "cave"], color: 0xffc79a62, symbol: "C", item: "minecraft:iron_pickaxe", loot: ["evolution", "diverse", "battle"] },
    Kind { id: "scholar", types: &["psychic", "electric"], biomes: &["plains", "meadow", "savanna"], color: 0xfff2dc5b, symbol: "S", item: "minecraft:book", loot: ["training", "evolution", "medicine"] },
    Kind { id: "fighter", types: &["fighting", "steel"], biomes: &[], color: 0xffe0745c, symbol: "F", item: "minecraft:iron_ingot", loot: ["battle", "training", "medicine"] },
    Kind { id: "cook", types: &["fire"], biomes: &["desert", "savanna", "badlands", "nether", "basalt", "crimson"], color: 0xffff9a4a, symbol: "K", item: "minecraft:coal", loot: ["berries", "nature", "training"] },
    Kind { id: "skier", types: &["ice"], biomes: &["snow", "frozen", "ice", "grove", "cold"], color: 0xffa6ecf5, symbol: "I", item: "minecraft:snowball", loot: ["battle", "evolution", "berries"] },
    Kind { id: "medium", types: &["ghost", "dark"], biomes: &["swamp", "dark", "pale", "warped", "soul", "deep"], color: 0xffb08be0, symbol: "M", item: "minecraft:bone", loot: ["evolution", "battle", "diverse"] },
    Kind { id: "herbalist", types: &["poison", "fairy"], biomes: &["flower", "meadow", "lush", "mushroom", "cherry", "swamp"], color: 0xfff09bd0, symbol: "H", item: "minecraft:glass_bottle", loot: ["medicine", "nature", "berries"] },
    Kind { id: "tamer", types: &["dragon", "flying"], biomes: &["peak", "plateau", "savanna", "windswept", "end"], color: 0xff7f8cf5, symbol: "D", item: "minecraft:leather", loot: ["training", "battle", "balls"] },
    Kind { id: "veteran", types: &[], biomes: &[], color: 0xffffcf5f, symbol: "V", item: "minecraft:golden_apple", loot: ["battle", "training", "evolution"] },
];
const PEOPLE: usize = 16;
const TIERS: usize = 8;
pub(super) const BUILT_IN: usize = KINDS.len() * PEOPLE * TIERS;

const FIRST: [&str; 64] = [
    "Ada", "Ari", "Bela", "Bruno", "Caio", "Cora", "Dalva", "Dario", "Edu", "Elisa", "Enzo", "Eva", "Fábio", "Flora", "Gael", "Gina",
    "Heitor", "Helga", "Igor", "Ines", "Jade", "Joca", "Kaia", "Kiko", "Lara", "Leo", "Lia", "Lucas", "Maia", "Marco", "Mina", "Moara",
    "Nara", "Nico", "Noel", "Nina", "Oto", "Olga", "Pablo", "Petra", "Quim", "Rafa", "Raul", "Rita", "Rosa", "Ruan", "Sara", "Saulo",
    "Selma", "Tadeu", "Tais", "Teo", "Ugo", "Uma", "Vera", "Vico", "Wanda", "Will", "Yara", "Yuri", "Zara", "Zeca", "Zoe", "Zuri",
];
const LAST: [&str; 24] = [
    "Alves", "Barros", "Campos", "Dorna", "Esteves", "Farias", "Gomes", "Horta", "Ibarra", "Jardim", "Klein", "Leme",
    "Moura", "Neves", "Ochoa", "Prado", "Queiroz", "Ramos", "Serra", "Toledo", "Uchoa", "Vidal", "Weiss", "Zanin",
];

#[derive(Clone)]
pub(super) struct Roamer {
    pub key: String,
    pub name: String,
    pub kind: usize,
    pub level: u32,
    pub members: Vec<String>,
    pub format: &'static str,
    pub weight: f64,
    pub biomes: Vec<String>,
    pub series: Vec<String>,
    /// Decisive wins and losses after which it no longer accepts. None has no limit.
    pub max_defeats: Option<u32>,
    pub max_wins: Option<u32>,
    pub cooldown: u64,
    /// Every group needs one beaten trainer.
    pub required: Vec<Vec<String>>,
    pub item: Option<String>,
    pub reward: Option<(String, u32)>,
    pub loot: Option<String>,
    pub commands: Vec<String>,
}

impl Roamer {
    pub fn build(&self) -> Option<Vec<api::Pokemon>> {
        self.members
            .iter()
            .map(|s| {
                let mon = api::npc_pokemon(s, self.level)?;
                (mon.hp > 0 && !mon.moves.is_empty()).then_some(mon)
            })
            .collect()
    }
    pub fn lives_in(&self, biome: &str, in_tag: impl Fn(&str) -> bool) -> bool {
        if !self.biomes.is_empty() {
            return self.biomes.iter().any(|b| match b.strip_prefix('#') {
                Some(tag) => in_tag(tag),
                None => biome == b,
            });
        }
        let parts = KINDS[self.kind].biomes;
        self.key.starts_with("x:") || parts.is_empty() || parts.iter().any(|p| biome.contains(p))
    }
}

/// SplitMix64: the same trainer everywhere, without storing the teams.
struct Dice(u64);
impl Dice {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
}

fn species() -> &'static [(&'static str, api::Traits)] {
    static ALL: OnceLock<Vec<(&'static str, api::Traits)>> = OnceLock::new();
    ALL.get_or_init(|| {
        const RARE: [&str; 6] = ["legendary", "mythical", "ultra_beast", "paradox", "restricted", "sub-legendary"];
        api::species()
            .into_iter()
            .filter_map(|id| Some((id, api::traits(id)?)))
            .filter(|(_, t)| !t.labels.iter().any(|l| RARE.contains(l)))
            .collect()
    })
}

/// An evolution a trainer of this level could own, and not one long overdue.
fn suits(t: &api::Traits, level: u32) -> bool {
    let reached = match t.from_level {
        Some(from) => level >= from,
        None => !t.evolved || level >= 28,
    };
    let current = match t.next_level {
        Some(next) => level < next + 4,
        None => !t.evolves || level < 40,
    };
    reached && current && t.total <= 290 + level * 5
}

pub(super) fn person(index: usize) -> (usize, usize, usize) {
    (index % KINDS.len(), index / KINDS.len() % TIERS, index / KINDS.len() / TIERS)
}

pub(super) fn built_in_name(index: usize) -> String {
    let (kind, _, seed) = person(index);
    let who = kind * PEOPLE + seed;
    format!("{} {}", FIRST[who % 64], LAST[who / 64 * 8 + who % 8])
}

pub(super) fn built_in_level(index: usize) -> u32 {
    let (kind, tier, seed) = person(index);
    (7 + tier * 11 + (seed * 7 + kind * 5) % 11) as u32
}

pub(super) fn built_in(index: usize) -> Option<Roamer> {
    if index >= BUILT_IN {
        return None;
    }
    let (kind, tier, seed) = person(index);
    let level = built_in_level(index);
    let mut dice = Dice(index as u64 ^ 0x4c45_4147_5545);
    let types = KINDS[kind].types;
    let size = [2, 2, 3, 3, 4, 5, 6, 6][tier];
    let themed = |t: &api::Traits| types.is_empty() || t.types.iter().any(|x| types.contains(&x.as_str()));
    let mut team: Vec<&str> = vec![];
    // Small themes at low levels are completed with other species of the same strength.
    for strict in [true, false] {
        let mut pool: Vec<&str> = species()
            .iter()
            .filter(|(_, t)| suits(t, level) && (!strict || themed(t)))
            .map(|(id, _)| *id)
            .collect();
        while team.len() < size && !pool.is_empty() {
            let id = pool.swap_remove(dice.next(pool.len()));
            if !team.contains(&id) {
                team.push(id);
            }
        }
    }
    let last = team.len().saturating_sub(1);
    let members = team
        .iter()
        .enumerate()
        .map(|(i, id)| format!("{id} level={}", if i == last { level } else { level - dice.next(4) as u32 }))
        .collect();
    Some(Roamer {
        key: index.to_string(),
        name: built_in_name(index),
        kind,
        level,
        members,
        format: if seed % 5 == 4 { "doubles" } else { "singles" },
        weight: 1.0,
        biomes: vec![],
        series: vec![],
        max_defeats: Some(1),
        max_wins: None,
        cooldown: 240,
        required: vec![],
        item: None,
        reward: None,
        loot: None,
        commands: vec![],
    })
}

pub(super) struct Extras {
    pub built_in: bool,
    pub list: Vec<Roamer>,
}
static EXTRAS: RwLock<Option<Arc<Extras>>> = RwLock::new(None);
const FILE: &str = "cobblemon/league_roaming.json";

pub(super) fn load(files: &dyn mod_api::ConfigFiles) {
    let extras = mod_api::ConfigPath::new(FILE).ok().and_then(|p| files.read(&p).ok()).and_then(|bytes| {
        parse(&bytes)
            .map_err(|why| eprintln!("[cobblemon] Invalid {FILE}: {why}. Using the built-in trainers."))
            .ok()
    });
    *EXTRAS.write().unwrap() = extras.map(Arc::new);
}
pub(super) fn extras() -> Option<Arc<Extras>> {
    EXTRAS.read().ok()?.clone()
}

pub(super) fn get(key: &str) -> Option<Roamer> {
    if key.starts_with("x:") {
        return extras()?.list.iter().find(|r| r.key == key).cloned();
    }
    built_in(key.parse().ok()?)
}

fn parse(bytes: &[u8]) -> Result<Extras, String> {
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("file too large".into());
    }
    let v: Value = serde_json::from_slice(bytes).map_err(|_| "invalid JSON")?;
    if v["version"] != 1 {
        return Err("expected version 1".into());
    }
    let rows = v["trainers"].as_array().filter(|a| a.len() <= 4096).ok_or("expected up to 4096 trainers")?;
    let mut list: Vec<Roamer> = vec![];
    for row in rows {
        let id = row["id"].as_str().unwrap_or("");
        let r = trainer(row).map_err(|why| format!("trainer '{id}': {why}"))?;
        if list.iter().any(|x| x.key == r.key) {
            return Err(format!("trainer '{id}': duplicate id"));
        }
        list.push(r);
    }
    for r in &list {
        if let Some(id) = r.required.iter().flatten().find(|id| !list.iter().any(|x| x.key == **id) && !id.parse::<usize>().is_ok_and(|n| n < BUILT_IN)) {
            return Err(format!("trainer '{}' requires unknown '{id}'", r.key));
        }
    }
    Ok(Extras { built_in: v["builtIn"] != false, list })
}

fn trainer(row: &Value) -> Result<Roamer, &'static str> {
    let safe = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
    let id = row["id"].as_str().filter(|s| safe(s)).ok_or("invalid id")?;
    let name = row["name"].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control)).ok_or("invalid name")?;
    let kind = match row["type"].as_str() {
        None => 0,
        Some(t) => KINDS.iter().position(|k| k.id == t).ok_or("unknown type")?,
    };
    let texts = |key: &str, max: usize| -> Result<Vec<String>, &'static str> {
        match row.get(key) {
            None => Ok(vec![]),
            Some(v) => v
                .as_array()
                .filter(|a| a.len() <= 64)
                .and_then(|a| a.iter().map(|s| s.as_str().filter(|s| s.len() <= max && !s.contains('\n')).map(str::to_string)).collect())
                .ok_or("invalid list"),
        }
    };
    let limit = |key: &str, default: Option<u32>| match row.get(key) {
        None => Ok(default),
        Some(v) => match v.as_i64() {
            Some(-1) => Ok(None),
            Some(n @ 1..=1_000_000) => Ok(Some(n as u32)),
            _ => Err("invalid limit"),
        },
    };
    let resource = |s: &str| s.len() <= 128 && s.contains(':') && mod_api::Identifier::parse(s).is_ok();
    let optional = |key: &str| match row.get(key) {
        None => Ok(None),
        Some(v) => v.as_str().filter(|s| resource(s)).map(|s| Some(s.to_string())).ok_or("invalid resource id"),
    };
    let members = texts("members", 1024)?;
    let format = match row["format"].as_str() {
        None | Some("singles") => "singles",
        Some("doubles") => "doubles",
        _ => return Err("invalid battle format"),
    };
    if !(1..=6).contains(&members.len()) || format == "doubles" && members.len() < 2 {
        return Err("wrong party size");
    }
    let mut level = 1;
    for m in &members {
        level = level.max(member_level(m).ok_or("invalid member properties")?);
    }
    let known = |id: &str| if id.parse::<usize>().is_ok() { id.to_string() } else { format!("x:{id}") };
    let mut required = vec![];
    if let Some(groups) = row.get("requiredDefeats") {
        for group in groups.as_array().filter(|a| a.len() <= 32).ok_or("invalid requiredDefeats")? {
            let ids = group.as_array().filter(|a| !a.is_empty() && a.len() <= 64).ok_or("invalid requiredDefeats")?;
            required.push(ids.iter().map(|v| v.as_str().map(known)).collect::<Option<Vec<_>>>().ok_or("invalid requiredDefeats")?);
        }
    }
    let reward = match row.get("reward") {
        None => None,
        Some(r) => Some((
            r["item"].as_str().filter(|s| resource(s)).ok_or("invalid reward")?.to_string(),
            r["count"].as_u64().filter(|n| (1..=64).contains(n)).ok_or("invalid reward")? as u32,
        )),
    };
    Ok(Roamer {
        key: format!("x:{id}"),
        name: name.to_string(),
        kind,
        level,
        members,
        format,
        weight: match row.get("weight") {
            None => 1.0,
            Some(v) => v.as_f64().filter(|w| (0.0..=1000.0).contains(w)).ok_or("invalid weight")?,
        },
        biomes: texts("biomes", 128)?,
        series: texts("series", 48)?,
        max_defeats: limit("maxDefeats", Some(1))?,
        max_wins: limit("maxWins", None)?,
        cooldown: row.get("cooldown").map_or(Some(240), Value::as_u64).filter(|n| *n <= 1_728_000).ok_or("invalid cooldown")?,
        required,
        item: optional("signatureItem")?,
        reward,
        loot: optional("loot")?,
        commands: texts("commands", 512)?,
    })
}

/// The trainers that could appear for a player, each with its weight.
pub(super) fn candidates(want: u32, range: u32, series: &str, biome: &str, in_tag: &dyn Fn(&str) -> bool, record: &Record, freeroam: bool) -> Vec<(Roamer, f64)> {
    let extras = extras();
    let mut out: Vec<(Roamer, f64)> = vec![];
    let near = |level: u32| level.abs_diff(want) <= range;
    if extras.as_ref().is_none_or(|e| e.built_in) {
        for i in (0..BUILT_IN).filter(|i| near(built_in_level(*i))) {
            let parts = KINDS[i % KINDS.len()].biomes;
            if parts.is_empty() || parts.iter().any(|p| biome.contains(p)) {
                // Trainers of the local environment first, then those not yet beaten.
                let local = if parts.is_empty() { 1.0 } else { 3.0 };
                let fresh = if record.defeats(&i.to_string()) == 0 { 4.0 } else { 1.0 };
                out.push((stub(i), local * fresh));
            }
        }
    }
    for r in extras.iter().flat_map(|e| &e.list) {
        let journey = r.series.is_empty() || freeroam || r.series.iter().any(|s| s == series);
        if near(r.level) && journey && r.weight > 0.0 && r.lives_in(biome, in_tag) && record.allows(r) {
            let fresh = if record.defeats(&r.key) == 0 { 4.0 } else { 1.0 };
            out.push((r.clone(), r.weight * fresh));
        }
    }
    out
}
pub(super) fn level(key: &str) -> Option<u32> {
    match key.parse::<usize>() {
        Ok(i) => (i < BUILT_IN).then(|| built_in_level(i)),
        Err(_) => get(key).map(|r| r.level),
    }
}
/// One kind of trainer for a spawner. Without anyone near the level, the closest come.
pub(super) fn of_kind(kind: usize, want: u32, range: u32, record: &Record) -> Vec<(Roamer, f64)> {
    let all = || (0..BUILT_IN).filter(move |i| i % KINDS.len() == kind);
    let range = range.max(all().map(|i| built_in_level(i).abs_diff(want)).min().unwrap_or(0));
    all().filter(|i| built_in_level(*i).abs_diff(want) <= range)
        .map(|i| (stub(i), if record.defeats(&i.to_string()) == 0 { 4.0 } else { 1.0 }))
        .collect()
}
/// Everything but the team, which is only made for the one chosen.
fn stub(index: usize) -> Roamer {
    Roamer {
        key: index.to_string(), name: String::new(), kind: index % KINDS.len(), level: built_in_level(index), members: vec![], format: "singles",
        weight: 1.0, biomes: vec![], series: vec![], max_defeats: Some(1), max_wins: None, cooldown: 240, required: vec![], item: None, reward: None, loot: None, commands: vec![],
    }
}
pub(super) fn pick(list: &[(Roamer, f64)], roll: f64) -> Option<Roamer> {
    let mut at = roll * list.iter().map(|x| x.1).sum::<f64>();
    let chosen = list.iter().find(|(_, w)| {
        at -= w;
        at < 0.0
    });
    get(&chosen.or(list.last())?.0.key)
}

// ---- each player's history ----

const RECORD: &str = "cobblemon_league_record";
/// Decisive results against optional trainers, in the player's own save.
#[derive(Clone, Default)]
pub(super) struct Record {
    beaten: HashMap<String, u32>,
    lost: HashMap<String, u32>,
}
impl Record {
    pub fn read(data: &Compound) -> Self {
        let part = |name: &str| -> HashMap<String, u32> {
            let Some(Tag::Compound(all)) = data.get(&RECORD.into()) else { return HashMap::new() };
            let Some(Tag::Compound(c)) = all.get(&name.into()) else { return HashMap::new() };
            c.iter().filter_map(|(k, v)| Some((k.to_string_lossy().to_string(), if let Tag::Int(n) = v { u32::try_from(*n).ok()? } else { return None }))).collect()
        };
        Self { beaten: part("beaten"), lost: part("lost") }
    }
    pub fn write(&self, data: &mut Compound) {
        let part = |map: &HashMap<String, u32>| {
            let mut c = Compound::new();
            for (k, n) in map {
                c.insert(k.as_str().into(), Tag::Int((*n).min(i32::MAX as u32) as i32));
            }
            Tag::Compound(c)
        };
        let mut all = Compound::new();
        all.insert("beaten".into(), part(&self.beaten));
        all.insert("lost".into(), part(&self.lost));
        data.insert(RECORD.into(), Tag::Compound(all));
    }
    pub fn defeats(&self, key: &str) -> u32 {
        self.beaten.get(key).copied().unwrap_or(0)
    }
    pub fn losses(&self, key: &str) -> u32 {
        self.lost.get(key).copied().unwrap_or(0)
    }
    pub fn add(&mut self, key: &str, won: bool) {
        let n = if won { &mut self.beaten } else { &mut self.lost }.entry(key.to_string()).or_default();
        *n = n.saturating_add(1);
    }
    pub fn set(&mut self, key: &str, n: u32) {
        if n == 0 { self.beaten.remove(key); } else { self.beaten.insert(key.to_string(), n); }
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Different trainers beaten.
    pub fn total(&self) -> usize {
        self.beaten.len()
    }
    pub fn of_kind(&self, kind: usize) -> usize {
        self.beaten.keys().filter(|k| k.parse::<usize>().map_or_else(|_| get(k).is_some_and(|r| r.kind == kind), |n| n < BUILT_IN && n % KINDS.len() == kind)).count()
    }
    pub fn keys(&self) -> Vec<(&str, u32)> {
        let mut all: Vec<_> = self.beaten.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        all.sort_unstable();
        all
    }
    /// The required trainers were beaten and neither limit was reached.
    pub fn allows(&self, r: &Roamer) -> bool {
        r.required.iter().all(|any| any.iter().any(|k| self.defeats(k) > 0)) && r.max_defeats.is_none_or(|n| self.defeats(&r.key) < n) && r.max_wins.is_none_or(|n| self.losses(&r.key) < n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_trainer_has_a_playable_fitting_team() {
        let mut names = std::collections::HashSet::new();
        let mut teams = std::collections::HashSet::new();
        for i in 0..BUILT_IN {
            let r = built_in(i).unwrap();
            let party = r.build().unwrap_or_else(|| panic!("{i}: {:?}", r.members));
            assert!((2..=6).contains(&party.len()), "{i}");
            assert_eq!(party.iter().map(|m| m.level).max(), Some(r.level));
            assert!((7..=100).contains(&r.level));
            names.insert(r.name.clone());
            teams.insert(r.members.join("|"));
            let types = KINDS[r.kind].types;
            if !types.is_empty() {
                assert!(party.iter().any(|m| m.data().unwrap().types.iter().any(|t| types.contains(&t.as_str()))), "{i}: {:?}", r.members);
            }
        }
        assert_eq!(names.len(), KINDS.len() * PEOPLE);
        assert!(teams.len() > BUILT_IN * 99 / 100);
        assert!(built_in(BUILT_IN).is_none());
        assert_eq!(built_in(77).unwrap().members, built_in(77).unwrap().members);
    }

    #[test]
    fn candidates_respect_level_biome_and_history() {
        let mut record = Record::default();
        let none = |_: &str| false;
        let list = candidates(20, 5, "", "minecraft:river", &none, &record, false);
        assert!(!list.is_empty() && list.iter().all(|(r, _)| r.level.abs_diff(20) <= 5));
        assert!(list.iter().any(|(r, _)| KINDS[r.kind].id == "angler"));
        assert!(!list.iter().any(|(r, _)| KINDS[r.kind].id == "skier"));
        let weight = |list: &[(Roamer, f64)], key: &str| list.iter().find(|(r, _)| r.key == key).unwrap().1;
        let key = list[0].0.key.clone();
        record.add(&key, true);
        let after = candidates(20, 5, "", "minecraft:river", &none, &record, false);
        assert_eq!(weight(&after, &key) * 4.0, weight(&list, &key));
        assert_eq!(pick(&list, 0.0).unwrap().key, key);
        assert!(pick(&list, 0.999999).is_some() && pick(&[], 0.5).is_none());
    }

    #[test]
    fn record_survives_saving_and_counts_kinds() {
        let mut r = Record::default();
        r.add("2", true);
        r.add("2", true);
        r.add("14", true);
        r.add("3", false);
        let mut data = Compound::new();
        r.write(&mut data);
        let back = Record::read(&data);
        assert_eq!((back.defeats("2"), back.losses("3"), back.total(), back.of_kind(2)), (2, 1, 2, 2));
        assert_eq!(Record::read(&Compound::new()).total(), 0);
        assert!(!back.allows(&built_in(2).unwrap()) && back.allows(&built_in(3).unwrap()));
    }

    #[test]
    fn custom_trainers_are_validated() {
        let ok = r##"{"version":1,"builtIn":false,"trainers":[
            {"id":"ana","name":"Ana","type":"angler","members":["magikarp level=12"],"biomes":["#minecraft:is_river"],"maxDefeats":-1,"cooldown":20,"reward":{"item":"minecraft:emerald","count":2}},
            {"id":"rui","name":"Rui","members":["pidgey level=9","oddish level=8"],"format":"doubles","requiredDefeats":[["ana","5"]],"series":["one"]}]}"##;
        let e = parse(ok.as_bytes()).unwrap();
        assert!(!e.built_in && e.list[0].lives_in("minecraft:river", |t| t == "minecraft:is_river") && !e.list[0].lives_in("minecraft:river", |_| false));
        let mut record = Record::default();
        assert!(record.allows(&e.list[0]) && !record.allows(&e.list[1]));
        record.add("x:ana", true);
        assert!(record.allows(&e.list[0]) && record.allows(&e.list[1]));
        for (from, to) in [("\"rui\"", "\"ana\""), ("[[\"ana\",\"5\"]]", "[[\"bob\"]]"), ("angler", "pirate"), ("level=12", "level=900"), ("\"count\":2", "\"count\":0")] {
            assert!(parse(ok.replacen(from, to, 1).as_bytes()).is_err(), "{to}");
        }
    }
}
