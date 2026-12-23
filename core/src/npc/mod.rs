//! NPCs (NPCEntity with its NPCClass, presets merged by tools/convert_npcs.py): spawning (/spawnnpc,
//! /spawnnpcat), /npcdelete, the right-click interaction (dialogue, script or inline script), party providers
//! (simple, pool, script and composed_pool), variation aspects, MoLang config and data, action effects, and the NPC and player MoLang
//! functions the bundled data calls. Dialogues are in dialogue.rs, trainer battles in battle.rs, the dialogue
//! screen in client.rs and the model in render.rs.
//!
//! The entity is `cobblemon:npc`, a content-file entity type on a wandering_trader template (no brain of its own;
//! its goals are removed); the class's behaviours run in brain.rs.
pub mod battle;
pub mod brain;
mod brain_data;
pub mod client;
pub mod data;
pub mod dialogue;
pub mod item_fns;
use crate::league_api::provider;

pub(crate) fn load_league(files: &dyn mod_api::ConfigFiles) {
    if let Some(api) = provider() { (api.load)(files); }
}

pub(crate) fn league_card_click(side: mod_api::HostSide, ev: &mut mod_api::RightClickItemEvent<'_>) -> mod_api::Flow {
    match provider() {
        Some(api) => (api.use_card)(side, ev),
        None => mod_api::Flow::Continue,
    }
}

pub mod molang;
pub mod player_fns;
pub mod pokemon_fns;
mod species_molang;
pub mod render;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{
    AttachmentCodec, AttachmentType, CommandArgumentValue, CommandInvocation, CommandSource, Compound, EntityInteractEvent, Hand, Holder,
    HostSide, InteractionResult, ServerHost, SpawnReason, Tag, Text,
};
use serde_json::{json, Value};

use self::molang::{new_struct, Env, Face, Obj, Struct, Val, ZERO};
use crate::battle::team::MoveSlot;
use crate::party::{self, Pokemon};

pub const KIND: &str = "cobblemon:npc";
pub const SPAWN: &str = "spawnnpc";
pub const SPAWN_ALIAS: &str = "npcspawn";
pub const SPAWN_AT: &str = "spawnnpcat";
pub const SPAWN_AT_ALIAS: &str = "npcspawnat";
pub const DELETE: &str = "npcdelete";
pub const OPEN_DIALOGUE: &str = "opendialogue";
const LEAGUE_COMMAND: &str = "cobbleleague";
const LEAGUE_ADMIN: &str = "cobbleleagueadmin";
pub const COMMANDS: &[&str] = &[SPAWN, SPAWN_ALIAS, SPAWN_AT, SPAWN_AT_ALIAS, DELETE, OPEN_DIALOGUE, LEAGUE_COMMAND, LEAGUE_ADMIN];
/// The wandering_trader template's height (the villager's); the class hitbox height scales it.
const TEMPLATE_HEIGHT: f64 = 1.95;

// ---- data ----

fn table(src: &'static [(&'static str, &'static str)]) -> HashMap<String, Value> {
    src.iter().filter_map(|(k, v)| Some((k.to_string(), serde_json::from_str(v).map_err(|e| eprintln!("[cobblemon] npc data {k}: {e}")).ok()?))).collect()
}

pub fn classes() -> &'static HashMap<String, Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| {
        let mut classes = table(data::CLASSES);
        if let Some(api) = provider() { (api.classes)(&mut classes); }
        classes
    })
}

pub fn dialogues() -> &'static HashMap<String, Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| table(data::DIALOGUES))
}

fn action_effects() -> &'static HashMap<String, Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| table(data::ACTION_EFFECTS))
}

/// asIdentifierDefaultingNamespace.
/// String.asResource: an id, `minecraft:` when it has no namespace.
fn res_mc(id: &str) -> String {
    if id.contains(':') { id.to_string() } else { format!("minecraft:{id}") }
}

pub fn res(id: &str) -> String {
    if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") }
}

fn script(id: &str) -> Option<&'static str> {
    let id = res(id);
    data::SCRIPTS.iter().find(|(k, _)| *k == id).map(|(_, s)| *s)
}

