//! The Pokédex (api/pokedex): per-player dex records (PokedexManager / SpeciesDexRecord / FormDexRecord), kept in the
//! player's data in Cobblemon's own JSON shape and synced to the client; the dexes and entries (Dexes, PokedexEntry)
//! from tools/gen_pokedex.py; and /pokedex (PokedexCommand). The screen is client.rs.
use std::collections::HashMap;
use std::sync::OnceLock;

use mod_api::{AttachmentCodec, AttachmentType, Compound, Holder, PayloadBytes, PayloadId, PlayerRef, ServerHost, Tag, Text};
use serde_json::{json, Map, Value};

use crate::party::Pokemon;

pub mod client;
mod habitat;
mod explorer;
pub(crate) use explorer::load_explorer;
mod data;
pub(crate) mod extra;
pub mod scan;
mod scan_rings;
pub mod tabs;

pub const SYNC: &str = "cobblemon:pokedex";
pub const COMMAND: &str = "pokedex";
/// Cobblemon config maxPokemonLevel, what addAllShinyStatesAndGenders sets.

// ---- data ------------------------------------------------------------------------------------------------------

pub struct Form {
    pub name: &'static str,
    pub aspects: Vec<&'static str>,
    pub types: Vec<&'static str>,
    pub stats: [u32; 6],
    pub height: f32,
    pub weight: f32,
    pub base_scale: f32,
    pub desc: Vec<&'static str>,
    /// Ability ids, hidden ones last.
    pub abilities: Vec<&'static str>,
    pub drops: Vec<Drop>,
}

/// ItemDropEntry: item id, quantity, quantityRange ("" when fixed) and percentage.
pub struct Drop {
    pub item: &'static str,
    pub quantity: u32,
    pub range: &'static str,
    pub percentage: f32,
}

pub struct Species {
    pub id: &'static str,
    pub dex: u32,
    pub implemented: bool,
    pub male_ratio: f32,
    /// The standard form first.
    pub forms: Vec<Form>,
}

impl Species {
    /// Species.getForm: the last form whose aspects are all present, else the standard form.
    pub fn form(&self, aspects: &[String]) -> &Form {
        self.forms[1..].iter().rev().find(|f| f.aspects.iter().all(|a| aspects.iter().any(|x| x == a))).unwrap_or(&self.forms[0])
    }
    pub fn form_named(&self, name: &str) -> Option<&Form> {
        self.forms.iter().find(|f| f.name.eq_ignore_ascii_case(name))
    }
    /// FormData.possibleGenders.
    fn genders(&self) -> Vec<&'static str> {
        match self.male_ratio {
            r if r < 0.0 => vec!["GENDERLESS"],
            r if r == 0.0 => vec!["FEMALE"],
            r if r == 1.0 => vec!["MALE"],
            _ => vec!["MALE", "FEMALE"],
        }
    }
}

/// PokedexEntry: a species and its display forms, each with the forms whose records unlock it.
pub struct Entry {
    pub species: &'static str,
    pub forms: Vec<(&'static str, Vec<&'static str>)>,
}

pub struct Data {
    /// Dexes.dexEntryMap in sortOrder.
    pub dexes: Vec<(&'static str, Vec<Entry>)>,
    pub species: HashMap<&'static str, Species>,
}

pub fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let list = |s: &'static str| -> Vec<&'static str> { s.split(',').filter(|x| !x.is_empty()).collect() };
        let num = |s: &str| s.parse::<f32>().unwrap_or(0.0);
        let species = data::SPECIES.lines().filter_map(|l| {
            let p: Vec<&'static str> = l.split('|').collect();
            let forms = p.get(4)?.split(';').filter_map(|f| {
                let f: Vec<&'static str> = f.split('~').collect();
                let mut stats = [0; 6];
                for (s, v) in stats.iter_mut().zip(f.get(3)?.split(',')) {
                    *s = v.parse().unwrap_or(0);
                }
                Some(Form {
                    name: f[0], aspects: list(f[1]), types: list(f[2]), stats,
                    height: num(f[4]), weight: num(f[5]), base_scale: num(f[6]),
                    desc: f[7].split('&').filter(|x| !x.is_empty()).collect(),
                    abilities: list(f.get(8).copied().unwrap_or("")),
                    drops: list(f.get(9).copied().unwrap_or("")).into_iter().filter_map(|d| {
                        let d: Vec<&'static str> = d.split('*').collect();
                        Some(Drop { item: d.first()?, quantity: d.get(1)?.parse().unwrap_or(1), range: d.get(2)?, percentage: num(d.get(3)?) })
                    }).collect(),
                })
            }).collect();
            Some((p[0], Species { id: p[0], dex: p[1].parse().unwrap_or(0), implemented: p[2] == "1", male_ratio: num(p[3]), forms }))
        }).collect();
        let dexes = data::DEXES.lines().filter_map(|l| {
            let (id, rest) = l.split_once('|')?;
            let entries = rest.split(';').filter_map(|e| {
                let (s, fs) = e.split_once('=')?;
                let forms = fs.split('/').filter_map(|f| { let (d, u) = f.split_once('>')?; Some((d, u.split('+').collect())) }).collect();
                Some(Entry { species: s, forms })
            }).collect();
            Some((id, entries))
        }).collect();
        Data { dexes, species }
    })
}

