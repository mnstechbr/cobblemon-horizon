//! Fossil resurrection (Cobblemon's FossilMultiblockStructure, FossilMultiblockBuilder, Fossils, NaturalMaterials):
//! a Monitor on a Fossil Analyzer next to a Restoration Tank forms a machine. Fossils go into the analyzer, natural
//! materials fill the tank, and after 12 minutes the Pokémon is taken out with a Poké Ball, or let out by redstone.
//!
//! The machine's state lives here, keyed by level and analyzer position, and is ticked from `tick`. It is kept in the
//! analyzer's and the tank's block entities too (one JSON string under [`KEY`]): the analyzer's copy brings it back
//! after a restart (`block::Machine::block_entity_on_load`), and clients draw both from it (`block.rs`).
pub mod block;
pub(crate) mod monitor;
mod data;

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, OnceLock};

use mod_api::{
    BlockUpdateFlags, Compound, Hand, Identifier, InteractionResult, ItemStack, LevelRef, PlayerRef, ServerHost,
    SoundSource, SpawnReason, Tag, Text,
};
use serde_json::{json, Value};

use crate::party::{self, Pokemon};

pub(crate) const ANALYZER: &str = "cobblemon:fossil_analyzer";
pub(crate) const MONITOR: &str = "cobblemon:monitor";
pub(crate) const TANK: &str = "cobblemon:restoration_tank";
/// The block entity compound key holding the machine as JSON.
pub(crate) const KEY: &str = "cobblemon:fossil";

const TICKS_PER_MINUTE: i32 = 1200;
pub const MATERIAL_TO_START: i32 = 128;
const TIME_TO_TAKE: i32 = TICKS_PER_MINUTE * 12;
const TIME_PER_STAGE: i32 = TIME_TO_TAKE / 8;
const PROTECTION_TIME: i32 = TICKS_PER_MINUTE * 5;
/// CobblemonConfig maxInsertedFossilItems and fossilMachineShinyChance.
#[allow(non_snake_case)]
fn MAX_INSERTED_FOSSIL_ITEMS() -> usize {
    let c = crate::config::get();
    c.maxInsertedFossilItems.max(0) as usize
}
#[allow(non_snake_case)]
fn SHINY_CHANCE() -> u32 {
    let c = crate::config::get();
    c.fossilMachineShinyChance.max(1) as u32
}
/// RestorationTankBlock.neighborChanged schedules its tick 4 ticks after the signal rises.
const TRIGGER_DELAY: u32 = 4;

const SND_ACTIVATE: &str = "cobblemon:block.fossil_machine.activate";
const SND_ASSEMBLE: &str = "cobblemon:block.fossil_machine.assemble";
const SND_DNA_FULL: &str = "cobblemon:block.fossil_machine.dna_full";
const SND_FINISHED: &str = "cobblemon:block.fossil_machine.finished";
const SND_INSERT_DNA: &str = "cobblemon:block.fossil_machine.insert_dna";
const SND_INSERT_DNA_SMALL: &str = "cobblemon:block.fossil_machine.insert_dna_small";
const SND_INSERT_FOSSIL: &str = "cobblemon:block.fossil_machine.insert_fossil";
const SND_RETRIEVE_FOSSIL: &str = "cobblemon:block.fossil_machine.retrieve_fossil";
const SND_RETRIEVE_POKEMON: &str = "cobblemon:block.fossil_machine.retrieve_pokemon";
const SND_UNPROTECTED: &str = "cobblemon:block.fossil_machine.unprotected";

// ---------------------------------------------------------------- data (Fossils, NaturalMaterials)

#[derive(Clone)]
pub struct Fossil {
    pub id: String,
    pub result: String,
    pub fossils: Vec<String>,
}

#[derive(Clone)]
pub struct Material {
    pub content: i32,
    pub item: Option<String>,
    pub tag: Option<String>,
    pub return_item: Option<String>,
}

type Data = (Vec<Fossil>, Vec<Material>);

/// The datapack's data/*/fossils and data/*/natural_materials as last loaded by [`Listener`], else the
/// converter's copy of Cobblemon's (before the first reload). A reload leaks the old set: it is small and rare,
/// and the machine hands out `&'static` entries.
static LOADED: std::sync::RwLock<Option<&'static Data>> = std::sync::RwLock::new(None);

fn data() -> &'static Data {
    if let Some(d) = *LOADED.read().unwrap_or_else(|e| e.into_inner()) {
        return d;
    }
    builtin()
}

fn builtin() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let v: Value = serde_json::from_str(data::DATA).expect("fossil data");
        let fossils = v["fossils"].as_object().map(|o| o.iter().map(|(id, f)| fossil(id, f)).collect());
        let materials = v["materials"].as_array().map(|a| a.iter().map(material).collect());
        (fossils.unwrap_or_default(), materials.unwrap_or_default())
    })
}

fn fossil(id: &str, f: &Value) -> Fossil {
    let fossils = f["fossils"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect());
    Fossil { id: id.into(), result: f["result"].as_str().unwrap_or("").into(), fossils: fossils.unwrap_or_default() }
}