pub fn fmt_uuid(u: u128) -> String {
    let h = format!("{u:032x}");
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

// ---- MoLang values <-> JSON (config, data and player data are saved as JSON) ----

pub fn to_json(v: &Val) -> Value {
    match v {
        Val::Num(n) => json!(n),
        Val::Str(s) => json!(s),
        Val::Arr(a) => Value::Array(a.iter().map(to_json).collect()),
        Val::Struct(s) => Value::Object(s.lock().unwrap().iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
        Val::Obj(_) => Value::Null,
    }
}

pub fn from_json(v: &Value) -> Val {
    match v {
        Value::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => Val::bool(*b),
        Value::String(s) => Val::Str(s.clone()),
        Value::Array(a) => Val::Arr(a.iter().map(from_json).collect()),
        Value::Object(o) => {
            let s = new_struct();
            s.lock().unwrap().extend(o.iter().map(|(k, v)| (k.clone(), from_json(v))));
            Val::Struct(s)
        }
        Value::Null => ZERO,
    }
}

fn struct_of(v: &Value) -> Struct {
    match from_json(v) {
        Val::Struct(s) => s,
        _ => new_struct(),
    }
}

// ---- the NPC entity's state ----

pub struct Npc {
    pub class: String,
    pub name: String,
    pub level: u32,
    pub variation: Vec<String>,
    pub applied: Vec<String>,
    /// NPCEntity.party: None when the class makes a fresh party for each challenge (or has none).
    pub party: Option<Vec<Pokemon>>,
    /// The interaction set on this NPC (set_dialogue_interaction...), over the class's.
    pub interaction: Option<Value>,
    pub hide_name: bool,
    /// NPCEntity.skill (NBT `Skill`, 0-5): over the class's skill in battles when set.
    pub skill: Option<i64>,
    pub config: Struct,
    pub data: Struct,
    /// The NPC runtime's `v.` (not saved, as in Cobblemon).
    pub vars: Struct,
}

impl Npc {
    pub fn class(&self) -> &'static Value {
        static NONE: Value = Value::Null;
        classes().get(&self.class).unwrap_or(&NONE)
    }
    /// NPCEntity.aspects: the class's, the variation's and the applied ones.
    pub fn aspects(&self) -> Vec<String> {
        let mut a: Vec<String> = self.class()["aspects"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        for x in self.variation.iter().chain(&self.applied) {
            if !a.contains(x) {
                a.push(x.clone());
            }
        }
        a
    }
    fn to_json(&self) -> Value {
        json!({
            "class": self.class, "name": self.name, "level": self.level, "variation": self.variation, "applied": self.applied,
            "party": self.party.as_ref().map(|p| p.iter().map(Pokemon::to_json).collect::<Vec<_>>()),
            "interaction": self.interaction, "hideName": self.hide_name, "skill": self.skill,
            "config": to_json(&Val::Struct(self.config.clone())), "data": to_json(&Val::Struct(self.data.clone())),
        })
    }
    fn from_json(v: &Value) -> Npc {
        let strs = |k: &str| v[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        Npc {
            class: v["class"].as_str().unwrap_or("cobblemon:standard").into(),
            name: v["name"].as_str().unwrap_or("").into(),
            level: v["level"].as_u64().unwrap_or(1) as u32,
            variation: strs("variation"),
            applied: strs("applied"),
            party: v["party"].as_array().map(|a| a.iter().filter_map(Pokemon::from_json).collect()),
            interaction: Some(v["interaction"].clone()).filter(|i| !i.is_null()),
            hide_name: v["hideName"] == true,
            skill: v["skill"].as_i64(),
            config: struct_of(&v["config"]),
            data: struct_of(&v["data"]),
            vars: new_struct(),
        }
    }
}

// Both NPC parties and persistent MoLang structs can exceed NBT's 65535-byte string limit.
fn read_json_tag(tag: Option<&Tag>) -> Option<Value> {
    match tag? {
        Tag::ByteArray(bytes) => serde_json::from_slice(bytes).ok(),
        Tag::String(s) => serde_json::from_str(&s.to_string_lossy()).ok(),
        _ => None,
    }
}

static STATE: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "npc",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

static NPCS: Mutex<Option<HashMap<u32, Npc>>> = Mutex::new(None);

pub(crate) fn npcs<R>(f: impl FnOnce(&mut HashMap<u32, Npc>) -> R) -> R {
    f(NPCS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

pub fn is_npc(host: &dyn ServerHost, entity: u32) -> bool {
    host.entity(entity).and_then(|e| e.kind(host)).is_some_and(|k| k.id(host) == KIND)
}

/// Runs `f` on the NPC's state (loaded from the entity on first use). None when `entity` is no NPC.
pub fn with<R>(host: &mut dyn ServerHost, entity: u32, f: impl FnOnce(&mut Npc) -> R) -> Option<R> {
    if !npcs(|m| m.contains_key(&entity)) {
        if !is_npc(&*host, entity) {
            return None;
        }
        let c = STATE.get_existing(host, Holder::Entity(entity)).ok().flatten();
        let v = read_json_tag(c.as_ref().and_then(|c| c.get(&"d".into()))).unwrap_or_default();
        // A summoned `cobblemon:npc` (no state yet) is a level 1 cobblemon:standard, as NPCEntity's defaults.
        let fresh = v.is_null();
        npcs(|m| m.insert(entity, Npc::from_json(&v)));
        if fresh {
            initialize(host, entity, "cobblemon:standard", 1);
        }
    }
    npcs(|m| m.get_mut(&entity).map(f))
}

/// Saves the NPC's state with its entity and republishes its look.
pub fn save(host: &mut dyn ServerHost, entity: u32) {
    let Some((d, aspects, class, hide)) = npcs(|m| m.get(&entity).map(|n| (n.to_json().to_string(), n.aspects(), n.class().clone(), n.hide_name))) else { return };
    let mut c = Compound::new();
    c.insert("d".into(), Tag::ByteArray(d.into_bytes()));
    if let Err(e) = STATE.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] npc not saved: {e:?}");
    }
    let resource = class["resourceIdentifier"].as_str().unwrap_or(KIND).to_string();
    render::publish(host, entity, &resource, &aspects, class["modelScale"].as_f64().unwrap_or(0.9375) as f32);
    if let Some(e) = host.entity(entity) {
        e.set_custom_name_visible(host, !hide);
    }
}

/// NPCEntity.initialize(level) with `class` set: name, level, variation aspects, the static party, config defaults.
pub(crate) fn initialize(host: &mut dyn ServerHost, entity: u32, class: &str, level: u32) {
    let Some(c) = classes().get(class) else { return };
    let names: Vec<&str> = c["names"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let name = names.get(party::rand(names.len() as u32) as usize).copied().unwrap_or("NPC").to_string();
    let mut variation = vec![];
    for v in c["variations"].as_object().into_iter().flat_map(|o| o.values()) {
        let opts = v["options"].as_array().cloned().unwrap_or_default();
        // WeightedNPCVariationProvider picks by weight; RandomNPCVariationProvider evenly.
        let w = |o: &Value| if v["type"] == "weighted" { o["weight"].as_f64().unwrap_or(1.0) } else { 1.0 };
        if let Some(o) = weighted(&opts, w) {
            variation.extend(o["aspects"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
        }
    }
    let config = new_struct();
    for var in c["config"].as_array().into_iter().flatten() {
        let d = var["defaultValue"].as_str().unwrap_or("");
        let val = match var["type"].as_str() {
            Some("NUMBER") => Val::Num(d.parse().unwrap_or(0.0)),
            Some("BOOLEAN") => Val::bool(d == "true"),
            _ => Val::Str(d.into()),
        };
        config.lock().unwrap().insert(var["variableName"].as_str().unwrap_or("").into(), val);
    }
    npcs(|m| {
        let n = m.entry(entity).or_insert_with(|| Npc::from_json(&Value::Null));
        (n.class, n.name, n.level, n.variation, n.party, n.config) = (class.into(), name.clone(), level, variation, None, config);
        n.hide_name = c["hideName"] == true;
    });
    // after the NPC exists: the script and composed_pool providers read q.npc and its aspects.
    if !c["party"].is_null() && is_static(&c["party"]) {
        let party = provide(host, entity, &c["party"], level, None);
        npcs(|m| m.get_mut(&entity).map(|n| n.party = Some(party)));
    }
    if let Some(e) = host.entity(entity) {
        let _ = e.set_custom_name(host, Some(Text::translate(name, vec![])));
        if let Some(l) = host.living(e) {
            let h = c["hitbox"]["height"].as_f64().unwrap_or(1.8);
            l.set_attribute_base(host, "minecraft:scale", h / TEMPLATE_HEIGHT);
        }
    }
    save(host, entity);
}

fn weighted<'a, T>(items: &'a [T], w: impl Fn(&T) -> f64) -> Option<&'a T> {
    weighted_by(items, w, &mut party::rand)
}

fn weighted_by<'a, T>(items: &'a [T], w: impl Fn(&T) -> f64, rng: &mut dyn FnMut(u32) -> u32) -> Option<&'a T> {
    let total: f64 = items.iter().map(&w).filter(|x| *x > 0.0).sum();
    if total <= 0.0 {
        return None;
    }
    let mut r = total * rng(1_000_000) as f64 / 1_000_000.0;
    for i in items {
        let x = w(i).max(0.0);
        if r < x {
            return Some(i);
        }
        r -= x;
    }
    items.iter().rev().find(|i| w(i) > 0.0)
}

// ---- party providers ----

/// PokemonProperties.parse + create for an NPC party member, with the keys parse_properties leaves out
/// (moves, held_item, IVs, EVs); `level` when the properties name none.
pub fn npc_pokemon(props: &str, level: u32) -> Option<Pokemon> {
    const STATS: [&str; 6] = ["hp", "attack", "defence", "special_attack", "special_defence", "speed"];
    let (mut plain, mut extra) = (vec![], vec![]);
    for w in props.split_whitespace() {
        match w.split_once('=') {
            Some((k, v)) if k == "moves" || k == "held_item" || k.ends_with("_iv") || k.ends_with("_ev") => extra.push((k.to_lowercase(), v.to_lowercase())),
            _ => plain.push(w),
        }
    }
    let named = plain.iter().any(|w| ["level=", "lvl=", "l="].iter().any(|p| w.starts_with(p)));
    let level = if named { String::new() } else { format!(" level={level}") };
    let mut p = party::parse_properties(&format!("{}{level}", plain.join(" ")))?;
    apply_extra(&mut p, &extra, &STATS);
    Some(p)
}

fn apply_extra(p: &mut Pokemon, extra: &[(String, String)], stats: &[&str; 6]) {
    for (k, v) in extra {
        match k.as_str() {
            "moves" => {
                let moves: Vec<MoveSlot> = v.split(',').filter_map(|m| {
                    let id: String = m.trim_start_matches("cobblemon:").chars().filter(char::is_ascii_alphanumeric).collect();
                    party::move_data(&id).map(|d| MoveSlot { id, pp: d.pp, max_pp: d.pp })
                }).take(4).collect();
                if !moves.is_empty() {
                    p.moves = moves;
                }
            }
            "held_item" => p.set_held_item(res(v), false),
            k => {
                let (stat, kind) = k.rsplit_once('_').unwrap_or((k, ""));
                let Some(i) = stats.iter().position(|s| *s == stat) else { continue };
                let n: u32 = v.parse().unwrap_or(0);
                if kind == "iv" { p.ivs[i] = n.min(31) } else { p.evs[i] = n.min(252) }
            }
        }
    }
    p.hp = p.max_hp();
}

/// NPCPartyProvider.isStatic: a pool provider is dynamic unless it says otherwise, the others static.
pub fn is_static(def: &Value) -> bool {
    def["isStatic"].as_bool().unwrap_or(provider_type(def) != "pool")
}

fn provider_type(def: &Value) -> &str {
    def["type"].as_str().unwrap_or("").trim_start_matches("cobblemon:")
}

/// The party ScriptPartyProvider's script fills through q.party (an NPCPartyStore).
pub(super) static BUILDING: Mutex<Vec<Pokemon>> = Mutex::new(vec![]);

pub fn set_building(mons: Vec<Pokemon>) {
    *BUILDING.lock().unwrap() = mons;
}

/// NPCPartyProvider.provide(npc, level, players): ScriptPartyProvider and ComposedPoolPartyProvider here, the
/// simple and pool providers in provide_party.
pub fn provide(host: &mut dyn ServerHost, entity: u32, def: &Value, level: u32, player: Option<u128>) -> Vec<Pokemon> {
    let kind = provider_type(def);
    // Random(npc.uuid.hashCode()) when useFixedRandom (pool and composed_pool providers).
    let uuid = if def["useFixedRandom"] == true { host.entity(entity).and_then(|e| e.uuid(host)) } else { None };
    let mut rng = match uuid {
        Some(u) => {
            let h = ((u >> 64) as u64) ^ (u as u64);
            KRandom::seeded(((h >> 32) as u32 ^ h as u32) as i32)
        }
        None => KRandom::Default,
    };
    if kind != "script" && kind != "composed_pool" {
        return provide_party(def, level, &mut rng);
    }
    let mut env = Env::new();
    env.queries.insert("npc".into(), Val::Obj(Obj::Npc(entity)));
    env.queries.insert("level".into(), Val::Num(level as f64));
    env.queries.insert("players".into(), Val::Arr(player.map(|p| Val::Obj(Obj::Player(p))).into_iter().collect()));
    if let Some(p) = player {
        env.queries.insert("player".into(), Val::Obj(Obj::Player(p)));
    }
    if kind == "script" {
        let id = res(def["script"].as_str().unwrap_or("dummy"));
        let Some(src) = script(&id) else {
            eprintln!("[cobblemon] Script {id} not found in script registry.");
            return npc_pokemon("magikarp", 1).into_iter().collect();
        };
        BUILDING.lock().unwrap().clear();
        env.queries.insert("party".into(), Val::Obj(Obj::Party(entity)));
        run(host, src, &mut env);
        return std::mem::take(&mut *BUILDING.lock().unwrap());
    }
    let read = |kind: &str, id: &str| -> Option<Value> {
        let id = res(id);
        let (ns, path) = id.split_once(':')?;
        let at = mod_api::Identifier::from_parts(ns, &format!("{kind}/{path}.json")).ok()?;
        serde_json::from_slice(&host.resource(mod_api::PackType::ServerData, &at)?).ok()
    };
    let (pool, comp) = (read("party_pools", def["pool"].as_str().unwrap_or("")), read("party_compositions", def["composition"].as_str().unwrap_or("")));
    let (Some(pool), Some(comp)) = (pool, comp) else {
        eprintln!("[cobblemon] Unknown PartyPool {} or PartyComposition {}", def["pool"], def["composition"]);
        return vec![];
    };
    let aspects = with(host, entity, |n| n.aspects()).unwrap_or_default();
    let mut num = |v: &Value, default: f64| match v {
        Value::Number(n) => n.as_f64().unwrap_or(default),
        Value::String(s) => run(host, s, &mut env).num(),
        _ => default,
    };
    let (min, max) = (num(&def["minPokemon"], 1.0) as i64, num(&def["maxPokemon"], 6.0) as i64);
    let desired = if min > max { min } else { min + rng.next_int((max - min + 1) as i32) as i64 };
    compose(&pool, &comp, level, &aspects, desired, &mut rng, &mut num)
}

/// IntRangeAdapter (`(-?\d+)-?(-?\d+)?`) for a primitive ScriptableIntRange, `{min, max}` expressions otherwise;
/// None for an empty range.
fn int_range(v: &Value, num: &mut dyn FnMut(&Value, f64) -> f64, default: (i64, i64)) -> Option<(i64, i64)> {
    let (lo, hi) = match v {
        Value::Null => default,
        Value::Number(n) => (n.as_i64()?, n.as_i64()?),
        Value::String(s) => {
            let body = s.strip_prefix('-').unwrap_or(s);
            let sign = if body.len() < s.len() { -1 } else { 1 };
            match body.find('-') {
                Some(i) => (sign * body[..i].parse::<i64>().ok()?, body[i + 1..].parse().ok()?),
                None => (sign * body.parse::<i64>().ok()?, sign * body.parse::<i64>().ok()?),
            }
        }
        o => (num(&o["min"], 0.0) as i64, num(&o["max"], 0.0) as i64),
    };
    (lo <= hi).then_some((lo, hi))
}

/// PartyComposition.compose over a PartyPool: per slot, PartyPool.tryChoosingEntry with its labels until enough
/// are chosen; then each entry's Pokémon at the NPC level plus its levelVariation, with a random moveset builder.
/// kotlin.random.Random: `Random(seed)` is XorWowRandom (Marsaglia's xorwow with Kotlin's seeding and 64 warm-up
/// draws), Default the port's general random.
pub enum KRandom {
    XorWow { s: [i32; 5], addend: i32 },
    Default,
}

impl KRandom {
    pub fn seeded(seed: i32) -> Self {
        let (s1, s2) = (seed, seed >> 31);
        let mut r = KRandom::XorWow { s: [s1, s2, 0, 0, !s1], addend: (s1 << 10) ^ ((s2 as u32) >> 4) as i32 };
        for _ in 0..64 {
            r.next();
        }
        r
    }

    fn next(&mut self) -> i32 {
        let KRandom::XorWow { s, addend } = self else { return party::rand(u32::MAX) as i32 };
        let mut t = s[0];
        t ^= ((t as u32) >> 2) as i32;
        let v0 = s[4];
        *s = [s[1], s[2], s[3], v0, (t ^ (t << 1)) ^ v0 ^ (v0 << 4)];
        *addend = addend.wrapping_add(362437);
        s[4].wrapping_add(*addend)
    }

    fn bits(&mut self, n: u32) -> i32 {
        let v = self.next() as u32;
        if n == 0 { 0 } else { (v >> (32 - n)) as i32 }
    }

    /// nextInt(0, until) for until > 0.
    pub fn next_int(&mut self, until: i32) -> i32 {
        if let KRandom::Default = self {
            return party::rand(until.max(1) as u32) as i32;
        }
        let n = until.max(1);
        if n & -n == n {
            return self.bits(31 - n.leading_zeros());
        }
        loop {
            let bits = ((self.next() as u32) >> 1) as i32;
            let v = bits % n;
            if bits.wrapping_sub(v).wrapping_add(n - 1) >= 0 {
                return v;
            }
        }
    }

    pub fn next_float(&mut self) -> f32 {
        self.bits(24) as f32 / (1 << 24) as f32
    }

    /// CollectionUtils.weightedSelection(random): Float sums, the first whose running sum reaches nextFloat() * total.
    pub fn weighted(&mut self, weights: &[f32]) -> Option<usize> {
        let pick = self.next_float() * weights.iter().map(|w| w.max(0.0)).sum::<f32>();
        let mut sum = 0.0f32;
        (0..weights.len()).find(|&k| weights[k] > 0.0 && { sum += weights[k]; sum >= pick })
    }
}

fn compose(pool: &Value, comp: &Value, level: u32, aspects: &[String], desired: i64, rng: &mut KRandom, num: &mut dyn FnMut(&Value, f64) -> f64) -> Vec<Pokemon> {
    let strs = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect() };
    let entries: Vec<&Value> = pool["entries"].as_array().into_iter().flatten().collect();
    let available: Vec<usize> = (0..entries.len())
        .filter(|&i| int_range(&entries[i]["npcLevels"], num, (1, 100)).is_some_and(|(lo, hi)| (lo..=hi).contains(&(level as i64))))
        .filter(|&i| strs(&entries[i]["npcAspects"]).iter().all(|a| aspects.contains(a)))
        .collect();
    let mut chosen: Vec<usize> = vec![];
    for slot in 1..=6 {
        let labels = strs(&comp[format!("slot{slot}")]);
        for label in &labels {
            let fits: Vec<usize> = available.iter().copied()
                .filter(|&i| strs(&entries[i]["labels"]).contains(label) || label.to_lowercase() == "any")
                .filter(|&i| strs(&entries[i]["required"]).iter().all(|r| labels.contains(r)) && !strs(&entries[i]["excluded"]).iter().any(|x| labels.contains(x)))
                .filter(|&i| (chosen.iter().filter(|c| **c == i).count() as f64) < num(&entries[i]["maxSelectableTimes"], 6.0))
                .collect();
            if !fits.is_empty() {
                let weights: Vec<f32> = fits.iter().map(|&i| num(&entries[i]["weight"], 50.0) as f32).collect();
                if let Some(k) = rng.weighted(&weights) {
                    chosen.push(fits[k]);
                }
                break;
            }
        }
        if chosen.len() as i64 >= desired {
            break;
        }
    }
    if comp["scrambleOrder"] == true {
        for i in (1..chosen.len()).rev() {
            chosen.swap(i, rng.next_int(i as i32 + 1) as usize);
        }
    }
    chosen.into_iter().filter_map(|i| {
        let e = entries[i];
        let var = int_range(&e["levelVariation"], num, (0, 0)).map_or(0, |(lo, hi)| if lo == hi { lo } else { lo + rng.next_int((hi - lo + 1) as i32) as i64 });
        let mut p = npc_pokemon(e["pokemon"].as_str().unwrap_or("pikachu"), (level as i64 + var).max(1) as u32)?;
        let builders = strs(&e["movesetBuilders"]);
        if !builders.is_empty() {
            p.moves = crate::ai::moveset::build(&builders[party::rand(builders.len() as u32) as usize], &p);
        }
        Some(p)
    }).collect()
}

/// NPCPartyProvider.provide: SimplePartyProvider and PoolPartyProvider.
pub fn provide_party(def: &Value, level: u32, rng: &mut KRandom) -> Vec<Pokemon> {
    let mut env = Env::new();
    env.queries.insert("level".into(), Val::Num(level as f64));
    let mut nohost = NoHost;
    let mut num = |v: &Value, default: f64| match v {
        Value::Number(n) => n.as_f64().unwrap_or(default),
        Value::String(s) => molang::eval(s, &mut env, &mut nohost).num(),
        _ => default,
    };
    match def["type"].as_str() {
        Some("simple") => def["pokemon"].as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(|p| npc_pokemon(p, level)).collect(),
        Some("pool") => {
            let (min, max) = (num(&def["minPokemon"], 1.0) as i64, num(&def["maxPokemon"], 6.0) as i64);
            let mut desired = min + rng.next_int((max - min + 1).max(1) as i32) as i64;
            let entries: Vec<&Value> = def["pool"].as_array().into_iter().flatten().collect();
            // (entry, weight, selectableTimes, uses)
            let mut working: Vec<(&Value, f64, i64, i64)> = entries
                .iter()
                .map(|e| (*e, num(&e["weight"], 1.0), num(&e["selectableTimes"], 1.0) as i64, 0))
                .filter(|(e, _, times, _)| {
                    let r = &e["npcLevels"];
                    let (lo, hi) = (r[0].as_u64().unwrap_or(1), r[1].as_u64().unwrap_or(100));
                    (lo..=hi).contains(&(level as u64)) && *times > 0
                })
                .collect();
            let mut out = vec![];
            while desired > 0 && working.iter().any(|w| w.1 != 0.0) {
                let forced: Vec<usize> = (0..working.len()).filter(|&i| working[i].1 == -1.0).collect();
                let i = if !forced.is_empty() {
                    forced[rng.next_int(forced.len() as i32) as usize]
                } else {
                    let weights: Vec<f32> = working.iter().map(|w| w.1 as f32).collect();
                    let Some(i) = rng.weighted(&weights) else { break };
                    i
                };
                working[i].3 += 1;
                let e = working[i].0;
                if working[i].3 >= working[i].2 {
                    working.remove(i);
                }
                desired -= 1;
                let variation = rng.next_int(num(&e["levelVariation"], 0.0).max(0.0) as i32 + 1) as u32;
                let lvl = if e["level"].is_null() { level + variation } else { num(&e["level"], level as f64) as u32 };
                if let Some(p) = e["pokemon"].as_str().and_then(|p| npc_pokemon(p, lvl.max(1))) {
                    out.push(p);
                }
            }
            if out.is_empty() {
                eprintln!("[cobblemon] npc had no Pokémon produced by their party provider");
            }
            out
        }
        _ => vec![],
    }
}

struct NoHost;
impl molang::Host for NoHost {
    fn call(&mut self, _: &mut Env, _: Option<&Obj>, _: &str, _: &[Val]) -> Val {
        ZERO
    }
}

/// NPCEntity.getPartyForChallenge: its party, else a fresh one when the class's provider isn't static.
pub fn party_for_challenge(host: &mut dyn ServerHost, entity: u32, player: u128) -> Option<Vec<Pokemon>> {
    if let Some(api) = provider() {
        let (class, marker) = crate::league_api::identity(host, entity)?;
        if let Some(team) = (api.party)(&class, marker.as_ref()) { return team; }
    }
    let (party, def, level) = with(host, entity, |n| (n.party.clone(), n.class()["party"].clone(), n.level))?;
    party.or_else(|| (!def.is_null() && !is_static(&def)).then(|| provide(host, entity, &def, level, Some(player))))
}

/// q.npc.can_battle: a healthy party Pokémon, or a provider that makes a party per challenge.
pub fn can_battle(n: &Npc) -> bool {
    n.party.as_ref().is_some_and(|p| p.iter().any(|m| m.hp > 0)) || {
        let def = &n.class()["party"];
        !def.is_null() && !is_static(def)
    }
}

// ---- spawning and commands ----

pub fn register_commands(commands: &mut Vec<mod_api::Command>) {
    if crate::addons::installed(crate::addons::LEAGUE) && provider().is_some() {
        commands.push(mod_api::Command::new(&format!("{LEAGUE_COMMAND} [view:word] [campaign:word]")));
        commands.push(mod_api::Command::op(&format!("{LEAGUE_ADMIN} <action:word> <player:player> [value:text]"), 2));
    }
    for c in [SPAWN, SPAWN_ALIAS] {
        commands.push(mod_api::Command::op(&format!("{c} <class:word> [level:integer]"), 2));
    }
    for c in [SPAWN_AT, SPAWN_AT_ALIAS] {
        commands.push(mod_api::Command::op(&format!("{c} <pos:vec3> <class:word> [level:integer]"), 2));
    }
    commands.push(mod_api::Command::op(&format!("{DELETE} [target:entity]"), 2));
    commands.push(mod_api::Command::op(&format!("{OPEN_DIALOGUE} <dialogue:word> <player:player>"), 2));
}

/// SpawnNPCCommand, NPCDeleteCommand and OpenDialogueCommand; the line to answer with.
pub fn run_command(host: &mut dyn ServerHost, source: &CommandSource, command: &CommandInvocation) -> Text {
    let red = |s: &str| Text::literal(s).with_style(crate::battle::ui::style(false, false, Some("red")));
    let arg_str = |k: &str| match command.argument(k) {
        Some(CommandArgumentValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    let player = match source {
        CommandSource::Player { player, .. } => Some(*player),
        _ => None,
    };
    match command.literals.first().map(String::as_str) {
        Some(LEAGUE_COMMAND) => match (player, provider()) {
            (Some(p), Some(api)) => (api.command)(host, p.uuid(), &arg_str("view"), &arg_str("campaign")),
            _ => red("Player only"),
        },
        Some(LEAGUE_ADMIN) => {
            let Some(CommandArgumentValue::Player(target)) = command.argument("player").cloned() else { return red("No player") };
            match provider() {
                Some(api) => (api.admin)(host, player.map(|p| p.uuid()), &arg_str("action"), target.uuid(), &arg_str("value")),
                None => red("No league"),
            }
        }
        Some(OPEN_DIALOGUE) => {
            let Some(CommandArgumentValue::Player(target)) = command.argument("player").cloned() else { return red("No player") };
            let id = res(&arg_str("dialogue"));
            if !dialogues().contains_key(&id) {
                return red(&format!("Invalid dialogue: {id}"));
            }
            dialogue::start(host, target.uuid(), &id, None);
            Text::literal("")
        }
        Some(DELETE) => {
            let target = match command.argument("target") {
                Some(CommandArgumentValue::Entity(e)) => Some(*e),
                _ => player.and_then(|p| crate::battle::wild::traced(&*host, p.entity())).and_then(|id| host.entity(id)),
            };
            let Some(e) = target.filter(|e| is_npc(&*host, e.id())) else {
                if player.is_none() && command.argument("target").is_none() {
                    return red_key("command.npcdelete.not_player");
                }
                return red_key("command.npcedit.non_npc");
            };
            let name = e.name(&*host).unwrap_or_default();
            npcs(|m| m.remove(&e.id()));
            e.discard(host);
            Text::translate("cobblemon.command.npcdelete.deleted", vec![Text::literal(name)]).with_style(crate::battle::ui::style(false, false, Some("green")))
        }
        Some(l) => {
            let class = res(&arg_str("class"));
            let custom_level = match provider().map(|api| (api.spawn_level)(&class)) {
                Some(Err(message)) => return message,
                Some(Ok(level)) => level,
                None => None,
            };
            if !classes().contains_key(&class) {
                return red(&format!("Unknown NPC class: {class}"));
            }
            let level = match command.argument("level") {
                Some(CommandArgumentValue::Integer(n)) => (*n).max(1) as u32,
                _ => 1,
            };
            // context.source.position and level: where the command runs (a player, command block or `execute`).
            let Some(world) = command.dimension.id(&*host).and_then(|d| host.level(&d)) else { return red("") };
            let pos = match (l == SPAWN_AT || l == SPAWN_AT_ALIAS, command.argument("pos")) {
                (true, Some(CommandArgumentValue::Vec3(v))) => *v,
                (true, _) => return red("Invalid position"),
                _ => command.position,
            };
            let Some(e) = world.spawn_mob(host, KIND, pos, SpawnReason::MobSummoned) else { return red("Unable to spawn at the given position") };
            npcs(|m| m.insert(e.id(), Npc::from_json(&Value::Null)));
            initialize(host, e.id(), &class, custom_level.unwrap_or(level));
            Text::literal("")
        }
        None => Text::literal(""),
    }
}

fn red_key(k: &str) -> Text {
    Text::translate(format!("cobblemon.{k}"), vec![]).with_style(crate::battle::ui::style(false, false, Some("red")))
}

/// NPCEntity.mobInteract: main hand, not while battling this NPC; the NPC's interaction, else its class's.
/// Takes every click on an NPC so the template never opens trades.
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    if ev.kind != KIND {
        return None;
    }
    let HostSide::Server(host) = side else { return Some(InteractionResult::Success) };
    let entity = u32::try_from(ev.entity).ok()?;
    let player = host.players().acting_player()?;
    if ev.hand != Hand::Main || battle::in_battle_with(entity, player.uuid()) {
        return Some(InteractionResult::Success);
    }
    let interaction = with(host, entity, |n| n.interaction.clone().unwrap_or_else(|| n.class()["interaction"].clone()))?;
    if let (Some(eye), Some(mob)) = (player.entity().eye_position(&*host), host.entity(entity).and_then(|e| host.mob(e))) {
        mob.look_at(host, eye);
    }
    let src = match interaction["type"].as_str() {
        Some("league") => {
            if let Some(api) = provider() { (api.challenge)(host, player.uuid(), entity); }
            return Some(InteractionResult::Success);
        }
        // The template is a trader: leaving its click unanswered opens the game's own trade screen.
        Some("league_association") => {
            let open = provider().is_some_and(|api| (api.association)(host, player.uuid(), entity));
            return (!open).then_some(InteractionResult::Success);
        }
        Some("dialogue") => {
            let id = res(interaction["dialogue"].as_str().unwrap_or(""));
            dialogue::start(host, player.uuid(), &id, Some(entity));
            return Some(InteractionResult::Success);
        }
        Some("script") => script(interaction["script"].as_str().unwrap_or("")).map(String::from),
        Some("custom_script") => interaction["script"].as_str().map(String::from),
        _ => None,
    };
    if let Some(src) = src {
        let mut env = npc_env(host, entity, Some(player.uuid()));
        run(host, &src, &mut env);
    }
    Some(InteractionResult::Success)
}

/// The NPC runtime with q./c. player and npc set.
pub fn npc_env(host: &mut dyn ServerHost, entity: u32, player: Option<u128>) -> Env {
    let mut env = Env::new();
    if let Some(v) = with(host, entity, |n| n.vars.clone()) {
        env.v = v;
    }
    env.queries.insert("npc".into(), Val::Obj(Obj::Npc(entity)));
    env.set_c("npc", Val::Obj(Obj::Npc(entity)));
    if let Some(p) = player {
        env.queries.insert("player".into(), Val::Obj(Obj::Player(p)));
        env.set_c("player", Val::Obj(Obj::Player(p)));
    }
    env
}

/// Evaluates server MoLang with this world's functions; dialogue calls are dropped (no dialogue here).
pub fn run(host: &mut dyn ServerHost, src: &str, env: &mut Env) -> Val {
    let mut ctx = Ctx { host, ops: vec![] };
    let v = molang::eval(src, env, &mut ctx);
    // config and data are structs scripts change in place: keep them with the entity.
    if let Some(Val::Obj(Obj::Npc(e))) = env.queries.get("npc").cloned() {
        save(ctx.host, e);
    }
    v
}

// ---- action effects (ActionEffectTimeline for an NPC) ----

struct Effect {
    entity: u32,
    steps: Vec<Value>,
    next: usize,
    wait: u32,
    env: Env,
}

static EFFECTS: Mutex<Vec<Effect>> = Mutex::new(vec![]);

/// Every server tick: action effect timelines, and the state of NPCs that are gone is dropped.
pub fn tick(host: &mut dyn ServerHost) {
    let mut effects = std::mem::take(&mut *EFFECTS.lock().unwrap());
    for e in &mut effects {
        if e.wait > 0 {
            e.wait -= 1;
            continue;
        }
        while let Some(step) = e.steps.get(e.next).cloned() {
            e.next += 1;
            match step["type"].as_str() {
                Some("molang") => {
                    run(host, step["expr"].as_str().unwrap_or(""), &mut e.env);
                }
                Some("animation") => {
                    for a in step["animation"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        render::play_animation(host, e.entity, a);
                    }
                }
                Some("pause") => {
                    e.wait = (step["pause"].as_f64().unwrap_or(0.0) * 20.0).round() as u32;
                    break;
                }
                _ => {}
            }
        }
    }
    effects.retain(|e| e.next < e.steps.len() || e.wait > 0);
    EFFECTS.lock().unwrap().append(&mut effects);
    static TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 200 == 0 {
        let ids: Vec<u32> = npcs(|m| m.keys().copied().collect());
        for id in ids.into_iter().filter(|id| host.entity(*id).is_none()) {
            npcs(|m| m.remove(&id));
        }
    }
    if let Some(api) = provider() { (api.tick)(host); }
    battle::tick(host);
    dialogue::tick(host);
    brain::tick(host);
}

// ---- player MoLang data (Cobblemon.molangData) ----

static PLAYER_DATA: Mutex<Option<HashMap<u128, Struct>>> = Mutex::new(None);
const DATA_KEY: &str = "cobblemon_molang";

fn player_data(host: &mut dyn ServerHost, player: u128) -> Struct {
    if let Some(s) = PLAYER_DATA.lock().unwrap().get_or_insert_with(HashMap::new).get(&player) {
        return s.clone();
    }
    let saved = host.player(player).and_then(|p| p.persistent_data(&*host)).and_then(|c| read_json_tag(c.get(&DATA_KEY.into())));
    let s = struct_of(&saved.unwrap_or_default());
    PLAYER_DATA.lock().unwrap().get_or_insert_with(HashMap::new).insert(player, s.clone());
    s
}

fn save_player_data(host: &mut dyn ServerHost, player: u128) {
    let s = player_data(host, player);
    let Some(p) = host.player(player) else { return };
    let mut c = p.persistent_data(&*host).unwrap_or_default();
    c.insert(DATA_KEY.into(), Tag::ByteArray(to_json(&Val::Struct(s)).to_string().into_bytes()));
    if let Err(e) = p.set_persistent_data(host, c) {
        eprintln!("[cobblemon] player molang data not saved: {e:?}");
    }
}

/// `q.player.data().<key>` read (0 when unset) and written back with the player's saved MoLang data.
pub fn player_data_num(host: &mut dyn ServerHost, player: u128, key: &str, set: Option<f64>) -> f64 {
    let data = player_data(host, player);
    let old = data.lock().unwrap().get(key).map_or(0.0, Val::num);
    if let Some(v) = set {
        data.lock().unwrap().insert(key.into(), Val::Num(v));
        save_player_data(host, player);
    }
    old
}

// ---- the MoLang host: NPC, player, item and world functions ----

/// MoLang evaluation against the server; `ops` collects q.dialogue calls for dialogue.rs to apply in order.
pub struct Ctx<'a> {
    pub host: &'a mut dyn ServerHost,
    pub ops: Vec<dialogue::Op>,
}

fn player_arg(host: &dyn ServerHost, v: Option<&Val>) -> Option<u128> {
    match v? {
        Val::Obj(Obj::Player(p)) => Some(*p),
        v => {
            let s = v.string();
            let hex: String = s.chars().filter(|c| *c != '-').collect();
            u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).or_else(|| host.players().player_by_name(&s).map(|p| p.uuid()))
        }
    }
}