/// PokedexCosmeticVariation: its name (a translation key), icon (a gui texture path, `pokedex/variation/shape`) and
/// the aspects it cycles through ("" for none).
pub struct Variation {
    pub name: &'static str,
    pub icon: String,
    pub aspects: Vec<&'static str>,
}

/// A species' entry variations and displayAspects (PokedexEntry), from data::VARIATIONS.
pub fn variations(species: &str) -> (Vec<&'static str>, &'static [Variation]) {
    static V: OnceLock<HashMap<&'static str, (Vec<&'static str>, Vec<Variation>)>> = OnceLock::new();
    let all = V.get_or_init(|| {
        data::VARIATIONS.lines().filter_map(|l| {
            let mut p = l.split('|');
            let (sp, shown, vs) = (p.next()?, p.next()?, p.next().unwrap_or(""));
            let vs = vs.split(';').filter(|v| !v.is_empty()).filter_map(|v| {
                let mut f = v.split('>');
                let (name, icon, aspects) = (f.next()?, f.next()?, f.next()?);
                let icon = icon.trim_start_matches("cobblemon:textures/gui/").trim_end_matches(".png").to_string();
                Some(Variation { name, icon, aspects: aspects.split(',').map(|a| if a == "-" { "" } else { a }).collect() })
            }).collect();
            Some((sp, (shown.split(',').filter(|a| !a.is_empty()).collect(), vs)))
        }).collect()
    });
    all.get(species).map_or((vec![], &[][..]), |(a, v)| (a.clone(), v.as_slice()))
}

pub fn dex(id: &str) -> Option<&'static [Entry]> {
    let id = id.strip_prefix("cobblemon:").unwrap_or(id);
    data().dexes.iter().find(|d| d.0 == id).map(|d| d.1.as_slice())
}

// ---- records (shared with the client) --------------------------------------------------------------------------

/// PokedexEntryProgress ordinal: UNREGISTERED 0, SEEN 1, OWNED 2 (with the old ENCOUNTERED / CAUGHT names).
pub fn rank(knowledge: &Value) -> u8 {
    match knowledge.as_str() {
        Some("OWNED" | "CAUGHT") => 2,
        Some("SEEN" | "ENCOUNTERED") => 1,
        _ => 0,
    }
}

/// The record of one form of a species, from a speciesRecords map.
fn form_record<'a>(records: &'a Map<String, Value>, species: &str, form: &str) -> Option<&'a Value> {
    records.get(&format!("cobblemon:{species}"))?.get("formRecords")?.get(form.to_lowercase())
}

/// getHighestKnowledgeFor(entry, form): the best knowledge of the display form's unlock forms.
pub fn form_knowledge(records: &Map<String, Value>, species: &str, unlocks: &[&str]) -> u8 {
    unlocks.iter().filter_map(|u| form_record(records, species, u)).map(|r| rank(&r["knowledge"])).max().unwrap_or(0)
}

/// getKnowledgeForSpecies: the best knowledge of any of the species' form records.
pub fn species_knowledge(records: &Map<String, Value>, species: &str) -> u8 {
    records.get(&format!("cobblemon:{species}")).and_then(|s| s["formRecords"].as_object())
        .map_or(0, |f| f.values().map(|r| rank(&r["knowledge"])).max().unwrap_or(0))
}