/// One NaturalMaterial entry; a tag is kept without its `#`.
fn material(m: &Value) -> Material {
    let s = |k: &str| m[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    Material { content: m["content"].as_i64().unwrap_or(0) as i32, item: s("item"), tag: s("tag").map(|t| t.trim_start_matches('#').into()), return_item: s("returnItem") }
}

/// Fossils and NaturalMaterials as JsonDataRegistry reloads: `fossils` holds one fossil per file, `natural_materials`
/// arrays of entries, read in id order (the converter's order).
pub struct Listener(pub bool);

impl mod_api::ServerReloadListener for Listener {
    fn prepare(&self, cx: &mod_api::ServerReloadContext) -> Result<Box<dyn mod_api::ReloadApply>, mod_api::ReloadResourceError> {
        let mut ids: Vec<_> = cx.list().cloned().collect();
        ids.sort_by_key(|id| id.to_string());
        let json = |id| cx.read(id).and_then(|b| serde_json::from_slice::<Value>(b).ok());
        let fossils = self.0;
        let (mut fs, mut ms) = (Vec::new(), Vec::new());
        for id in &ids {
            match json(id) {
                Some(v) if fossils => fs.push(fossil(&id.to_string(), &v)),
                Some(Value::Array(a)) => ms.extend(a.iter().map(material)),
                _ => eprintln!("[cobblemon] skipped fossil data {id}"),
            }
        }
        Ok(<dyn mod_api::ReloadApply>::new(move || {
            let mut l = LOADED.write().unwrap_or_else(|e| e.into_inner());
            let old = l.unwrap_or_else(builtin);
            let (fs, ms) = if fossils { (fs, old.1.iter().map(Material::clone).collect()) } else { (old.0.iter().map(Fossil::clone).collect(), ms) };
            *l = Some(Box::leak(Box::new((fs, ms))));
        }))
    }
}

pub fn fossils() -> &'static [Fossil] {
    &data().0
}

/// Fossils.getFossilByItemStacks / Fossil.matchesIngredients: as many ingredients as the fossil has, each found.
pub fn fossil_for(items: &[String]) -> Option<&'static Fossil> {
    fossils().iter().find(|f| f.fossils.len() == items.len() && f.fossils.iter().all(|i| items.contains(i)))
}

pub fn by_id(id: &str) -> Option<&'static Fossil> {
    fossils().iter().find(|f| f.id == id)
}

/// Fossils.isFossilIngredient.
pub fn is_ingredient(item: &str) -> bool {
    fossils().iter().any(|f| f.fossils.iter().any(|i| i == item))
}

/// NaturalMaterials: the last entry naming the item, else the first whose tag holds it.
fn natural(host: &dyn ServerHost, stack: &ItemStack) -> Option<&'static Material> {
    let id = stack.item().id(host);
    if let Some(m) = data().1.iter().rev().find(|m| m.item.as_deref() == Some(id.as_str())) {
        return Some(m);
    }
    let tags = host.tags();
    data().1.iter().find(|m| {
        let Some(tag) = m.tag.as_deref().and_then(|t| Identifier::parse(t).ok()).and_then(|t| tags.key(&t)) else { return false };
        tags.is_in_tag(stack.item(), tag) == Some(true)
    })
}

// ---------------------------------------------------------------- the machine