impl molang::Host for Ctx<'_> {
    fn call(&mut self, env: &mut Env, target: Option<&Obj>, name: &str, args: &[Val]) -> Val {
        let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
        let x = |i: usize| args.get(i).map(Val::num).unwrap_or(0.0);
        let flag = |i: usize| args.get(i).is_none_or(Val::truthy);
        let host = &mut *self.host;
        match target {
            None => match name {
                "run_script" => match script(&s(0)) {
                    Some(src) => molang::eval(src, env, self),
                    None => ZERO,
                },
                "run_command" => Val::bool(host.commands().run_command(&s(0))),
                _ => ZERO,
            },
            Some(Obj::Dialogue(p)) => dialogue::call(self, *p, name, args),
            Some(Obj::DialoguePage(p, i)) => dialogue::page_call(host, *p, *i, name),
            Some(Obj::Item(r)) => item_fns::call(host, r, name, args),
            Some(Obj::ItemHolder(id)) => item_fns::holder_call(&*host, id, name, args),
            Some(Obj::Battle(id)) => crate::battle::script::battle_call(host, *id, name, args),
            Some(Obj::BattleActor(id, i)) => crate::battle::script::actor_call(host, *id, *i, name),
            Some(Obj::BattleMon(id, u)) => crate::battle::script::mon_call(host, *id, u, name, args),
            Some(o @ Obj::BattleCopy(..)) => pokemon_fns::call_obj(host, o, name, args),
            Some(Obj::World(p)) => match name {
                "game_time" => Val::Num(host.player(*p).and_then(|p| p.entity().level(&*host)).and_then(|l| l.game_time(&*host)).unwrap_or(0) as f64),
                _ => ZERO,
            },
            Some(Obj::Face(_)) => ZERO,
            Some(Obj::Pokemon(e)) => pokemon_fns::call(host, *e, name, args),
            Some(Obj::PartyMon(id)) => {
                let mons = BUILDING.lock().unwrap().clone();
                match mons.iter().position(|m| m.uuid == *id) {
                    Some(i) => pokemon_fns::call_building(host, mons, i, name, args),
                    None => ZERO,
                }
            }
            // PokemonStoreMoLangFunctions on the party being built (NPCPartyStore, uuid = the NPC's).
            Some(Obj::Party(npc)) => {
                let npc = *npc;
                let mon = |p: &Pokemon| Val::Obj(Obj::PartyMon(p.uuid.clone()));
                // PartyStore.add: false when full.
                let add = |p: Pokemon| {
                    let mut party = BUILDING.lock().unwrap();
                    let ok = party.len() < 6;
                    if ok {
                        party.push(p);
                    }
                    Val::bool(ok)
                };
                match name {
                    "uuid" => host.entity(npc).and_then(|e| e.uuid(host)).map_or(ZERO, |u| Val::Str(fmt_uuid(u))),
                    "add" => match args.first() {
                        Some(Val::Obj(Obj::Pokemon(e))) => party::entity_pokemon(host, *e).map_or(ZERO, add),
                        Some(Val::Obj(Obj::PartyMon(_))) => Val::bool(false),
                        _ => ZERO,
                    },
                    "add_by_properties" => npc_pokemon(&s(0), 1).map_or(Val::bool(false), add),
                    "remove_by_id" => {
                        let mut party = BUILDING.lock().unwrap();
                        match party.iter().position(|p| p.uuid == s(0)) {
                            Some(i) => {
                                party.remove(i);
                                Val::bool(true)
                            }
                            None => ZERO,
                        }
                    }
                    "heal" => {
                        BUILDING.lock().unwrap().iter_mut().for_each(Pokemon::heal);
                        Val::bool(true)
                    }
                    _ => {
                        let party = BUILDING.lock().unwrap().clone();
                        player_fns::read(&party.iter().collect::<Vec<_>>(), name, args, &mon).unwrap_or(ZERO)
                    }
                }
            }
            Some(Obj::PlayerParty(p)) => player_fns::party_call(host, *p, name, args),
            Some(Obj::Pc(p)) => player_fns::pc_call(host, *p, name, args),
            Some(Obj::Pokedex(p)) => player_fns::pokedex_call(host, *p, name, args),
            Some(Obj::DexSpecies(p, sp)) => player_fns::species_record_call(host, *p, sp, name, args),
            Some(Obj::DexForm(p, sp, f)) => player_fns::form_record_call(host, *p, sp, f, name, args),
            Some(Obj::Stored(p, u)) => pokemon_fns::call_stored(host, *p, u, name, args),
            Some(Obj::Player(p)) => {
                let p = *p;
                let Some(pr) = host.player(p) else { return ZERO };
                match name {
                    "username" | "name" => Val::Str(pr.name(&*host).unwrap_or_default()),
                    "uuid" => Val::Str(fmt_uuid(p)),
                    "is_player" => Val::bool(true),
                    "is_npc" | "is_pokemon" => ZERO,
                    "player" => Val::Obj(Obj::Player(p)),
                    "face" => Val::Obj(Obj::Face(Face::Player { uuid: p, left: flag(0) })),
                    "main_held_item" => item_fns::slot(p, pr.selected_slot(&*host).unwrap_or(0) as u32),
                    "battle" => crate::battle::script::started(p),
                    "environment" => crate::battle::script::environment(Val::Obj(Obj::Player(p)), new_struct()),
                    "active_dialogue" => match dialogue::player_in_dialogue(p) {
                        true => Val::Obj(Obj::Dialogue(p)),
                        false => ZERO,
                    },
                    "set_battle_theme" => {
                        crate::starter::set_battle_theme(host, p, &res_mc(&s(0)));
                        Val::bool(true)
                    }
                    "battle_music" => {
                        let (volume, pitch) = (args.get(1).map_or(1.0, Val::num) as f32, args.get(2).map_or(1.0, Val::num) as f32);
                        crate::battle::music::send(host, p, Some(&res_mc(&s(0))), volume, pitch, flag(3));
                        Val::bool(true)
                    }
                    "stop_battle_music" => {
                        crate::battle::music::send(host, p, None, 1.0, 1.0, true);
                        Val::bool(true)
                    }
                    "world" => Val::Obj(Obj::World(p)),
                    "data" => Val::Struct(player_data(host, p)),
                    "save_data" => {
                        save_player_data(host, p);
                        ZERO
                    }
                    "get_npc_data" => {
                        let id = match args.first() {
                            Some(Val::Obj(Obj::Npc(e))) => host.entity(*e).and_then(|e| e.uuid(host)).map(fmt_uuid).unwrap_or_default(),
                            _ => s(0),
                        };
                        let data = player_data(host, p);
                        let mut d = data.lock().unwrap();
                        match d.get(&id) {
                            Some(v @ Val::Struct(_)) => v.clone(),
                            _ => {
                                let v = Val::Struct(new_struct());
                                d.insert(id, v.clone());
                                v
                            }
                        }
                    }
                    "tell" => {
                        let _ = pr.tell(host, Text::literal(s(0)));
                        ZERO
                    }
                    "damage" => {
                        pr.entity().hurt(host, "minecraft:generic", x(0) as f32, None, None);
                        ZERO
                    }
                    "in_battle" => Val::bool(crate::battle::wild::in_battle(p)),
                    "is_party_at_full_health" => Val::bool(party::load(host, p).iter().all(|m| !needs_heal(m))),
                    "can_heal_at_healer" => {
                        let Some(level) = pr.entity().level(&*host) else { return ZERO };
                        let party = party::load(host, p);
                        Val::bool(crate::healing::can_heal_at(&*host, level, block_pos(args.first()), &party) == Some(true))
                    }
                    "put_pokemon_in_healer" => {
                        let Some(level) = pr.entity().level(&*host) else { return ZERO };
                        let party = party::load(host, p);
                        Val::bool(crate::healing::put_in_healer(host, level, block_pos(args.first()), p, &party))
                    }
                    _ => player_fns::player_call(host, p, name, args),
                }
            }
            Some(Obj::Npc(e)) => self.npc_call(env, *e, name, args),
        }
    }
}