/// AbstractPokedexManager.getNewInformation: NONE 0, SPECIES 1, FORM 2, VARIATION 3.
pub fn new_information(records: &Map<String, Value>, p: &Pokemon) -> u8 {
    if species_knowledge(records, &p.species) == 0 {
        return 1;
    }
    let Some(sp) = data().species.get(p.species.as_str()) else { return 0 };
    let aspects = p.all_aspects();
    let srec = &records[&format!("cobblemon:{}", p.species)];
    let frec = &srec["formRecords"][sp.form(&aspects).name.to_lowercase()];
    if rank(&frec["knowledge"]) == 0 {
        return 2;
    }
    let shiny = if p.shiny { "shiny" } else { "normal" };
    if aspects.iter().any(|a| !has(&srec["aspects"], a)) || !has(&frec["genders"], gender_name(&p.gender)) || !has(&frec["seenShinyStates"], shiny) {
        return 3;
    }
    0
}

/// getHighestKnowledgeFor(entry).
pub fn entry_knowledge(records: &Map<String, Value>, e: &Entry) -> u8 {
    e.forms.iter().map(|f| form_knowledge(records, e.species, &f.1)).max().unwrap_or(0)
}

// ---- server ----------------------------------------------------------------------------------------------------

// shortcut: JSON records are a byte array in the player's attachment rather than Cobblemon's standalone file.
// Legacy NBT strings remain readable.
static DEX: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "pokedex",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};

/// The player's speciesRecords.
pub(crate) fn records_of(host: &mut dyn ServerHost, player: u128) -> Map<String, Value> {
    load(host, player)
}

/// Changes the player's records with `f` (true when changed), saved and sent to the client.
pub(crate) fn edit(host: &mut dyn ServerHost, player: u128, f: impl FnOnce(&mut Map<String, Value>) -> bool) {
    let mut records = load(host, player);
    if f(&mut records) {
        save(host, player, &records);
        send(host, player, &records, true);
    }
}

/// getGlobalCalculatedValue (None) or getDexCalculatedValue of a dex: SeenCount, CaughtCount, SeenPercent and
/// CaughtPercent; None for an unknown dex.
pub(crate) fn values(records: &Map<String, Value>, dex_id: Option<&str>) -> Option<[f64; 4]> {
    let (known, total): (Vec<u8>, usize) = match dex_id {
        Some(id) => {
            let entries = dex(id)?;
            (entries.iter().map(|e| species_knowledge(records, e.species)).collect(), entries.len())
        }
        None => {
            let mut all: Vec<&str> = data().dexes.iter().flat_map(|d| d.1.iter().map(|e| e.species)).collect();
            all.sort_unstable();
            all.dedup();
            let known = records.values().map(|r| r["formRecords"].as_object().map_or(0, |f| f.values().map(|r| rank(&r["knowledge"])).max().unwrap_or(0))).collect();
            (known, all.len())
        }
    };
    let seen = known.iter().filter(|k| **k > 0).count() as f64;
    let caught = known.iter().filter(|k| **k == 2).count() as f64;
    let pct = |n: f64| (n as f32 / total as f32 * 100.0) as f64;
    Some([seen, caught, pct(seen), pct(caught)])
}

fn load(host: &mut dyn ServerHost, player: u128) -> Map<String, Value> {
    let c = DEX.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default();
    decode_records(&c)
}

fn decode_records(c: &Compound) -> Map<String, Value> {
    let mut v: Value = match c.get(&"pokedex".into()) {
        Some(Tag::ByteArray(bytes)) => serde_json::from_slice(bytes),
        Some(Tag::String(s)) => serde_json::from_str(&s.to_string_lossy()), // legacy saves
        _ => return Map::new(),
    }.unwrap_or_default();
    match v.get_mut("speciesRecords").map(Value::take) {
        Some(Value::Object(records)) => records,
        _ => Map::new(),
    }
}

fn encode_records(player: u128, records: &Map<String, Value>) -> Compound {
    let mut c = Compound::new();
    let s = json!({ "uuid": uuid_string(player), "speciesRecords": records }).to_string();
    // NBT strings have a u16 byte length. A completed national dex exceeds that limit.
    c.insert("pokedex".into(), Tag::ByteArray(s.into_bytes()));
    c
}