/// A sound at a component, a state change or a block entity write, done by `apply` after the logic has run.
#[derive(Clone, Debug, PartialEq)]
enum Fx {
    Sound(&'static str, [i32; 3]),
    /// updateOnStatus: the analyzer's and the tank top's `on` follow whether it runs.
    On(bool),
    /// The monitor's `screen`.
    Screen(&'static str),
    /// syncToClient + markDirty: the block entities get the new state.
    Save,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Structure {
    pub monitor: [i32; 3],
    pub analyzer: [i32; 3],
    pub tank: [i32; 3],
    pub organic: i32,
    pub has_created: bool,
    pub time_remaining: i32,
    pub fossil: Option<String>,
    pub inventory: Vec<String>,
    /// The way from the tank to the analyzer (tankConnectorDirection).
    pub connector: Option<String>,
    last_interaction: i64,
    machine_start: i64,
    protection: i32,
    owner: Option<u128>,
    fx: Vec<Fx>,
}

fn pos_json(p: [i32; 3]) -> Value {
    json!(p)
}

fn json_pos(v: &Value) -> Option<[i32; 3]> {
    let a = v.as_array()?;
    Some([a.first()?.as_i64()? as i32, a.get(1)?.as_i64()? as i32, a.get(2)?.as_i64()? as i32])
}

impl Structure {
    fn new(monitor: [i32; 3], analyzer: [i32; 3], tank: [i32; 3]) -> Structure {
        Structure { monitor, analyzer, tank, time_remaining: -1, protection: -1, ..Default::default() }
    }

    pub fn tank_top(&self) -> [i32; 3] {
        [self.tank[0], self.tank[1] + 1, self.tank[2]]
    }

    pub fn contains(&self, p: [i32; 3]) -> bool {
        p == self.monitor || p == self.analyzer || p == self.tank || p == self.tank_top()
    }

    pub fn is_running(&self) -> bool {
        self.time_remaining > 0
    }

    /// The tank's fill stage, 0 to 8 (fillLevel).
    pub fn fill_level(&self) -> i32 {
        self.organic * 8 / MATERIAL_TO_START
    }

    /// writeToNbt, with DataKeys' names.
    pub fn to_json(&self) -> Value {
        json!({
            "MonitorPos": pos_json(self.monitor), "AnalyzerPos": pos_json(self.analyzer), "TankBasePos": pos_json(self.tank),
            "TimeLeft": self.time_remaining, "ProtectedTimeLeft": self.protection,
            "FossilOwner": self.owner.map(|o| format!("{o:032x}")), "OrganicContent": self.organic,
            "InsertedFossilStacks": self.inventory, "ConnectorDirection": self.connector,
            "InsertedFossil": self.fossil, "HasCreatedPokemon": self.has_created,
        })
    }

    /// fromNbt.
    pub fn from_json(v: &Value) -> Option<Structure> {
        let mut s = Structure::new(json_pos(&v["MonitorPos"])?, json_pos(&v["AnalyzerPos"])?, json_pos(&v["TankBasePos"])?);
        let int = |k: &str, d: i64| v[k].as_i64().unwrap_or(d) as i32;
        s.time_remaining = int("TimeLeft", 0);
        s.protection = int("ProtectedTimeLeft", -1);
        s.owner = v["FossilOwner"].as_str().and_then(|o| u128::from_str_radix(o, 16).ok());
        s.organic = int("OrganicContent", 0);
        s.inventory = v["InsertedFossilStacks"].as_array().map(|a| a.iter().filter_map(|i| i.as_str().map(String::from)).collect()).unwrap_or_default();
        s.connector = v["ConnectorDirection"].as_str().map(String::from);
        s.fossil = v["InsertedFossil"].as_str().filter(|id| by_id(id).is_some()).map(String::from);
        s.has_created = v["HasCreatedPokemon"].as_bool().unwrap_or(false);
        Some(s)
    }

    fn update_progress(&mut self) {
        let screen = if self.protection > 0 {
            "green_progress_9"
        } else if self.time_remaining <= 0 {
            "off"
        } else {
            progress_screen((TIME_TO_TAKE - self.time_remaining) / TIME_PER_STAGE)
        };
        self.fx.push(Fx::Screen(screen));
    }

    fn update_on_status(&mut self) {
        self.fx.push(Fx::On(self.time_remaining >= 0));
    }

    /// updateFossilType.
    fn update_fossil_type(&mut self) {
        self.fossil = if self.inventory.is_empty() { None } else { fossil_for(&self.inventory).map(|f| f.id.clone()) };
    }

    fn start(&mut self, game_time: i64) {
        self.time_remaining = TIME_TO_TAKE;
        self.machine_start = game_time;
        self.fx.push(Fx::Sound(SND_ACTIVATE, self.tank));
        self.update_on_status();
        self.update_progress();
        self.fx.push(Fx::Save);
    }

    /// stopMachine.
    fn stop(&mut self) {
        self.time_remaining = -1;
        self.organic = 0;
        self.inventory.clear();
        self.update_on_status();
        self.update_progress();
        self.fx.push(Fx::Save);
    }

    /// The structure's tick.
    fn tick(&mut self, game_time: i64) {
        if self.protection > 0 {
            self.protection -= 1;
        }
        if self.protection == 0 {
            self.protection = -1;
            self.owner = None;
            self.update_progress();
            self.fx.push(Fx::Save);
            self.fx.push(Fx::Sound(SND_UNPROTECTED, self.tank));
        }
        if self.has_created {
            return;
        }
        if self.time_remaining == -1 && self.organic >= MATERIAL_TO_START && self.fossil.is_some() {
            return self.start(game_time);
        }
        if self.time_remaining >= 0 {
            self.time_remaining -= 1;
        }
        if self.time_remaining % TIME_PER_STAGE == 0 {
            self.update_progress();
            self.fx.push(Fx::Save);
        }
        if self.time_remaining == 0 {
            self.fx.push(Fx::Sound(SND_FINISHED, self.tank));
            self.inventory.clear();
            self.has_created = true;
            if self.owner.is_some() {
                self.protection = PROTECTION_TIME;
            }
            self.stop();
        }
    }

    /// insertOrganicMaterial for `content` of nature (one item); false when it was not taken.
    fn insert_organic(&mut self, content: i32, game_time: i64) -> bool {
        if self.time_remaining > 0 || self.organic >= MATERIAL_TO_START || (content <= 0 && self.organic == 0) {
            return false;
        }
        self.organic = (self.organic + content).clamp(0, MATERIAL_TO_START);
        let sound = if self.organic >= MATERIAL_TO_START {
            SND_DNA_FULL
        } else if game_time - self.last_interaction < 10 {
            SND_INSERT_DNA_SMALL
        } else {
            SND_INSERT_DNA
        };
        self.fx.push(Fx::Sound(sound, self.tank));
        self.fx.push(Fx::Save);
        true
    }

    /// The Pokémon taken out (by ball, redstone or breaking): back to an empty machine.
    fn taken(&mut self) {
        self.has_created = false;
        self.owner = None;
        self.protection = -1;
        self.update_fossil_type();
        self.fx.push(Fx::Save);
    }
}

/// getProgressScreen.
fn progress_screen(progress: i32) -> &'static str {
    const BLUE: [&str; 9] = [
        "blue_progress_1", "blue_progress_2", "blue_progress_3", "blue_progress_4", "blue_progress_5",
        "blue_progress_6", "blue_progress_7", "blue_progress_8", "blue_progress_9",
    ];
    usize::try_from(progress).ok().and_then(|p| BLUE.get(p)).copied().unwrap_or("off")
}

// ---------------------------------------------------------------- world

type Key = (String, [i32; 3]);

/// Machines by (level, analyzer position).
static MACHINES: LazyLock<Mutex<HashMap<Key, Structure>>> = LazyLock::new(Default::default);
/// RestorationTankBlock.TRIGGERED, and its scheduled ticks still to come.
static TRIGGERED: LazyLock<Mutex<HashSet<Key>>> = LazyLock::new(Default::default);
static PENDING: Mutex<Vec<(String, [i32; 3], u32)>> = Mutex::new(vec![]);

fn dim_of(host: &dyn ServerHost, level: LevelRef) -> Option<String> {
    level.dimension().id(host)
}

/// The analyzer position of the machine `pos` is part of.
pub(crate) fn machine_at(dim: &str, pos: [i32; 3]) -> Option<[i32; 3]> {
    MACHINES.lock().ok()?.iter().find(|((d, _), s)| d == dim && s.contains(pos)).map(|((_, a), _)| *a)
}

/// Reads a machine without taking it out (for comparators).
pub(crate) fn peek<R>(dim: &str, pos: [i32; 3], f: impl FnOnce(&Structure) -> R) -> Option<R> {
    let m = MACHINES.lock().ok()?;
    m.iter().find(|((d, _), s)| d == dim && s.contains(pos)).map(|(_, s)| f(s))
}

/// Takes a machine out while the host works on it: hooks the work fires never wait on the map.
fn take(dim: &str, analyzer: [i32; 3]) -> Option<Structure> {
    MACHINES.lock().ok()?.remove(&(dim.to_owned(), analyzer))
}

fn put(dim: &str, s: Structure) {
    if let Ok(mut m) = MACHINES.lock() {
        m.insert((dim.to_owned(), s.analyzer), s);
    }
}

/// A block entity's copy of a machine came back with its chunk; the map's own copy wins while the server runs.
pub(crate) fn loaded(dim: String, pos: [i32; 3], v: &Value) {
    let Some(s) = Structure::from_json(v).filter(|s| s.analyzer == pos) else { return };
    if let Ok(mut m) = MACHINES.lock() {
        m.entry((dim, pos)).or_insert(s);
    }
}

fn block_id(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> Option<String> {
    level.block(host, p).map(|b| b.id(host))
}

fn set_property(host: &mut dyn ServerHost, level: LevelRef, p: [i32; 3], block: &str, name: &str, value: &str) {
    let Some(state) = level.block_state(&*host, p) else { return };
    let Some(s) = host.block_state_string(state) else { return };
    let Some(cur) = level.block_property(&*host, p, name) else { return };
    if !s.starts_with(block) || cur == value {
        return;
    }
    let new = s.replacen(&format!("[{name}={cur}"), &format!("[{name}={value}"), 1).replacen(&format!(",{name}={cur}"), &format!(",{name}={value}"), 1);
    if let Some(new) = host.block_state_id(&new) {
        let _ = level.set_block(host, p, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

fn center(p: [i32; 3]) -> [f64; 3] {
    [p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5]
}

/// The machine as its block entities keep it, or nothing for a block no longer in one.
fn write_entity(host: &mut dyn ServerHost, level: LevelRef, p: [i32; 3], s: Option<&Structure>) {
    let Some(be) = host.block_entity(level, p) else { return };
    // An empty string rather than no key: a client merges the update into its copy, so a missing key would leave
    // the old machine drawn there.
    let text = s.map(|s| s.to_json().to_string()).unwrap_or_default();
    let mut c = Compound::new();
    c.insert(KEY.into(), Tag::String(text.as_str().into()));
    if let Err(e) = be.replace_data(host, c) {
        eprintln!("[cobblemon] fossil machine at {p:?} not saved: {e:?}");
    }
}

/// Does what the logic asked for.
fn apply(host: &mut dyn ServerHost, level: LevelRef, s: &mut Structure) {
    for fx in std::mem::take(&mut s.fx) {
        match fx {
            Fx::Sound(id, at) => _ = level.play_sound(host, id, center(at), SoundSource::Blocks, 1.0, 1.0),
            Fx::On(on) => {
                let v = if on { "true" } else { "false" };
                set_property(host, level, s.analyzer, ANALYZER, "on", v);
                set_property(host, level, s.tank_top(), TANK, "on", v);
            }
            Fx::Screen(screen) => set_property(host, level, s.monitor, MONITOR, "screen", screen),
            Fx::Save => {
                write_entity(host, level, s.analyzer, Some(s));
                write_entity(host, level, s.tank, Some(s));
            }
        }
    }
}

// ---------------------------------------------------------------- forming (FossilMultiblockBuilder)

const SIDES: [(&str, [i32; 3]); 4] = [("north", [0, 0, -1]), ("east", [1, 0, 0]), ("south", [0, 0, 1]), ("west", [-1, 0, 0])];

fn add(p: [i32; 3], d: [i32; 3]) -> [i32; 3] {
    [p[0] + d[0], p[1] + d[1], p[2] + d[2]]
}

/// The builder's bounding box around `c`: a 3x3x1 and a 1x3x3 slab crossing at it.
fn builder_box(c: [i32; 3]) -> Vec<[i32; 3]> {
    let mut out = vec![];
    for dy in -1..=1 {
        for dx in -1..=1 {
            out.push([c[0] + dx, c[1] + dy, c[2]]);
        }
        for dz in [-1, 1] {
            out.push([c[0], c[1] + dy, c[2] + dz]);
        }
    }
    out
}

/// MultiblockStructureBuilder.validate then form, for a block placed at `c`. `is` tells a free (unformed) block of
/// a kind at a position: "monitor", "analyzer" or "tank" (a tank's bottom half). Gives (monitor, analyzer, tank).
fn find(c: [i32; 3], is: impl Fn(&str, [i32; 3]) -> bool) -> Option<([i32; 3], [i32; 3], [i32; 3])> {
    let bx = builder_box(c);
    // conditions: some analyzer with a monitor above, some analyzer with a tank beside.
    let analyzers: Vec<[i32; 3]> = bx.iter().copied().filter(|p| is("analyzer", *p)).collect();
    if !analyzers.iter().any(|a| is("monitor", add(*a, [0, 1, 0]))) {
        return None;
    }
    if !analyzers.iter().any(|a| SIDES.iter().any(|(_, d)| is("tank", add(*a, *d)))) {
        return None;
    }
    // form: the first monitor with an analyzer below and a tank beside that.
    bx.iter().copied().filter(|p| is("monitor", *p)).find_map(|m| {
        let a = add(m, [0, -1, 0]);
        if !is("analyzer", a) {
            return None;
        }
        SIDES.iter().map(|(_, d)| add(a, *d)).find(|t| is("tank", *t)).map(|t| (m, a, t))
    })
}

/// A machine block was placed at `c`: form a machine if it completes one.
pub(crate) fn validate(host: &mut dyn ServerHost, level: LevelRef, c: [i32; 3]) {
    let Some(dim) = dim_of(&*host, level) else { return };
    let found = {
        let host = &*host;
        find(c, |kind, p| {
            if machine_at(&dim, p).is_some() {
                return false;
            }
            match kind {
                "monitor" => block_id(host, level, p).as_deref() == Some(MONITOR),
                "analyzer" => block_id(host, level, p).as_deref() == Some(ANALYZER),
                _ => block_id(host, level, p).as_deref() == Some(TANK) && level.block_property(host, p, "part").as_deref() == Some("bottom"),
            }
        })
    };
    let Some((monitor, analyzer, tank)) = found else { return };
    monitor::drop_disk(host, level, monitor);
    set_property(host, level, monitor, MONITOR, "screen", "off");
    let mut s = Structure::new(monitor, analyzer, tank);
    s.connector = SIDES.iter().find(|(_, d)| add(tank, *d) == analyzer).map(|(n, _)| (*n).to_owned());
    s.fx.push(Fx::Save);
    s.fx.push(Fx::Sound(SND_ASSEMBLE, c));
    apply(host, level, &mut s);
    put(&dim, s);
}

// ---------------------------------------------------------------- Pokémon

/// resultingFossil.result.create() with the machine's shiny and alpha rolls (rollShiny, rollAlpha).
fn create(s: &Structure) -> Option<Pokemon> {
    let f = by_id(s.fossil.as_deref()?)?;
    let mut p = party::parse_properties(&f.result)?;
    if !p.shiny && party::rand(SHINY_CHANCE()) == 0 {
        p.shiny = true;
    }
    if !p.is_alpha && party::rand(crate::config::get().fossilMachineAlphaChance.max(1) as u32) == 0 {
        p.set_alpha(true);
        crate::ai::moveset::initialize_default(&mut p);
    }
    party::marks::on_fossil_revived(&mut p, false); // released wild: potentials only, rolled if caught later
    Some(p)
}

fn passable(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> bool {
    level.block_state(host, p).and_then(|st| level.block_shape(host, st, p, mod_api::BlockShapeKind::Collision)).is_some_and(|b| b.is_empty())
}

/// makeSuitableY, on whole blocks: up out of a wall onto the floor above, or down onto the floor below.
/// shortcut: engine-blocked: the Pokémon is taken as one block in size and water is no floor for swimmers; use its hitbox when
/// entity dimensions reach the port.
fn suitable_y(host: &dyn ServerHost, level: LevelRef, p: [i32; 3]) -> Option<[i32; 3]> {
    if !passable(host, level, p) {
        (1..=15).map(|i| add(p, [0, i, 0])).find(|q| passable(host, level, *q) && !passable(host, level, add(*q, [0, -1, 0])))
    } else {
        (1..=15).find(|i| !passable(host, level, add(p, [0, -i, 0]))).map(|i| add(p, [0, 1 - i, 0]))
    }
}

/// spawn: a wild Pokémon behind the machine, `dir` being the way out.
fn spawn(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], dir: [i32; 3], p: &Pokemon) -> bool {
    // ceil(width / 2) + 1 with a one-block width.
    let ideal = add(pos, [dir[0] * 2, dir[1] * 2, dir[2] * 2]);
    for i in 0..6 {
        let n = i + 1;
        let Some(at) = suitable_y(&*host, level, add(ideal, [dir[0] * n, dir[1] * n, dir[2] * n])) else { continue };
        let where_ = [at[0] as f64 + 0.5, at[1] as f64, at[2] as f64 + 0.5];
        return match level.spawn_mob(host, &format!("cobblemon:{}", p.species), where_, SpawnReason::Triggered) {
            Some(e) => {
                party::entity_save(host, e.id(), p);
                true
            }
            None => {
                eprintln!("[cobblemon] Couldn't spawn resurrected Pokémon for some reason");
                false
            }
        };
    }
    false
}

fn facing_out(host: &dyn ServerHost, level: LevelRef, tank: [i32; 3]) -> [i32; 3] {
    let facing = level.block_property(host, tank, "facing");
    // HorizontalDirectionalBlock.FACING.opposite
    match facing.as_deref() {
        Some("north") => [0, 0, 1],
        Some("south") => [0, 0, -1],
        Some("east") => [-1, 0, 0],
        Some("west") => [1, 0, 0],
        _ => [0, 1, 0],
    }
}

// ---------------------------------------------------------------- interaction (useWithoutItem)

fn hand(host: &dyn ServerHost, player: PlayerRef) -> Option<ItemStack> {
    host.living(player.entity())?.hand_item(host, Hand::Main)
}

fn set_hand(host: &mut dyn ServerHost, player: PlayerRef, stack: Option<ItemStack>) {
    if let Some(l) = host.living(player.entity()) {
        let _ = l.set_hand_item(host, Hand::Main, stack);
    }
}

/// stack.consume(1, player).
fn consume(host: &mut dyn ServerHost, player: PlayerRef, stack: ItemStack) {
    if player.has_infinite_materials(&*host) != Some(true) {
        set_hand(host, player, stack.shrink(1));
    }
}

fn stack_of(host: &dyn ServerHost, id: &str) -> Option<ItemStack> {
    Some(ItemStack::of(host.item_key(&Identifier::parse(id).ok()?)?))
}

/// A right click on the analyzer or the tank of a machine; None when `pos` is in none.
pub(crate) fn use_on(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], player: u128) -> Option<InteractionResult> {
    let dim = dim_of(&*host, level)?;
    let analyzer = machine_at(&dim, pos)?;
    let mut s = take(&dim, analyzer)?;
    let r = use_structure(host, level, &mut s, player);
    apply(host, level, &mut s);
    put(&dim, s);
    Some(r)
}

fn use_structure(host: &mut dyn ServerHost, level: LevelRef, s: &mut Structure, player: u128) -> InteractionResult {
    let Some(p) = host.player(player) else { return InteractionResult::Pass };
    let stack = hand(&*host, p);
    let id = stack.as_ref().map(|st| st.item().id(&*host)).unwrap_or_default();
    let game_time = level.game_time(&*host).unwrap_or(0);

    if crate::ball::BALLS.iter().any(|b| id.strip_prefix("cobblemon:") == Some(*b)) && s.has_created {
        if let Some(owner) = s.owner.filter(|o| *o != player) {
            let name = host.player(owner).and_then(|o| o.name(&*host)).unwrap_or_else(|| "UNKNOWN_USER".into());
            let _ = p.action_bar(host, Text::translate("cobblemon.fossilmachine.protected", vec![Text::literal(name)]));
            return InteractionResult::Fail;
        }
        if let Some(st) = stack {
            consume(host, p, st);
        }
        if let Some(mut mon) = create(s) {
            mon.caught_ball = id.to_string();
            party::marks::on_fossil_revived(&mut mon, true);
            p.play_sound(host, SND_RETRIEVE_POKEMON, SoundSource::Players, 1.0, 1.0);
            crate::advancements::on_pokemon(host, player, "cobblemon:resurrect_pokemon", &mon);
            crate::pc::give(host, player, mon);
        }
        s.fx.push(Fx::Screen("off"));
        s.taken();
        return InteractionResult::Success;
    }

    let Some(stack) = stack else {
        // Reclaim the last fossil with an empty hand.
        if !s.is_running() && !s.has_created {
            let Some(last) = s.inventory.pop() else { return InteractionResult::Consume };
            let st = stack_of(&*host, &last);
            set_hand(host, p, st);
            s.fx.push(Fx::Sound(SND_RETRIEVE_FOSSIL, s.analyzer));
            s.update_fossil_type();
            s.fx.push(Fx::Save);
        }
        return InteractionResult::Consume;
    };

    if is_ingredient(&id) {
        if !s.is_running() && !s.has_created {
            if s.inventory.len() > MAX_INSERTED_FOSSIL_ITEMS() {
                return InteractionResult::Fail;
            }
            consume(host, p, stack);
            s.owner = Some(player);
            s.inventory.push(id);
            s.update_fossil_type();
            s.fx.push(Fx::Sound(SND_INSERT_FOSSIL, s.analyzer));
            s.fx.push(Fx::Save);
        }
        return InteractionResult::Success;
    }

    if let Some(m) = natural(&*host, &stack) {
        if !s.is_running() && !s.has_created && s.organic < MATERIAL_TO_START && s.insert_organic(m.content, game_time) {
            s.last_interaction = game_time;
            if p.has_infinite_materials(&*host) != Some(true) {
                set_hand(host, p, stack.shrink(1));
                if let Some(ret) = m.return_item.as_deref().and_then(|r| stack_of(&*host, r)) {
                    // giveOrDropItemStack
                    if p.give_stack(host, ret.clone()).is_err() {
                        if let Some(at) = p.entity().position(&*host) {
                            let _ = level.spawn_item(host, at[0], at[1], at[2], ret, 0);
                        }
                    }
                }
            }
        }
        return InteractionResult::Success;
    }
    // The FOSSILS tag check that follows in Cobblemon is the client's stand-in for isFossilIngredient: the tag holds
    // exactly the fossil ingredients (tools/gen_fossils.py checks), which were handled above.
    InteractionResult::Pass
}

// ---------------------------------------------------------------- redstone (RestorationTankBlock.neighborChanged)

/// The tank at `pos` sees a signal (`powered`); a rising one lets the Pokémon out 4 ticks later.
pub(crate) fn tank_signal(dim: &str, pos: [i32; 3], powered: bool) {
    let Ok(mut t) = TRIGGERED.lock() else { return };
    let key = (dim.to_owned(), pos);
    if powered && t.insert(key.clone()) {
        if let Ok(mut p) = PENDING.lock() {
            p.push((dim.to_owned(), pos, TRIGGER_DELAY));
        }
    } else if !powered {
        t.remove(&key);
    }
}

/// onTriggerEvent: a finished, unprotected machine lets its Pokémon out behind the tank.
fn trigger(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) {
    let Some(level) = host.level(dim) else { return };
    let Some(analyzer) = machine_at(dim, pos) else { return };
    let Some(mut s) = take(dim, analyzer) else { return };
    if s.protection <= 0 && s.has_created {
        if let Some(mon) = create(&s) {
            let dir = facing_out(&*host, level, pos);
            if spawn(host, level, pos, dir, &mon) {
                s.fx.push(Fx::Sound(SND_RETRIEVE_POKEMON, s.tank));
                s.taken();
            }
        }
    }
    apply(host, level, &mut s);
    put(dim, s);
}

// ---------------------------------------------------------------- breaking (playerWillDestroy)

/// A block of the machine is gone (found at `pos`): drop the fossils, let a finished Pokémon out, switch off.
fn destroyed(host: &mut dyn ServerHost, level: LevelRef, mut s: Structure, pos: [i32; 3]) {
    let tank_there = block_id(&*host, level, s.tank).as_deref() == Some(TANK);
    let dir = if tank_there { facing_out(&*host, level, s.tank) } else { [0, 1, 0] };
    let wild = if s.has_created { create(&s) } else { None };
    if s.time_remaining == -1 || s.time_remaining >= 20 {
        for id in s.inventory.clone() {
            if let Some(st) = stack_of(&*host, &id) {
                let _ = level.spawn_item(host, pos[0] as f64, pos[1] as f64, pos[2] as f64, st, 10);
            }
        }
    }
    if let Some(mon) = wild {
        spawn(host, level, pos, dir, &mon);
    }
    s.protection = -1;
    s.update_fossil_type();
    s.stop();
    s.fx.retain(|f| *f != Fx::Save);
    apply(host, level, &mut s);
    for p in [s.analyzer, s.tank] {
        write_entity(host, level, p, None);
    }
}

// ---------------------------------------------------------------- ticking

/// Every machine in a loaded place ticks; one missing a block is broken up. Then the tanks' redstone ticks.
pub fn tick(host: &mut dyn ServerHost) {
    monitor::tick(host);
    let keys: Vec<Key> = MACHINES.lock().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    for (dim, analyzer) in keys {
        let Some(level) = host.level(&dim) else { continue };
        let Some(s) = take(&dim, analyzer) else { continue };
        let parts = [(s.analyzer, ANALYZER), (s.monitor, MONITOR), (s.tank, TANK), (s.tank_top(), TANK)];
        if !parts.iter().all(|(p, _)| level.is_loaded(&*host, *p)) {
            put(&dim, s);
            continue;
        }
        let broken = parts.iter().find(|(p, b)| block_id(&*host, level, *p).as_deref() != Some(*b)).map(|(p, _)| *p).or_else(|| {
            (level.block_property(&*host, s.tank, "part").as_deref() != Some("bottom")).then_some(s.tank)
        });
        if let Some(pos) = broken {
            destroyed(host, level, s, pos);
            continue;
        }
        let mut s = s;
        s.tick(level.game_time(&*host).unwrap_or(0));
        apply(host, level, &mut s);
        put(&dim, s);
    }
    let due: Vec<(String, [i32; 3])> = {
        let Ok(mut p) = PENDING.lock() else { return };
        p.iter_mut().for_each(|e| e.2 = e.2.saturating_sub(1));
        let due = p.iter().filter(|e| e.2 == 0).map(|e| (e.0.clone(), e.1)).collect();
        p.retain(|e| e.2 > 0);
        due
    };
    for (dim, pos) in due {
        trigger(host, &dim, pos);
    }
}

/// The server stops: write every machine back to its block entities and forget them (another world may open).
pub fn stop(host: &mut dyn ServerHost) {
    let all: Vec<(Key, Structure)> = MACHINES.lock().map(|mut m| m.drain().collect()).unwrap_or_default();
    for ((dim, _), s) in all {
        if let Some(level) = host.level(&dim) {
            write_entity(host, level, s.analyzer, Some(&s));
            write_entity(host, level, s.tank, Some(&s));
        }
    }
    if let Ok(mut t) = TRIGGERED.lock() {
        t.clear();
    }
    if let Ok(mut p) = PENDING.lock() {
        p.clear();
    }
}

/// getAnalogOutputSignal of the monitor and the tank.
pub(crate) fn analog(dim: &str, pos: [i32; 3]) -> i32 {
    peek(dim, pos, |s| {
        if pos == s.monitor {
            if s.has_created {
                15
            } else if !s.is_running() {
                0
            } else {
                (15 - s.time_remaining * 15 / TIME_TO_TAKE).max(1)
            }
        } else if pos == s.tank || pos == s.tank_top() {
            s.organic * 15 / MATERIAL_TO_START
        } else {
            0
        }
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_and_matching() {
        assert_eq!(fossils().len(), 15);
        assert_eq!(fossil_for(&["cobblemon:old_amber_fossil".into()]).map(|f| f.result.as_str()), Some("aerodactyl"));
        let two = ["cobblemon:fossilized_bird".to_string(), "cobblemon:fossilized_dino".into()];
        assert_eq!(fossil_for(&two).map(|f| f.result.as_str()), Some("arctozolt"));
        assert!(fossil_for(&two[..1]).is_none());
        assert!(is_ingredient("cobblemon:helix_fossil") && !is_ingredient("cobblemon:poke_ball"));
        let stew = data().1.iter().find(|m| m.item.as_deref() == Some("cobblemon:leek_and_potato_stew")).unwrap();
        assert_eq!((stew.content, stew.return_item.as_deref()), (4, Some("minecraft:bowl")));
        assert!(data().1.iter().any(|m| m.tag.as_deref() == Some("cobblemon:berries")));
        let m = material(&json!({"content": 8, "tag": "#c:seeds", "returnItem": ""}));
        assert_eq!((m.content, m.tag.as_deref(), m.item, m.return_item), (8, Some("c:seeds"), None, None));
    }

    #[test]
    fn forms_from_any_block() {
        // monitor on analyzer at (0,0,0), tank east of it.
        let at = |kind: &str, p: [i32; 3]| match kind {
            "monitor" => p == [0, 1, 0],
            "analyzer" => p == [0, 0, 0],
            _ => p == [1, 0, 0],
        };
        for c in [[0, 1, 0], [0, 0, 0], [1, 0, 0]] {
            assert_eq!(find(c, at), Some(([0, 1, 0], [0, 0, 0], [1, 0, 0])), "placed at {c:?}");
        }
        assert_eq!(find([0, 0, 0], |k, p| k != "tank" && at(k, p)), None);
    }

    #[test]
    fn runs_to_a_pokemon() {
        let mut s = Structure::new([0, 1, 0], [0, 0, 0], [1, 0, 0]);
        s.inventory.push("cobblemon:helix_fossil".into());
        s.update_fossil_type();
        s.owner = Some(7);
        assert_eq!(s.fossil.as_deref(), Some("cobblemon:omanyte"));
        assert!(s.insert_organic(100, 0));
        assert!(s.insert_organic(100, 5));
        assert_eq!(s.organic, MATERIAL_TO_START);
        assert!(s.fx.contains(&Fx::Sound(SND_DNA_FULL, s.tank)));
        assert!(!s.insert_organic(1, 50));
        s.fx.clear();
        s.tick(100);
        assert_eq!(s.time_remaining, TIME_TO_TAKE);
        assert!(s.fx.contains(&Fx::On(true)) && s.fx.contains(&Fx::Screen("blue_progress_1")));
        for _ in 0..TIME_PER_STAGE {
            s.tick(0);
        }
        assert!(s.fx.contains(&Fx::Screen("blue_progress_2")), "{:?}", s.fx);
        s.fx.clear();
        for _ in TIME_PER_STAGE..TIME_TO_TAKE {
            s.tick(0);
        }
        assert!(s.has_created && s.inventory.is_empty() && s.organic == 0 && s.time_remaining == -1);
        assert_eq!(s.protection, PROTECTION_TIME);
        assert!(s.fx.contains(&Fx::Screen("green_progress_9")) && s.fx.contains(&Fx::On(false)));
        assert_eq!(s.fossil.as_deref(), Some("cobblemon:omanyte"), "the fossil stays until the Pokémon is taken");
        for _ in 0..PROTECTION_TIME {
            s.tick(0);
        }
        assert_eq!((s.protection, s.owner), (-1, None));
        let back = Structure::from_json(&s.to_json()).unwrap();
        assert_eq!(back.to_json(), s.to_json());
        s.taken();
        assert!(!s.has_created && s.fossil.is_none());
    }

    #[test]
    fn screens() {
        assert_eq!(progress_screen(0), "blue_progress_1");
        assert_eq!(progress_screen(8), "blue_progress_9");
        assert_eq!(progress_screen(9), "off");
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("fossil::PENDING", PENDING.lock().map_or(0, |g| g.len())));
}