/// ArrayStruct.asBlockPos.
fn block_pos(v: Option<&Val>) -> [i32; 3] {
    let Some(Val::Arr(a)) = v else { return [0; 3] };
    std::array::from_fn(|i| a.get(i).map(Val::num).unwrap_or(0.0) as i32)
}

/// HealingMachineBlockEntity.completeHealing for an NPC user: heals the party of the loaded NPC with `uuid`.
pub fn heal_party(host: &mut dyn ServerHost, uuid: u128) {
    let Some(e) = host.entity_by_uuid(mod_api::EntityUuid(uuid)).map(|e| e.id()).filter(|&e| is_npc(&*host, e)) else { return };
    if with(host, e, |n| n.party.iter_mut().flatten().for_each(Pokemon::heal)).is_some() {
        save(host, e);
    }
}

/// Pokemon.canBeHealed.
fn needs_heal(m: &Pokemon) -> bool {
    m.hp < m.max_hp() || !m.status.is_empty() || m.moves.iter().any(|s| s.pp < s.max_pp)
}

impl Ctx<'_> {
    fn npc_call(&mut self, env: &mut Env, e: u32, name: &str, args: &[Val]) -> Val {
        let s = |i: usize| args.get(i).map(Val::string).unwrap_or_default();
        let x = |i: usize| args.get(i).map(Val::num).unwrap_or(0.0);
        let flag = |i: usize| args.get(i).is_none_or(Val::truthy);
        let host = &mut *self.host;
        let mut changed = false;
        let get = |host: &mut dyn ServerHost, f: &dyn Fn(&Npc) -> Val| with(host, e, |n| f(n)).unwrap_or(ZERO);
        let v = match name {
            "is_npc" => Val::bool(true),
            "is_pokemon" | "is_player" => ZERO,
            "npc" => Val::Obj(Obj::Npc(e)),
            "class" => get(host, &|n| Val::Str(n.class.clone())),
            "name" => get(host, &|n| Val::Str(n.name.clone())),
            "level" => get(host, &|n| Val::Num(n.level as f64)),
            "uuid" => host.entity(e).and_then(|en| en.uuid(host)).map_or(ZERO, |u| Val::Str(fmt_uuid(u))),
            "has_aspect" => get(host, &|n| Val::bool(n.aspects().contains(&s(0)))),
            "aspects" => get(host, &|n| Val::Arr(n.aspects().into_iter().map(Val::Str).collect())),
            "config" => get(host, &|n| Val::Struct(n.config.clone())),
            "data" | "save_data" => get(host, &|n| Val::Struct(n.data.clone())),
            "environment" => get(host, &|n| crate::battle::script::environment(Val::Obj(Obj::Npc(e)), n.vars.clone())),
            "has_party" => get(host, &|n| Val::bool(n.party.is_some())),
            "put_pokemon_in_healer" => {
                let Some(en) = host.entity(e) else { return ZERO };
                let (Some(level), Some(uuid)) = (en.level(&*host), en.uuid(host)) else { return ZERO };
                let Some(party) = with(host, e, |n| n.party.clone()).flatten() else { return ZERO };
                Val::bool(crate::healing::put_in_healer(host, level, block_pos(args.first()), uuid, &party))
            }
            "can_battle" => get(host, &|n| Val::bool(can_battle(n))),
            "in_battle" | "is_in_battle" => Val::bool(battle::npc_in_battle(e)),
            "is_in_battle_with" => Val::bool(player_arg(&*host, args.first()).is_some_and(|p| battle::in_battle_with(e, p))),
            "is_in_dialogue" => Val::bool(dialogue::npc_in_dialogue(e)),
            // The brain's activity: idle unless battling (no chatting activity without a brain).
            "is_doing_activity" => {
                let battling = battle::npc_in_battle(e);
                Val::bool(args.iter().map(Val::string).any(|a| match a.trim_start_matches("minecraft:").trim_start_matches("cobblemon:") {
                    "idle" => !battling,
                    "battling" => battling,
                    _ => false,
                }))
            }
            "set_chatting" | "set_idling" | "set_movable" | "set_invulnerable" | "set_leashable" | "set_allow_projectile_hits" => Val::bool(true),
            "face" => Val::Obj(Obj::Face(Face::Reference { entity: e, left: flag(0) })),
            "was_hurt_by" => {
                let by = match args.first() {
                    Some(Val::Obj(Obj::Player(p))) => host.player(*p).map(|p| p.entity().id()),
                    Some(Val::Obj(Obj::Npc(n))) => Some(*n),
                    _ => None,
                };
                let last = host.entity(e).and_then(|en| host.living(en)).and_then(|l| l.last_attacker(&*host)).map(|a| a.id());
                Val::bool(by.is_some() && by == last)
            }
            "damage" => {
                if let Some(en) = host.entity(e) {
                    en.hurt(host, "minecraft:generic", x(0) as f32, None, None);
                }
                ZERO
            }
            "start_battle" => match player_arg(&*host, args.first()) {
                Some(p) => battle::start(host, p, e, &s(1), args.get(2).map_or(-1, |v| v.num() as i64), args.get(3).is_some_and(Val::truthy), args.get(4).is_some_and(Val::truthy), &s(5)),
                None => ZERO,
            },
            "stop_battles" => {
                battle::stop_npc(e);
                ZERO
            }
            "set_battle_theme" => {
                let class = with(host, e, |n| n.class().clone()).unwrap_or_default();
                battle::set_theme(&class, &res_mc(&s(0)));
                Val::bool(true)
            }
            "run_dialogue" => match player_arg(&*host, args.first()) {
                Some(p) => {
                    dialogue::start(host, p, &res(&s(1)), Some(e));
                    ZERO
                }
                None => ZERO,
            },
            "run_script" => match script(&s(0)) {
                Some(src) => molang::eval(src, env, self),
                None => ZERO,
            },
            "run_action_effect" => {
                let Some(steps) = action_effects().get(&res(&s(0))).and_then(Value::as_array).cloned() else { return ZERO };
                let mut fx = Env { v: env.v.clone(), t: new_struct(), c: env.c.clone(), queries: env.queries.clone() };
                fx.queries.insert("npc".into(), Val::Obj(Obj::Npc(e)));
                EFFECTS.lock().unwrap().retain(|f| f.entity != e);
                EFFECTS.lock().unwrap().push(Effect { entity: e, steps, next: 0, wait: 0, env: fx });
                Val::bool(true)
            }
            "play_animation" => {
                render::play_animation(host, e, &s(0));
                Val::bool(true)
            }
            "look_at_position" => {
                if let Some(mob) = host.entity(e).and_then(|en| host.mob(en)) {
                    mob.look_at(host, [x(0), x(1), x(2)]);
                }
                ZERO
            }
            "find_nearby_block" => find_block(host, e, &s(0), args.get(1).map_or(10.0, Val::num)),
            "set_name_tag_visible" => {
                with(host, e, |n| n.hide_name = !flag(0));
                changed = true;
                Val::bool(true)
            }
            "unset_interaction" => {
                with(host, e, |n| n.interaction = None);
                changed = true;
                Val::bool(true)
            }
            "set_dialogue_interaction" | "set_script_interaction" => {
                let id = res(&s(0));
                let i = if name == "set_dialogue_interaction" { json!({ "type": "dialogue", "dialogue": id }) } else { json!({ "type": "script", "script": id }) };
                with(host, e, |n| n.interaction = Some(i));
                changed = true;
                Val::bool(true)
            }
            "add_aspect" | "remove_aspect" => {
                let list: Vec<String> = args.iter().map(Val::string).collect();
                with(host, e, |n| {
                    n.applied.retain(|a| !list.contains(a));
                    if name == "add_aspect" {
                        n.applied.extend(list.iter().cloned());
                    }
                });
                changed = true;
                Val::bool(true)
            }
            "set_class" => {
                let id = res(&s(0));
                if !classes().contains_key(&id) {
                    eprintln!("[cobblemon] Unknown NPC class: {id}");
                    return ZERO;
                }
                with(host, e, |n| n.class = id);
                changed = true;
                Val::bool(true)
            }
            "party" => get(host, &|n| n.party.as_ref().map_or(ZERO, |p| Val::Arr(p.iter().map(|m| Val::Str(m.species.clone())).collect()))),
            // shortcut: party structs, hitbox and render scale setters and player textures are not
            // ported; none of the bundled data calls them.
            _ => ZERO,
        };
        if changed {
            save(&mut *self.host, e);
        }
        v
    }
}