fn save(host: &mut dyn ServerHost, player: u128, records: &Map<String, Value>) {
    let c = encode_records(player, records);
    if let Err(e) = DEX.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] pokedex not saved: {e:?}");
    }
}

fn uuid_string(u: u128) -> String {
    let h = format!("{u:032x}");
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// Sends records to the client: all of them (replacing its copy), or just the changed species.
fn send(host: &mut dyn ServerHost, player: u128, records: &Map<String, Value>, full: bool) {
    if let Some(p) = host.player(player) {
        // The learned TMs ride along on a full sync, for the moves tab (MovesLearnsetWidget's learnedTMs).
        let tms = if full { json!(crate::items::tm::learned(host, player)) } else { Value::Null };
        let msg = json!({ "full": full, "records": records, "tms": tms }).to_string();
        let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(msg.into_bytes()));
    }
}

fn gender_name(g: &str) -> &'static str {
    match g { "M" => "MALE", "F" => "FEMALE", _ => "GENDERLESS" }
}

fn has(list: &Value, x: &str) -> bool {
    list.as_array().is_some_and(|a| a.iter().any(|v| v == x))
}

fn push(list: &mut Value, x: &str) {
    if !list.is_array() {
        *list = json!([]);
    }
    if !has(list, x) {
        list.as_array_mut().unwrap().push(json!(x));
    }
}

/// FormDexRecord.encountered / obtained: wouldBeDifferent, then addInformation. True when the record changed.
fn record(records: &mut Map<String, Value>, p: &Pokemon, knowledge: u8) -> bool {
    let Some(sp) = data().species.get(p.species.as_str()) else { return false };
    let aspects = p.all_aspects();
    let form = sp.form(&aspects).name.to_lowercase();
    let srec = records.entry(format!("cobblemon:{}", p.species)).or_insert_with(|| json!({ "aspects": [], "formRecords": {} }));
    let gender = gender_name(&p.gender);
    let shiny = if p.shiny { "shiny" } else { "normal" };
    let frec = &srec["formRecords"][&form];
    let level = frec["highest_level"].as_i64().unwrap_or(-1);
    let different = !has(&frec["genders"], gender)
        || !has(&frec["seenShinyStates"], shiny)
        || knowledge > rank(&frec["knowledge"])
        || (knowledge == 2 && level < p.level as i64)
        || !aspects.iter().all(|a| has(&srec["aspects"], a));
    if !different {
        return false;
    }
    if !srec["formRecords"].is_object() {
        srec["formRecords"] = json!({});
    }
    let frec = srec["formRecords"].as_object_mut().unwrap().entry(form).or_insert_with(|| json!({ "highest_level": -1, "knowledge": "UNREGISTERED" }));
    push(&mut frec["genders"], gender);
    if knowledge == 2 {
        frec["highest_level"] = json!(level.max(p.level as i64));
    }
    push(&mut frec["seenShinyStates"], shiny);
    if knowledge > rank(&frec["knowledge"]) {
        frec["knowledge"] = json!(if knowledge == 2 { "OWNED" } else { "SEEN" });
    }
    for a in &aspects {
        push(&mut srec["aspects"], a);
    }
    if knowledge == 2 {
        srec["highestLevel"] = json!(srec["highestLevel"].as_i64().unwrap_or(-1).max(p.level as i64));
    }
    true
}

fn add(host: &mut dyn ServerHost, player: u128, mons: &[&Pokemon], knowledge: u8) {
    let mut records = load(host, player);
    let keys: Vec<String> = mons.iter().filter(|p| record(&mut records, p, knowledge)).map(|p| format!("cobblemon:{}", p.species)).collect();
    let changed: Map<String, Value> = keys.into_iter().filter_map(|k| Some((k.clone(), records.get(&k)?.clone()))).collect();
    if !changed.is_empty() {
        save(host, player, &records);
        send(host, player, &changed, false);
    }
}