/// EntityMoLangFunctions find_nearby_block: the nearest block of that id (or `#tag`, unsupported) in a cube of
/// side `range` around the entity, as [x, y, z]; 0 when none.
fn find_block(host: &mut dyn ServerHost, e: u32, block: &str, range: f64) -> Val {
    let Some(en) = host.entity(e) else { return ZERO };
    let (Some(pos), Some(level)) = (en.position(&*host), en.level(&*host)) else { return ZERO };
    let tag = block.strip_prefix('#');
    let id = tag.unwrap_or(block);
    let id = if id.contains(':') { id.to_string() } else { format!("minecraft:{id}") };
    let half = (range / 2.0).ceil() as i32;
    let c = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let mut best: Option<([i32; 3], i32)> = None;
    for dx in -half..=half {
        for dy in -half..=half {
            for dz in -half..=half {
                let p = [c[0] + dx, c[1] + dy, c[2] + dz];
                let d = dx * dx + dy * dy + dz * dz;
                if best.is_some_and(|b| b.1 <= d) {
                    continue;
                }
                let hit = level.block_state(&*host, p).is_some_and(|s| match tag {
                    Some(_) => host.block_in_tag(s.block(), &id) == Some(true),
                    None => s.block().id(&*host) == id,
                });
                if hit {
                    best = Some((p, d));
                }
            }
        }
    }
    best.map_or(ZERO, |(p, _)| Val::Arr(p.iter().map(|&i| Val::Num(i as f64)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npc_records_accept_legacy_and_large_json() {
        let legacy = Tag::String(r#"{"level":12}"#.into());
        assert_eq!(read_json_tag(Some(&legacy)).unwrap()["level"], 12);
        let large = serde_json::json!({"text": "a".repeat(70000)});
        assert_eq!(read_json_tag(Some(&Tag::ByteArray(large.to_string().into_bytes()))), Some(large));
        assert!(read_json_tag(Some(&Tag::ByteArray(vec![0xff]))).is_none());
    }

    #[test]
    fn xorwow_matches_kotlin() {
        // kotlin.random.Random(seed): nextInt(), nextInt(0,7), nextInt(3,11), nextInt(0,1), nextFloat(), nextInt(0,6),
        // printed by kotlin-stdlib 2.2.10.
        for (seed, want) in [(0, (-1934310868, 1, 9, 0, 0.659103f32, 5)), (12345, (-984488024, 4, 9, 0, 0.65482855, 4)), (-987654321, (-468706881, 6, 6, 0, 0.4598471, 5))] {
            let mut r = KRandom::seeded(seed);
            let got = (r.next(), r.next_int(7), 3 + r.next_int(8), r.next_int(1), r.next_float(), r.next_int(6));
            assert_eq!(got, want, "seed {seed}");
        }
    }

    #[test]
    fn classes_and_parties() {
        for (id, c) in classes() {
            assert!(c["names"].as_array().is_some_and(|n| !n.is_empty()), "{id}");
            let p = provide_party(&c["party"], 10, &mut KRandom::Default);
            if c["party"]["type"] == "pool" {
                assert!(!p.is_empty(), "{id}: pool made no party");
            }
        }
        assert!(is_static(&json!({"type": "simple"})) && !is_static(&json!({"type": "pool"})) && !is_static(&json!({"type": "cobblemon:script", "isStatic": false})));
        let mut num = |v: &Value, d: f64| v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(d);
        assert_eq!(int_range(&json!("3-7"), &mut num, (0, 0)), Some((3, 7)));
        assert_eq!(int_range(&json!("-2"), &mut num, (0, 0)), Some((-2, -2)));
        assert_eq!(int_range(&json!({"min": "5", "max": "4"}), &mut num, (0, 0)), None);
        // slot 1 takes the "ace" (required label present), slot 2 can't take it again (maxSelectableTimes 1), the
        // aspect-locked entry is out, and "any" picks from the rest.
        let pool = json!({"entries": [
            {"pokemon": "charizard level=50", "labels": ["ace"], "maxSelectableTimes": 1, "required": ["ace"]},
            {"pokemon": "rattata", "labels": ["filler"], "levelVariation": "2-2", "movesetBuilders": ["cobblemon:wild"]},
            {"pokemon": "mew", "labels": ["filler"], "npcAspects": ["legend"]},
            {"pokemon": "pidgey", "labels": ["old"], "npcLevels": "50-60"}
        ]});
        let comp = json!({"slot1": ["ace"], "slot2": ["ace", "filler"], "slot3": ["any"], "slot4": ["any"]});
        let party = compose(&pool, &comp, 10, &[], 3, &mut KRandom::Default, &mut num);
        let names: Vec<(&str, u32)> = party.iter().map(|p| (p.species.as_str(), p.level)).collect();
        assert_eq!(names, [("charizard", 50), ("rattata", 12), ("rattata", 12)]);
        assert!(!party[1].moves.is_empty());
        let v = from_json(&json!({"a": 1, "b": {"c": "x"}, "d": [true]}));
        assert_eq!(to_json(&v), json!({"a": 1.0, "b": {"c": "x"}, "d": [1.0]}));
        assert_eq!(fmt_uuid(0x0123456789abcdef0123456789abcdef), "01234567-89ab-cdef-0123-456789abcdef");
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::NPCS", NPCS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("npc::EFFECTS", EFFECTS.lock().map_or(0, |g| g.len())));
    out.push(("npc::PLAYER_DATA", PLAYER_DATA.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}

#[test]
fn league_visitor_marker_survives_reload_without_marking_manual_trainers() {
    let mut n = Npc::from_json(&Value::Null);
    assert!(n.interaction.is_none());
    n.interaction = Some(json!({"type":"league","visitor":true}));
    let restored = Npc::from_json(&n.to_json());
    assert_eq!(restored.interaction, n.interaction);
}

#[test]
fn base_npcs_do_not_register_an_absent_league() {
    let mut commands = Vec::new();
    register_commands(&mut commands);
    if provider().is_none() {
        assert_eq!(commands.len(), 6);
        assert!(!classes().contains_key("cobblemon:league_iris"));
    }
}