/// For the capture calculator: CaughtCount (species known as OWNED), getKnowledgeForSpecies of `p`'s species
/// (Repeat Ball) and the knowledge of its form (PokedexStatusCaptureInfluencer), as `rank` numbers.
pub fn capture_knowledge(host: &mut dyn ServerHost, player: u128, p: &Pokemon) -> (usize, u8, u8) {
    let records = load(host, player);
    let species_rank = |r: &Value| r["formRecords"].as_object().map_or(0, |f| f.values().map(|f| rank(&f["knowledge"])).max().unwrap_or(0));
    let caught = records.values().filter(|r| species_rank(r) == 2).count();
    let species = records.get(&format!("cobblemon:{}", p.species)).map_or(0, species_rank);
    let form = data().species.get(p.species.as_str()).map_or(0, |sp| {
        let aspects = p.all_aspects();
        form_record(&records, &p.species, sp.form(&aspects).name).map_or(0, |r| rank(&r["knowledge"]))
    });
    (caught, species, form)
}

/// PokedexManager.encounter: seen (a wild Pokémon battled or scanned).
pub fn encounter(host: &mut dyn ServerHost, player: u128, p: &Pokemon) {
    add(host, player, &[p], 1);
}

/// PokedexManager.obtain: owned (caught, given, evolved, in the party or PC).
pub fn obtain(host: &mut dyn ServerHost, player: u128, mons: &[&Pokemon]) {
    add(host, player, mons, 2);
}

/// On login: what the player already owns (stores filled before the dex existed), then the whole dex to the client.
pub fn logged_in(host: &mut dyn ServerHost, player: u128) {
    let party = crate::party::load(host, player);
    let pc = crate::pc::with(host, player, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten().cloned()).collect::<Vec<_>>(), false));
    obtain(host, player, &party.iter().chain(&pc).collect::<Vec<_>>());
    let records = load(host, player);
    send(host, player, &records, true);
}

/// A Pokémon right-clicked with a Pokédex: the interaction passes, so the item is used (held to scan); the
/// client keeps the species for a short click, which opens its entry (PokedexItem.releaseUsing).
pub fn entity_interact(side: mod_api::HostSide, ev: &mut mod_api::EntityInteractEvent<'_>) -> Option<mod_api::InteractionResult> {
    if ev.hand != mod_api::Hand::Main || !ev.kind.starts_with("cobblemon:") {
        return None;
    }
    if let mod_api::HostSide::Client(host) = side {
        let id = ev.stack.map(|s| s.item().id(&*host))?;
        client::entity_interact(host, ev.kind, Some(&id));
    }
    None
}

pub fn is_pokedex(item: &str) -> bool {
    item.strip_prefix("cobblemon:pokedex_").is_some_and(|c| client::COLORS.contains(&c))
}

// ---- /pokedex --------------------------------------------------------------------------------------------------

pub fn register_commands(commands: &mut Vec<mod_api::Command>) {
    explorer::register_commands(commands);
    for verb in ["grant", "revoke"] {
        commands.push(mod_api::Command::op(&format!("{COMMAND} {verb} <player:player> all <dex:word>"), 2));
        commands.push(mod_api::Command::op(&format!("{COMMAND} {verb} <player:player> only <species:word> <form:word>"), 2));
    }
    commands.push(mod_api::Command::op(&format!("{COMMAND} printcalculations <player:player>"), 2));
    commands.push(mod_api::Command::op(&format!("{COMMAND} printcalculations <player:player> all"), 2));
    commands.push(mod_api::Command::op(&format!("{COMMAND} printcalculations <player:player> <dex:word>"), 2));
}

/// addAllShinyStatesAndGenders + setKnowledgeProgress(OWNED) on every unlock form of the display forms kept by `keep`.
fn grant(records: &mut Map<String, Value>, e: &Entry, keep: impl Fn(&str) -> bool) {
    let Some(sp) = data().species.get(e.species) else { return };
    let srec = records.entry(format!("cobblemon:{}", e.species)).or_insert_with(|| json!({ "aspects": [], "formRecords": {} }));
    if !srec["formRecords"].is_object() {
        srec["formRecords"] = json!({});
    }
    for (_, unlocks) in e.forms.iter().filter(|f| keep(f.0)) {
        for u in unlocks {
            let frec = &mut srec["formRecords"][u.to_lowercase()];
            for g in sp.genders() {
                push(&mut frec["genders"], g);
            }
            push(&mut frec["seenShinyStates"], "shiny");
            push(&mut frec["seenShinyStates"], "normal");
            frec["highest_level"] = json!(crate::party::MAX_LEVEL());
            frec["knowledge"] = json!("OWNED");
        }
    }
    // PokedexCommand: speciesRecord.addAspects(dexEntry.variations.flatMap { it.aspects })
    for v in variations(e.species).1 {
        for a in &v.aspects {
            push(&mut srec["aspects"], a);
        }
    }
}

pub fn run_command(host: &mut dyn ServerHost, cmd: &mod_api::CommandInvocation) -> Text {
    let arg = |k: &str| match cmd.argument(k) {
        Some(mod_api::CommandArgumentValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    let Some(mod_api::CommandArgumentValue::Player(target)) = cmd.argument("player").cloned() else { return Text::literal("") };
    let target: PlayerRef = target;
    let player = target.uuid();
    let who = target.name(&*host).unwrap_or_default();
    let lit: Vec<&str> = cmd.literals.iter().map(String::as_str).collect();
    let mut records = load(host, player);
    if lit.get(1) == Some(&"catalogue") {
        return explorer::catalogue(host, player, &mut records, lit.get(2).copied().unwrap_or(""), &arg("species"));
    }
    if lit.get(1) == Some(&"printcalculations") {
        let lines = match lit.get(2) {
            Some(&"all") => print_global(&records),
            _ => {
                let id = if cmd.argument("dex").is_some() { arg("dex") } else { "national".into() };
                let Some(entries) = dex(&id) else { return red(format!("Unknown dex {id}")) };
                let id = format!("cobblemon:{}", id.strip_prefix("cobblemon:").unwrap_or(&id));
                print_dex(&records, &id, entries)
            }
        };
        let (last, rest) = lines.split_last().unwrap();
        for l in rest {
            let _ = host.commands().feedback(Text::literal(l.clone()));
        }
        return Text::literal(last.clone());
    }
    let line = match lit.as_slice() {
        [_, verb, "all"] => {
            let Some(entries) = dex(&arg("dex")) else { return red(format!("Unknown dex {}", arg("dex"))) };
            for e in entries {
                if *verb == "grant" { grant(&mut records, e, |_| true) } else { records.remove(&format!("cobblemon:{}", e.species)); }
            }
            if *verb == "grant" { format!("Filled dex of {who}") } else { format!("Cleared dex of {who}") }
        }
        [_, verb, "only"] => {
            let species = arg("species");
            let species = species.strip_prefix("cobblemon:").unwrap_or(&species).to_lowercase();
            let Some(sp) = data().species.get(species.as_str()) else { return red(format!("Unknown species {species}")) };
            let Some(form) = sp.form_named(&arg("form")) else { return red(format!("Unknown form {}", arg("form"))) };
            // Form.formOnlyShowdownId: the form name lowercased without separators, "" for the standard form.
            let show = if form.name == "Normal" { String::new() } else { form.name.to_lowercase().replace(['-', ' '], "") };
            let name = format!("{}{}", &sp.id[..1].to_uppercase(), &sp.id[1..]);
            if *verb == "grant" {
                if let Some(e) = dex("national").and_then(|d| d.iter().find(|e| e.species == sp.id)) {
                    grant(&mut records, e, |d| d == form.name);
                }
                format!("Granted {name}-{show} to {who}")
            } else {
                if let Some(f) = records.get_mut(&format!("cobblemon:{}", sp.id)).and_then(|s| s["formRecords"].as_object_mut()) {
                    f.remove(&form.name.to_lowercase());
                }
                format!("Removed {name}-{show} from {who}")
            }
        }
        _ => return Text::literal(""),
    };
    save(host, player, &records);
    send(host, player, &records, true);
    Text::literal(line)
}

// ---- printcalculations (PokedexValueCalculator: SeenCount, CaughtCount, SeenPercent, CaughtPercent) ----

/// Kotlin's Float.toString for these percentages.
fn kfloat(v: f32) -> String {
    format!("{v:?}")
}

const CALCULATORS: [&str; 4] = ["SeenCount", "CaughtCount", "SeenPercent", "CaughtPercent"];

/// The four values over `species` (a dex's entries), as printed.
fn calculations(records: &Map<String, Value>, species: &[&str]) -> [String; 4] {
    let seen = species.iter().filter(|s| species_knowledge(records, s) > 0).count();
    let caught = species.iter().filter(|s| species_knowledge(records, s) == 2).count();
    let pct = |n: usize| kfloat(n as f32 / species.len() as f32 * 100.0);
    [seen.to_string(), caught.to_string(), pct(seen) + "%", pct(caught) + "%"]
}

/// printValues / printNationalDexValues.
fn print_dex(records: &Map<String, Value>, id: &str, entries: &[Entry]) -> Vec<String> {
    let species: Vec<&str> = entries.iter().map(|e| e.species).collect();
    calculations(records, &species).iter().zip(CALCULATORS).map(|(v, c)| format!("{c} result for {id}: {v}")).collect()
}

/// printValuesGlobal: the global values over every species record, then each dex's completion.
fn print_global(records: &Map<String, Value>) -> Vec<String> {
    let knowledge: Vec<u8> = records.values().map(|r| r["formRecords"].as_object().map_or(0, |f| f.values().map(|r| rank(&r["knowledge"])).max().unwrap_or(0))).collect();
    let seen = knowledge.iter().filter(|k| **k > 0).count();
    let caught = knowledge.iter().filter(|k| **k == 2).count();
    // DexEntries.entries: every species any dex lists.
    let mut all: Vec<&str> = data().dexes.iter().flat_map(|d| d.1.iter().map(|e| e.species)).collect();
    all.sort_unstable();
    all.dedup();
    let pct = |n: usize| kfloat(n as f32 / all.len() as f32 * 100.0);
    let values = [seen.to_string(), caught.to_string(), pct(seen) + "%", pct(caught) + "%"];
    let mut out: Vec<String> = values.iter().zip(CALCULATORS).map(|(v, c)| format!("{c} result: {v}")).collect();
    for (id, entries) in &data().dexes {
        let species: Vec<&str> = entries.iter().map(|e| e.species).collect();
        let v = calculations(records, &species);
        out.push(format!("Completion for cobblemon:{id}: Seen: {}% Caught: {}%", v[2].trim_end_matches('%'), v[3].trim_end_matches('%')));
    }
    out
}

fn red(s: String) -> Text {
    Text::literal(s).with_style(crate::battle::ui::style(false, false, Some("#FF5555")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn national_dex_survives_nbt_string_limit_and_reads_legacy_saves() {
        let mut records = Map::new();
        let entries = dex("national").unwrap();
        grant(&mut records, &entries[0], |_| true);
        let legacy = json!({ "uuid": uuid_string(1), "speciesRecords": records }).to_string();
        let mut old = Compound::new();
        old.insert("pokedex".into(), Tag::String(legacy.as_str().into()));
        assert_eq!(decode_records(&old), records);

        for e in entries {
            grant(&mut records, e, |_| true);
        }
        let saved = encode_records(1, &records);
        assert!(matches!(saved.get(&"pokedex".into()), Some(Tag::ByteArray(b)) if b.len() > u16::MAX as usize));
        assert_eq!(decode_records(&saved), records);
    }

    #[test]
    fn data_and_records() {
        let vulpix = &data().species["vulpix"];
        assert_eq!(vulpix.form(&["alolan".into()]).name, "Alola");
        assert_eq!(vulpix.form(&[]).name, "Normal");
        assert!(dex("national").unwrap().len() > 1000);
        let mut r = Map::new();
        let mut p = Pokemon::new("vulpix", 5).unwrap();
        p.shiny = false;
        p.gender = "F".into();
        p.aspects = vec!["alolan".into()];
        assert!(record(&mut r, &p, 1));
        assert!(!record(&mut r, &p, 1));
        assert_eq!(form_knowledge(&r, "vulpix", &["Alola"]), 1);
        assert!(record(&mut r, &p, 2));
        assert_eq!(r["cobblemon:vulpix"]["formRecords"]["alola"]["highest_level"], 5);
        let e = dex("national").unwrap().iter().find(|e| e.species == "vulpix").unwrap();
        assert_eq!(entry_knowledge(&r, e), 2);
        grant(&mut r, e, |d| d == "Normal");
        assert_eq!(form_knowledge(&r, "vulpix", &["Normal"]), 2);
    }
}
