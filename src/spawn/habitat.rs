//! The habitat block (block/habitat/HabitatBlock, HabitatBlockEntity) with its pools (api/habitats: HabitatPool,
//! HabitatSpawn, HabitatPools over the 51 data/cobblemon/habitat_pools files, tools/convert_habitats.py) and its two
//! spawning styles: NaturalHabitatSpawning (its spawns injected into the natural spawner within its range of
//! influence, optionally replacing the rest) and ActivatedHabitatSpawning (its own FixedAreaSpawner, triggered by
//! redstone or every tick, optionally cancelling natural spawning around it). The editor screens are in
//! habitat_client.rs: OpenHabitatBlockEditorPacket and SaveHabitatBlockSettingsPacket carry JSON here.
//!
//! The block entity keeps Cobblemon's NBT (DataKeys names); a live copy of each ticking block (its spawn details,
//! phase, redstone edge and spawned entities) is kept here, by dimension and position, for HabitatBlockDetector
//! (influence.rs) and the editor.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mod_api::{
    BlockDropsEvent, BlockEntityPart, BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockPart,
    BlockState, BlockUpdateFlags, Compound, Host, IPayloadContext, IPayloadHandler, Identifier, InteractionResult, ItemKey,
    ItemPart, ItemStack, LevelHost, LevelRef, OnBlockPlacedByEvent, PayloadBytes, PayloadHandleError, PayloadId, Registrar,
    ServerHost, StateForPlacementEvent, Tag, UseWithoutItemEvent,
};
use serde_json::{json, Value};

use super::{best_config, habitat_pools, Area, Spawner};
use crate::party::{self, rand};

pub(crate) const BLOCK: &str = "cobblemon:habitat_block";
/// S→C OpenHabitatBlockEditorPacket as JSON (see `open_payload`).
pub const OPEN: &str = "cobblemon:open_habitat_block_editor";
/// C→S SaveHabitatBlockSettingsPacket: `{"pos": [x, y, z], "settings": HabitatSettingsDTO}`.
pub const SAVE: &str = "cobblemon:save_habitat_block_settings";
/// Cobblemon.config.maxPokemonLevel.
pub(crate) const MAX_LEVEL: i32 = 100;
/// SpawnablePosition.spawnablePositionTypes' names.
pub(crate) const POSITION_TYPES: [&str; 6] = ["grounded", "seafloor", "lavafloor", "submerged", "surface", "fishing"];
/// BestSpawnerConfig.activatedHabitatBuckets.
/// HabitatPool.default().
pub(crate) const DEFAULT_POOL: &str = "cobblemon:custom__default_pool";
const DEFAULT_POOL_NAME: &str = "Custom";
const ACTIVATED: &str = "cobblemon:activated";
const NATURAL: &str = "cobblemon:natural";
/// ActivatedHabitatSpawning.activate: getNearestPlayer(64).
const CAUSE_RANGE: f64 = 64.0;
/// FixedAreaSpawner's maxPokemonPerChunk for a habitat.
const PER_CHUNK: f64 = 16.0;
/// Ticks a live entry outlasts its block entity's last tick (unloaded or broken).
const STALE: u64 = 40;
/// This port's own NBT: the block's dimension (set on placement) and a token telling the cached settings apart.
const DIM: &str = "dim";
const REV: &str = "horizon_rev";

// DataKeys.
const K_STYLE: &str = "SpawningStyle";
const K_MIMIC: &str = "MimicId";
const K_ORDER: &str = "PhaseOrder";
const K_LEVEL: &str = "LevelRange";
const K_MODIFIERS: &str = "Modifiers";
const K_POOL: &str = "PoolId";
const K_NAME: &str = "Name";
const K_SPAWNS: &str = "Spawns";
const K_SPECIES: &str = "Species";
const K_WEIGHT: &str = "Weight";
const K_POSITION: &str = "PositionType";
const K_TIMES: &str = "Times";
const K_PHASES: &str = "Phases";
const K_MIN_LIGHT: &str = "MinLight";
const K_MAX_LIGHT: &str = "MaxLight";
const K_BUCKET: &str = "Bucket";
const K_TRIGGER: &str = "Trigger";
const K_CHANCE: &str = "Chance";
const K_MAX_SPAWNS: &str = "MaxSpawns";
const K_PER_ACTIVATION: &str = "MaxSpawnsPerActivation";
const K_SPAWN_RANGE: &str = "SpawnRange";
const K_CANCEL_RANGE: &str = "CancelRange";
const K_REPLACE: &str = "ReplaceSpawns";
const K_INFLUENCE: &str = "RangeOfInfluence";
const DISPLAY_SPECIES: &str = "DisplaySpecies";
const KEYS: [&str; 23] = [K_STYLE, K_MIMIC, K_ORDER, K_LEVEL, K_MODIFIERS, K_POOL, K_NAME, K_SPAWNS, K_TRIGGER, K_CHANCE, K_MAX_SPAWNS,
    K_PER_ACTIVATION, K_SPAWN_RANGE, K_CANCEL_RANGE, K_REPLACE, K_INFLUENCE, DISPLAY_SPECIES, REV, K_SPECIES, K_WEIGHT, K_POSITION,
    K_BUCKET, K_TIMES];

// ---- HabitatSpawn, HabitatPool ---------------------------------------------------------------------------------

/// HabitatSpawn. Its JSON is the Gson shape of the data files and the editor packets.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HabitatSpawn {
    pub species: String,
    pub kind: String,
    pub bucket: String,
    pub weight: f64,
    pub level: (i32, i32),
    pub modifiers: Option<String>,
    pub phases: Option<String>,
    pub time: Option<String>,
    pub min_light: Option<i32>,
    pub max_light: Option<i32>,
}

/// IntRangeAdapter: "a-b" or "a" (a negative start keeps its sign).
pub(crate) fn int_range(s: &str) -> Option<(i32, i32)> {
    let s = s.trim();
    let split = s.char_indices().skip(1).find(|(_, c)| *c == '-').map(|(i, _)| i);
    match split {
        Some(i) => Some((s[..i].trim().parse().ok()?, s[i + 1..].trim().parse().ok()?)),
        None => s.parse().ok().map(|v| (v, v)),
    }
}

/// IntRangesAdapter.basic: comma separated ranges.
pub(crate) fn int_ranges(s: &str) -> Vec<(i32, i32)> {
    s.split(',').filter_map(int_range).collect()
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned).filter(|s| !s.is_empty())
}

fn species_path(s: &str) -> String {
    s.rsplit(':').next().unwrap_or(s).trim().to_lowercase()
}

impl HabitatSpawn {
    pub fn new(species: &str) -> Self {
        HabitatSpawn { species: species_path(species), kind: "grounded".into(), bucket: "common".into(), weight: 1.0, level: (1, i32::MAX),
            modifiers: None, phases: None, time: None, min_light: None, max_light: None }
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let species = species_path(v["species"].as_str()?);
        party::species(&species)?;
        Some(HabitatSpawn {
            species,
            kind: v["spawnablePositionType"].as_str()?.to_owned(),
            bucket: v["bucket"].as_str().unwrap_or("common").to_owned(),
            weight: v["weight"].as_f64().unwrap_or(1.0),
            level: v["levelRange"].as_str().and_then(int_range).unwrap_or((1, i32::MAX)),
            modifiers: opt_str(&v["modifiers"]),
            phases: opt_str(&v["phases"]),
            time: opt_str(&v["timeRange"]),
            min_light: v["minLight"].as_i64().map(|x| x as i32),
            max_light: v["maxLight"].as_i64().map(|x| x as i32),
        })
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({"species": self.species, "spawnablePositionType": self.kind, "bucket": self.bucket, "weight": self.weight,
            "levelRange": format!("{}-{}", self.level.0, self.level.1)});
        let put = |v: &mut Value, k: &str, x: Option<Value>| {
            if let Some(x) = x {
                v[k] = x;
            }
        };
        put(&mut v, "modifiers", self.modifiers.clone().map(Value::from));
        put(&mut v, "phases", self.phases.clone().map(Value::from));
        put(&mut v, "timeRange", self.time.clone().map(Value::from));
        put(&mut v, "minLight", self.min_light.map(Value::from));
        put(&mut v, "maxLight", self.max_light.map(Value::from));
        v
    }

    /// writeToNBT.
    fn to_nbt(&self) -> Compound {
        let mut c = Compound::new();
        c.insert(K_SPECIES.into(), s(&format!("cobblemon:{}", self.species)));
        c.insert(K_POSITION.into(), s(&self.kind));
        c.insert(K_WEIGHT.into(), Tag::Float((self.weight as f32).to_bits()));
        c.insert(K_LEVEL.into(), s(&format!("{}-{}", self.level.0, self.level.1)));
        if let Some(m) = &self.modifiers {
            c.insert(K_MODIFIERS.into(), s(m));
        }
        if let Some(p) = &self.phases {
            c.insert(K_PHASES.into(), s(p));
        }
        if let Some(t) = &self.time {
            c.insert(K_TIMES.into(), s(t));
        }
        if let Some(l) = self.min_light {
            c.insert(K_MIN_LIGHT.into(), Tag::Int(l));
        }
        if let Some(l) = self.max_light {
            c.insert(K_MAX_LIGHT.into(), Tag::Int(l));
        }
        c.insert(K_BUCKET.into(), s(&self.bucket));
        c
    }

    /// readFromNBT.
    fn from_nbt(c: &Compound) -> Option<Self> {
        let species = species_path(&str_of(c, K_SPECIES)?);
        party::species(&species)?;
        Some(HabitatSpawn {
            species,
            kind: str_of(c, K_POSITION)?,
            bucket: str_of(c, K_BUCKET).unwrap_or_else(|| "common".into()),
            weight: num_of(c, K_WEIGHT).unwrap_or(1.0),
            level: str_of(c, K_LEVEL).and_then(|l| int_range(&l)).unwrap_or((1, i32::MAX)),
            modifiers: str_of(c, K_MODIFIERS).filter(|m| !m.is_empty()),
            phases: str_of(c, K_PHASES).filter(|m| !m.is_empty()),
            time: str_of(c, K_TIMES).filter(|m| !m.is_empty()),
            min_light: num_of(c, K_MIN_LIGHT).map(|x| x as i32),
            max_light: num_of(c, K_MAX_LIGHT).map(|x| x as i32),
        })
    }

    /// createSpawnDetail: a PokemonSpawnDetail in the spawner's JSON (spawn/mod.rs), with its phases beside it; None
    /// when its level range misses the block's or its position type is unknown.
    fn detail(&self, b: &Settings) -> Option<(Value, Option<Vec<(i32, i32)>>)> {
        let lo = self.level.0.max(b.level.0);
        let hi = self.level.1.min(b.level.1);
        if lo > hi || !POSITION_TYPES.contains(&self.kind.as_str()) {
            return None;
        }
        // createCondition: the position type's default condition with the spawn's time and light.
        let mut cond = json!({});
        if let Some(t) = &self.time {
            cond["timeRange"] = t.clone().into();
        }
        if let Some(l) = self.min_light {
            cond["minLight"] = l.into();
        }
        if let Some(l) = self.max_light {
            cond["maxLight"] = l.into();
        }
        // ActivatedHabitatSpawningInfluence.affectSpawn applies the block's modifiers after the spawn's own: here
        // they follow them in the properties, so the later words win.
        let mut q = self.species.clone();
        for m in [self.modifiers.as_deref(), b.activated().then_some(b.modifiers.as_str())].into_iter().flatten() {
            if !m.trim().is_empty() {
                q = format!("{q} {}", m.trim());
            }
        }
        let size = crate::aspects::form(&self.species, &[]).map_or([1, 1], |f| {
            [(f.hitbox[0] * f.base_scale).ceil().max(1.0) as i64, (f.hitbox[1] * f.base_scale).ceil().max(1.0) as i64]
        });
        let d = json!({"s": self.species, "p": self.kind, "b": self.bucket, "w": self.weight, "l": [lo, hi], "z": size,
            "n": format!("habitat_cobblemon:{}", self.species), "q": q, "c": [cond], "a": [], "m": []});
        Some((d, self.phases.as_deref().map(int_ranges)))
    }
}

/// HabitatPool.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pool {
    pub id: String,
    pub name: String,
    pub spawns: Vec<HabitatSpawn>,
}

impl Pool {
    pub fn default_pool() -> Self {
        Pool { id: DEFAULT_POOL.into(), name: DEFAULT_POOL_NAME.into(), spawns: vec![] }
    }

    /// Stored on the block (and editable) rather than a data pack reference.
    pub fn custom(&self) -> bool {
        self.id.rsplit(':').next().unwrap_or("").starts_with("custom__")
    }

    pub fn from_json(v: &Value) -> Self {
        Pool {
            id: v["id"].as_str().unwrap_or(DEFAULT_POOL).to_owned(),
            name: v["name"].as_str().unwrap_or("").to_owned(),
            spawns: v["spawns"].as_array().map(|a| a.iter().filter_map(HabitatSpawn::from_json).collect()).unwrap_or_default(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "spawns": self.spawns.iter().map(HabitatSpawn::to_json).collect::<Vec<_>>()})
    }

    /// getPhaseCount: the distinct phase numbers named, at least 1.
    pub fn phase_count(&self) -> i32 {
        let mut set = std::collections::BTreeSet::new();
        for p in self.spawns.iter().filter_map(|s| s.phases.as_deref()) {
            for (a, b) in int_ranges(p) {
                set.extend(a..=b);
            }
        }
        (set.len() as i32).max(1)
    }

    /// HabitatPoolSettingsDTO: a reference carries only the id.
    pub fn dto(&self) -> Value {
        if self.custom() {
            json!({"id": self.id, "isReference": false, "name": self.name, "spawns": self.spawns.iter().map(HabitatSpawn::to_json).collect::<Vec<_>>()})
        } else {
            json!({"id": self.id, "isReference": true})
        }
    }

    /// HabitatPoolSettingsDTO.toHabitatPool, falling back to the default pool.
    pub fn from_dto(v: &Value) -> Self {
        let id = v["id"].as_str().unwrap_or(DEFAULT_POOL);
        if v["isReference"].as_bool().unwrap_or(false) {
            return pools().iter().find(|p| p.id == id).cloned().unwrap_or_else(|| {
                eprintln!("[cobblemon] Could not find habitat pool with id {id}");
                Pool::default_pool()
            });
        }
        Pool::from_json(v)
    }
}

/// The data pack pools (HabitatPools.datapacked).
fn datapacked() -> &'static [Pool] {
    static P: OnceLock<Vec<Pool>> = OnceLock::new();
    P.get_or_init(|| serde_json::from_str::<Vec<Value>>(habitat_pools::JSON).unwrap_or_default().iter().map(Pool::from_json).collect())
}

/// HabitatPools.habitatPoolsById: the data pack pools, then the open world's saved pools (same id: the world's).
pub(crate) fn pools() -> Arc<Vec<Pool>> {
    if let Some(all) = WORLD_POOLS.lock().unwrap().1.clone() {
        return all;
    }
    Arc::new(datapacked().to_vec())
}

/// The world folder the saved pools were read from, and habitatPoolsById with them.
static WORLD_POOLS: Mutex<(Option<std::path::PathBuf>, Option<Arc<Vec<Pool>>>)> = Mutex::new((None, None));

/// One saved pool file in HabitatPool's Gson shape (the data pack's), normalised as tools/convert_habitats.py does:
/// numbers allowed for the ranges, spaces dropped. The id is the file name (ResourceLocation.parse: `minecraft:`
/// when it has no namespace).
fn world_pool(stem: &str, mut v: Value) -> Pool {
    let id = if stem.contains(':') { stem.to_owned() } else { format!("minecraft:{stem}") };
    if let Some(spawns) = v["spawns"].as_array_mut() {
        for sp in spawns {
            for k in ["levelRange", "phases"] {
                let text = match &sp[k] {
                    Value::Number(n) => Some(n.to_string()),
                    Value::String(t) => Some(t.replace(' ', "")),
                    _ => None,
                };
                if let Some(t) = text {
                    sp[k] = Value::String(t);
                }
            }
        }
    }
    v["id"] = Value::String(id);
    Pool::from_json(&v)
}

/// HabitatPools.onServerLoading: `<world>/habitat_pools/*.json` read once per open world.
/// Upstream 1.8.4 filters the folder with Kotlin's `File.endsWith(".json")`, a path-component match that no
/// `name.json` passes, so it reads none; this reads the `.json` files the code means to. Cobblemon itself never
/// writes this folder (pools edited on a block stay on the block), so it holds only what a server owner put there.
fn load_world_pools(host: &dyn ServerHost) {
    let dir = host.world_dir();
    let mut g = WORLD_POOLS.lock().unwrap();
    if g.1.is_some() && g.0 == dir {
        return;
    }
    let mut all = datapacked().to_vec();
    if let Some(folder) = dir.as_ref().map(|d| d.join("habitat_pools")) {
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        for f in files {
            let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            match std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                Some(v) => {
                    let pool = world_pool(&stem, v);
                    all.retain(|p| p.id != pool.id);
                    all.push(pool);
                }
                None => eprintln!("[cobblemon] habitat pool {} could not be read", f.display()),
            }
        }
    }
    *g = (dir, Some(Arc::new(all)));
}

// ---- Settings (the block entity's saved state) -----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Order {
    Simple,
    FixedRandom,
    FullRandom,
}

impl Order {
    pub const ALL: [Order; 3] = [Order::Simple, Order::FixedRandom, Order::FullRandom];

    pub fn name(self) -> &'static str {
        match self {
            Order::Simple => "SIMPLE",
            Order::FixedRandom => "FIXED_RANDOM",
            Order::FullRandom => "FULL_RANDOM",
        }
    }

    pub fn parse(s: &str) -> Self {
        Order::ALL.into_iter().find(|o| o.name() == s).unwrap_or(Order::Simple)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Trigger {
    Redstone,
    Tick,
    RandomTick,
}

impl Trigger {
    pub const ALL: [Trigger; 3] = [Trigger::Redstone, Trigger::Tick, Trigger::RandomTick];

    pub fn name(self) -> &'static str {
        match self {
            Trigger::Redstone => "REDSTONE",
            Trigger::Tick => "TICK",
            Trigger::RandomTick => "RANDOM_TICK",
        }
    }

    pub fn parse(s: &str) -> Self {
        Trigger::ALL.into_iter().find(|o| o.name() == s).unwrap_or(Trigger::Redstone)
    }
}

/// ActivatedHabitatSpawning's settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Activated {
    pub chance: f32,
    pub trigger: Trigger,
    pub cancel: i32,
    pub spawn_range: i32,
    pub max_spawns: i32,
    pub per_activation: i32,
}

impl Default for Activated {
    fn default() -> Self {
        Activated { chance: 1.0, trigger: Trigger::Redstone, cancel: -1, spawn_range: 16, max_spawns: -1, per_activation: 1 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Style {
    Natural { replace: bool, range: i32 },
    Activated(Activated),
}

/// HabitatBlockEntity's settings (what HabitatSettingsDTO carries).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub order: Order,
    pub level: (i32, i32),
    pub modifiers: String,
    pub mimic: String,
    pub pool: Pool,
    pub style: Style,
}

impl Default for Settings {
    /// A new block entity: activated spawning, the default pool, stone.
    fn default() -> Self {
        Settings { order: Order::Simple, level: (1, MAX_LEVEL), modifiers: String::new(), mimic: "minecraft:stone".into(),
            pool: Pool::default_pool(), style: Style::Activated(Activated::default()) }
    }
}

fn s(v: &str) -> Tag {
    Tag::String(v.into())
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

fn num_of(nbt: &Compound, key: &str) -> Option<f64> {
    Some(match nbt.get(&key.into())? {
        Tag::Byte(v) => *v as f64,
        Tag::Short(v) => *v as f64,
        Tag::Int(v) => *v as f64,
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f32::from_bits(*v) as f64,
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}

impl Settings {
    pub fn activated(&self) -> bool {
        matches!(self.style, Style::Activated(_))
    }

    /// loadAdditional (NBT written by saveAdditional; a fresh block entity reads as the defaults).
    pub fn from_nbt(c: &Compound) -> Self {
        let d = Settings::default();
        let style = match str_of(c, K_STYLE).as_deref() {
            Some(NATURAL) | Some("natural") => Style::Natural {
                replace: num_of(c, K_REPLACE).is_some_and(|v| v != 0.0),
                range: num_of(c, K_INFLUENCE).map_or(16, |v| v as i32),
            },
            Some(_) => Style::Activated(Activated {
                chance: num_of(c, K_CHANCE).map_or(1.0, |v| v as f32),
                trigger: str_of(c, K_TRIGGER).map_or(Trigger::Redstone, |t| Trigger::parse(&t)),
                cancel: num_of(c, K_CANCEL_RANGE).map_or(-1, |v| v as i32),
                spawn_range: num_of(c, K_SPAWN_RANGE).map_or(16, |v| v as i32),
                max_spawns: num_of(c, K_MAX_SPAWNS).map_or(-1, |v| v as i32),
                per_activation: num_of(c, K_PER_ACTIVATION).map_or(1, |v| v as i32),
            }),
            None => d.style.clone(),
        };
        // readPoolFromNBT: a pool with a name was stored on the block, otherwise it names a data pack pool.
        let pool_id = str_of(c, K_POOL).map(|p| if p.contains(':') { p } else { format!("minecraft:{p}") });
        let pool = match (pool_id, c.get(&K_NAME.into())) {
            (Some(id), Some(Tag::String(name))) => {
                let spawns = match c.get(&K_SPAWNS.into()) {
                    Some(Tag::List(l)) => l.iter().filter_map(|t| match t {
                        Tag::Compound(sc) => HabitatSpawn::from_nbt(sc).or_else(|| {
                            eprintln!("[cobblemon] Error reading activated habitat spawn from NBT for habitat block, skipping.");
                            None
                        }),
                        _ => None,
                    }).collect(),
                    _ => vec![],
                };
                Pool { id, name: name.to_string_lossy().to_string(), spawns }
            }
            (Some(id), _) => pools().iter().find(|p| p.id == id).cloned().unwrap_or_else(Pool::default_pool),
            (None, _) => d.pool.clone(),
        };
        Settings {
            order: str_of(c, K_ORDER).map_or(Order::Simple, |o| Order::parse(&o)),
            level: str_of(c, K_LEVEL).filter(|l| !l.trim().is_empty()).and_then(|l| int_range(&l)).unwrap_or((1, MAX_LEVEL)),
            modifiers: str_of(c, K_MODIFIERS).unwrap_or_default(),
            mimic: str_of(c, K_MIMIC).filter(|m| Identifier::parse(m).is_ok()).unwrap_or(d.mimic),
            pool,
            style,
        }
    }

    /// saveAdditional, into `c` (this port's own keys are left alone; every habitat key is rewritten).
    pub fn write(&self, c: &mut Compound) {
        for k in KEYS.iter().filter(|k| **k != REV) {
            c.remove(&(*k).into());
        }
        c.insert(K_MIMIC.into(), s(&self.mimic));
        c.insert(K_ORDER.into(), s(self.order.name()));
        if self.level != (1, MAX_LEVEL) {
            c.insert(K_LEVEL.into(), s(&format!("{}-{}", self.level.0, self.level.1)));
        }
        c.insert(K_MODIFIERS.into(), s(&self.modifiers));
        match &self.style {
            Style::Activated(a) => {
                c.insert(K_STYLE.into(), s(ACTIVATED));
                c.insert(K_CHANCE.into(), Tag::Float(a.chance.to_bits()));
                c.insert(K_TRIGGER.into(), s(a.trigger.name()));
                c.insert(K_CANCEL_RANGE.into(), Tag::Int(a.cancel));
                c.insert(K_SPAWN_RANGE.into(), Tag::Int(a.spawn_range));
                c.insert(K_MAX_SPAWNS.into(), Tag::Int(a.max_spawns));
                c.insert(K_PER_ACTIVATION.into(), Tag::Int(a.per_activation));
            }
            Style::Natural { replace, range } => {
                c.insert(K_STYLE.into(), s(NATURAL));
                c.insert(K_REPLACE.into(), Tag::Byte(*replace as i8));
                c.insert(K_INFLUENCE.into(), Tag::Int(*range));
            }
        }
        // writePoolToNBT.
        c.insert(K_POOL.into(), s(&self.pool.id));
        if self.pool.custom() {
            c.insert(K_NAME.into(), s(&self.pool.name));
            c.insert(K_SPAWNS.into(), Tag::List(self.pool.spawns.iter().map(|sp| Tag::Compound(sp.to_nbt())).collect()));
        }
        let mut seen = vec![];
        for sp in &self.pool.spawns {
            let id = format!("cobblemon:{}", sp.species);
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
        c.insert(DISPLAY_SPECIES.into(), Tag::List(seen.iter().map(|id| s(id)).collect()));
    }

    /// HabitatSettingsDTO.
    pub fn dto(&self) -> Value {
        let mut v = json!({"phaseOrder": self.order.name(), "levelRange": [self.level.0, self.level.1], "modifiers": self.modifiers,
            "mimicId": self.mimic, "pool": self.pool.dto(), "isActivatedSpawning": self.activated(),
            "activatedSettings": null, "naturalSettings": null});
        match &self.style {
            Style::Activated(a) => {
                v["activatedSettings"] = json!({"chance": a.chance, "trigger": a.trigger.name(), "cancelledNaturalSpawningRange": a.cancel,
                    "spawnRange": a.spawn_range, "maxSpawns": a.max_spawns, "maxSpawnsPerActivation": a.per_activation});
            }
            Style::Natural { replace, range } => v["naturalSettings"] = json!({"replaceSpawns": replace, "rangeOfInfluence": range}),
        }
        v
    }

    /// HabitatBlockEntity.applySettings from a HabitatSettingsDTO.
    pub fn from_dto(v: &Value) -> Option<Self> {
        let lv = &v["levelRange"];
        let level = (lv[0].as_i64()? as i32, lv[1].as_i64()? as i32);
        let style = if v["isActivatedSpawning"].as_bool().unwrap_or(false) {
            let a = &v["activatedSettings"];
            Style::Activated(Activated {
                chance: a["chance"].as_f64().unwrap_or(1.0) as f32,
                trigger: Trigger::parse(a["trigger"].as_str().unwrap_or("REDSTONE")),
                cancel: a["cancelledNaturalSpawningRange"].as_i64().unwrap_or(-1) as i32,
                spawn_range: a["spawnRange"].as_i64().unwrap_or(16) as i32,
                max_spawns: a["maxSpawns"].as_i64().unwrap_or(-1) as i32,
                per_activation: a["maxSpawnsPerActivation"].as_i64().unwrap_or(1) as i32,
            })
        } else {
            let n = &v["naturalSettings"];
            Style::Natural { replace: n["replaceSpawns"].as_bool().unwrap_or(false), range: n["rangeOfInfluence"].as_i64().unwrap_or(16) as i32 }
        };
        Some(Settings {
            order: Order::parse(v["phaseOrder"].as_str().unwrap_or("SIMPLE")),
            level,
            modifiers: v["modifiers"].as_str().unwrap_or("").to_owned(),
            mimic: v["mimicId"].as_str().filter(|m| Identifier::parse(m).is_ok()).unwrap_or("minecraft:stone").to_owned(),
            pool: Pool::from_dto(&v["pool"]),
            style,
        })
    }

    /// Whether the block state's cancels_regular_spawns is set (refreshFromSettings).
    fn cancels(&self) -> bool {
        match &self.style {
            Style::Activated(a) => a.cancel > 0,
            Style::Natural { replace, .. } => *replace,
        }
    }
}

// ---- Phases (kotlin.random.Random, for FIXED_RANDOM and FULL_RANDOM) -------------------------------------------

/// kotlin.random.XorWowRandom, as `Random(seed: Long)` builds it.
struct XorWow {
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    v: i32,
    addend: i32,
}

impl XorWow {
    fn new(seed: i64) -> Self {
        let (s1, s2) = (seed as i32, (seed >> 32) as i32);
        let mut r = XorWow { x: s1, y: s2, z: 0, w: 0, v: !s1, addend: (s1 << 10) ^ ((s2 as u32) >> 4) as i32 };
        for _ in 0..64 {
            r.next_int();
        }
        r
    }

    fn next_int(&mut self) -> i32 {
        let mut t = self.x;
        t ^= ((t as u32) >> 2) as i32;
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        let v0 = self.v;
        self.w = v0;
        t = (t ^ (t << 1)) ^ v0 ^ (v0 << 4);
        self.v = t;
        self.addend = self.addend.wrapping_add(362437);
        t.wrapping_add(self.addend)
    }

    /// Random.nextInt(until).
    fn next_below(&mut self, n: i32) -> i32 {
        if n & -n == n {
            let bits = 31 - n.leading_zeros() as i32;
            if bits == 0 {
                return 0;
            }
            return ((self.next_int() as u32) >> (32 - bits)) as i32;
        }
        loop {
            let bits = ((self.next_int() as u32) >> 1) as i32;
            let v = bits % n;
            if bits.wrapping_sub(v).wrapping_add(n - 1) >= 0 {
                return v;
            }
        }
    }
}

/// BlockPos.asLong.
fn as_long(p: [i32; 3]) -> i64 {
    ((p[0] as i64 & 0x3FF_FFFF) << 38) | ((p[2] as i64 & 0x3FF_FFFF) << 12) | (p[1] as i64 & 0xFFF)
}

/// HabitatBlockEntity.calculatePhase.
fn calculate_phase(order: Order, phases: i32, pos: [i32; 3], game_time: i64) -> i32 {
    if phases <= 1 {
        return 1;
    }
    let day = game_time / 24000;
    let base = (day % phases as i64) as i32 + 1;
    match order {
        Order::FullRandom => XorWow::new(day.wrapping_add(as_long(pos))).next_below(phases) + 1,
        Order::FixedRandom => {
            // calculatePhaseOrder: (1..n).shuffled(Random(pos.asLong())).
            let mut list: Vec<i32> = (1..=phases).collect();
            let mut r = XorWow::new(as_long(pos));
            for i in (1..list.len()).rev() {
                let j = r.next_below(i as i32 + 1) as usize;
                list.swap(i, j);
            }
            list[(base - 1) as usize]
        }
        Order::Simple => base,
    }
}

// ---- Live blocks ------------------------------------------------------------------------------------------------

/// What one ticking habitat block knows besides its NBT.
struct Block {
    rev: i32,
    settings: Settings,
    /// spawnDetails, each with its phases (PhaseAppendageCondition).
    details: Vec<(Value, Option<Vec<(i32, i32)>>)>,
    phase: i32,
    /// The details of the current phase.
    current: Arc<Vec<Value>>,
    receiving_signal: bool,
    spawned: Vec<u32>,
    mimic_item: Option<ItemKey>,
    seen: u64,
}

impl Block {
    fn refresh_current(&mut self) {
        let phase = self.phase;
        self.current = Arc::new(self.details.iter().filter(|(_, p)| p.as_ref().map_or(true, |p| p.iter().any(|&(a, b)| (a..=b).contains(&phase))))
            .map(|(d, _)| d.clone()).collect());
    }
}

static BLOCKS: Mutex<Option<HashMap<(String, [i32; 3]), Block>>> = Mutex::new(None);
static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn with<R>(f: impl FnOnce(&mut HashMap<(String, [i32; 3]), Block>) -> R) -> R {
    f(BLOCKS.lock().unwrap().get_or_insert_default())
}

/// A habitat block as HabitatBlockDetector finds it: the influence it is on the spawnable positions near it.
#[derive(Clone)]
pub(crate) struct Live {
    pub pos: [i32; 3],
    style: LiveStyle,
    details: Arc<Vec<Value>>,
}

#[derive(Clone)]
enum LiveStyle {
    Natural { replace: bool, range: i32, fishing: bool, overworld: bool },
    Activated { cancel: i32 },
}

impl Live {
    /// affectSpawnable for a detail (`own`: this block injected it).
    pub fn allows(&self, own: bool, spawner: Spawner) -> bool {
        match self.style {
            LiveStyle::Natural { replace, .. } => !replace || own,
            LiveStyle::Activated { .. } => spawner == Spawner::Habitat(self.pos),
        }
    }

    /// injectSpawns: a natural block's details of the current phase (the spawner keeps the ones its bucket and
    /// position satisfy).
    pub fn injected(&self) -> &[Value] {
        match self.style {
            LiveStyle::Natural { .. } => &self.details,
            LiveStyle::Activated { .. } => &[],
        }
    }

    /// getInfluentialRange.
    pub fn influential_range(&self, spawner: Spawner) -> i32 {
        match self.style {
            LiveStyle::Activated { cancel } => cancel,
            LiveStyle::Natural { range, fishing, overworld, .. } => {
                if (spawner == Spawner::Fishing && !fishing) || (spawner != Spawner::Fishing && !overworld) {
                    0
                } else {
                    range
                }
            }
        }
    }
}

/// The habitat blocks ticking in `dim`.
pub(crate) fn live(dim: &str) -> Vec<Live> {
    with(|m| {
        m.iter().filter(|((d, _), _)| d == dim).map(|((_, pos), b)| Live {
            pos: *pos,
            style: match &b.settings.style {
                Style::Activated(a) => LiveStyle::Activated { cancel: a.cancel },
                Style::Natural { replace, range } => LiveStyle::Natural {
                    replace: *replace,
                    range: *range,
                    fishing: b.details.iter().any(|(d, _)| d["p"] == "fishing"),
                    overworld: b.details.iter().any(|(d, _)| d["p"] != "fishing"),
                },
            },
            details: b.current.clone(),
        }).collect()
    })
}

/// The server tick: saves sent from the editor, and blocks that stopped ticking (broken or unloaded) forgotten.
pub fn tick(host: &mut dyn ServerHost) {
    load_world_pools(&*host);
    let now = TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    with(|m| m.retain(|_, b| b.seen + STALE >= now));
    let saves = std::mem::take(&mut *SAVES.lock().unwrap());
    for (player, v) in saves {
        save(host, player, &v);
    }
}

// ---- The block ---------------------------------------------------------------------------------------------------

pub(crate) fn register(r: &mut dyn Registrar) {
    crate::blocks::habitat::register(r);
    let be = r.block_entity_type(BLOCK).blocks(&[BLOCK]).build();
    if let Err(e) = r.block_entity_part(&be, HabitatEntity) {
        eprintln!("[cobblemon] habitat block entity: {e}");
    }
    let block = r.block_key(BLOCK);
    r.block_part(block, HabitatBlock);
    let item = r.item_key(BLOCK);
    r.item_part(item, HabitatItem);
}

struct HabitatEntity;

#[mod_api::horizon_part]
impl BlockPart for HabitatEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for HabitatEntity {
    fn block_entity_update_tag(&self, ev: &mut mod_api::BlockEntityUpdateTagEvent<'_>) -> Option<Compound> { crate::blocks::habitat::update_tag(ev) }
    fn block_entity_submit(&self, host: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntitySubmitEvent<'_>) { crate::blocks::habitat::submit(host, ev) }
    fn block_entity_client_ticks(&self, _: &dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) { ev.ticks = ev.block == BLOCK; }
    fn block_entity_client_tick(&self, host: &mut dyn mod_api::ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) { crate::blocks::habitat::client_tick(host, ev) }
    /// HabitatBlock.getTicker: the server ticker.
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if ev.block == BLOCK {
            ev.ticks = true;
        }
    }

    /// HabitatBlockEntity.TICKER.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        let pos = ev.pos;
        let nbt = &mut ev.entity.nbt;
        let mut changed = false;
        let dim = match str_of(nbt, DIM) {
            Some(d) => d,
            None => {
                // Placed without an item (a command, a structure): the vanilla level that holds this block.
                let found = ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"].into_iter().find(|d| {
                    host.level(d).and_then(|l| l.block_state(&*host, pos)).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with(BLOCK))
                });
                let Some(d) = found else { return };
                nbt.insert(DIM.into(), s(d));
                changed = true;
                d.to_owned()
            }
        };
        let Some(level) = host.level(&dim) else { return };
        let rev = match num_of(nbt, REV) {
            Some(r) => r as i32,
            None => {
                let r = rand(i32::MAX as u32) as i32;
                nbt.insert(REV.into(), Tag::Int(r));
                changed = true;
                r
            }
        };
        if !changed {
            *ev.reply = BlockEntityTickReply::Unchanged;
        }
        let now = TICKS.load(std::sync::atomic::Ordering::Relaxed);
        let key = (dim.clone(), pos);
        // initialized → refreshFromSettings.
        let fresh = with(|m| m.get(&key).map_or(true, |b| b.rev != rev));
        if fresh {
            let settings = Settings::from_nbt(nbt);
            let details = settings.pool.spawns.iter().filter_map(|sp| sp.detail(&settings)).collect();
            let mimic_item = Identifier::parse(&settings.mimic).ok().and_then(|i| host.item_key(&i));
            refresh_state(host, level, pos, &settings);
            with(|m| {
                let (spawned, phase, signal) = m.get(&key).map_or((vec![], 1, false), |b| (b.spawned.clone(), b.phase, b.receiving_signal));
                let mut b = Block { rev, settings, details, phase, current: Arc::default(), receiving_signal: signal, spawned, mimic_item, seen: now };
                b.refresh_current();
                m.insert(key.clone(), b);
            });
        }
        let game_time = level.game_time(&*host).unwrap_or(0);
        let signal = level.direct_signal_to(&*host, pos).unwrap_or(0) > 0;
        // Every couple of seconds, the phase it should be in.
        let (activate, prune) = with(|m| {
            let Some(b) = m.get_mut(&key) else { return (false, false) };
            b.seen = now;
            if game_time % 40 == 0 {
                let want = calculate_phase(b.settings.order, b.settings.pool.phase_count(), pos, game_time);
                if want != b.phase {
                    b.phase = want;
                    b.refresh_current();
                }
            }
            let Style::Activated(a) = &b.settings.style else { return (false, false) };
            let prune = game_time % 20 == 0;
            let activate = match a.trigger {
                Trigger::Tick => true,
                Trigger::Redstone => {
                    let rising = !b.receiving_signal && signal;
                    b.receiving_signal = signal;
                    rising
                }
                // Not handled by Cobblemon's ticker either.
                Trigger::RandomTick => false,
            };
            (activate, prune)
        });
        if prune {
            let ids = with(|m| m.get(&key).map(|b| b.spawned.clone()).unwrap_or_default());
            let alive: Vec<u32> = ids.into_iter().filter(|&id| {
                host.entity(id).is_some_and(|e| host.living(e).and_then(|l| l.health(&*host)).map_or(true, |h| h > 0.0))
            }).collect();
            with(|m| {
                if let Some(b) = m.get_mut(&key) {
                    b.spawned = alive;
                }
            });
        }
        if activate {
            run(host, level, &key);
        }
    }
}

/// refreshFromSettings: the block state's activated_style and cancels_regular_spawns.
fn refresh_state(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], settings: &Settings) {
    let Some(state) = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)) else { return };
    if !state.starts_with(BLOCK) {
        return;
    }
    let facing = level.block_property(&*host, pos, "facing").unwrap_or_else(|| "north".into());
    let want = format!("{BLOCK}[activated_style={},cancels_regular_spawns={},facing={facing}]", settings.activated(), settings.cancels());
    let have = |k: &str| level.block_property(&*host, pos, k);
    if have("activated_style").as_deref() == Some(&settings.activated().to_string()) && have("cancels_regular_spawns").as_deref() == Some(&settings.cancels().to_string()) {
        return;
    }
    if let Some(s) = host.block_state_id(&want) {
        let _ = level.set_block(host, pos, s, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

/// ActivatedHabitatSpawning.activate: the chance, the cap, then the block's FixedAreaSpawner (radius spawnRange,
/// the activated buckets) with the nearest player within 64 as the cause; what spawns is recorded
/// (ActivatedHabitatSpawningInfluence).
fn run(host: &mut dyn ServerHost, level: LevelRef, key: &(String, [i32; 3])) {
    let Some((a, pool, spawned)) = with(|m| {
        let b = m.get(key)?;
        let Style::Activated(a) = &b.settings.style else { return None };
        Some((a.clone(), b.current.clone(), b.spawned.len() as i64))
    }) else { return };
    if a.chance < 1.0 && (rand(1 << 24) as f32 / (1u32 << 24) as f32) >= a.chance {
        return;
    }
    // spawnDetails.isEmpty (all phases).
    if with(|m| m.get(key).map_or(true, |b| b.details.is_empty())) {
        return;
    }
    if a.max_spawns != -1 && spawned >= a.max_spawns as i64 {
        return;
    }
    let pos = key.1;
    let at = [pos[0] as f64, pos[1] as f64, pos[2] as f64];
    let cause = level.online_players(&*host).unwrap_or_default().into_iter().filter_map(|p| {
        let q = p.entity().position(&*host)?;
        let d = ((q[0] - at[0]).powi(2) + (q[1] - at[1]).powi(2) + (q[2] - at[2]).powi(2)).sqrt();
        (d <= CAUSE_RANGE && p.is_spectator(&*host) != Some(true)).then_some((d, p.uuid()))
    }).min_by(|x, y| x.0.total_cmp(&y.0)).map(|x| x.1);
    let remaining = if a.max_spawns == -1 { i64::MAX } else { a.max_spawns as i64 - spawned };
    let per = if a.per_activation == -1 { i64::MAX } else { a.per_activation as i64 };
    let max = remaining.min(per).max(0) as usize;
    if max == 0 {
        return;
    }
    let r = a.spawn_range.max(0);
    let area = Area { spawner: Spawner::Habitat(pos), buckets: &best_config::get().habitat, per_chunk: PER_CHUNK, max_spawns: max, pool: Some(&pool),
        bias: &|_: &str| 1.0, adjust: &mut |_: &mut party::Pokemon| {} };
    let out = super::run_area(host, level, [pos[0] - r, pos[1] - r, pos[2] - r], [r * 2 + 1; 3], cause, area);
    with(|m| {
        if let Some(b) = m.get_mut(key) {
            b.spawned.extend(out.iter().map(|x| x.0));
        }
    });
}

struct HabitatBlock;

#[mod_api::horizon_part]
impl BlockPart for HabitatBlock {
    /// getStateForPlacement: FACING is the placer's horizontal direction, opposite.
    fn state_for_placement(&self, level: &dyn LevelHost, ev: &mut StateForPlacementEvent<'_>) -> Option<Option<BlockState>> {
        let facing = ["north", "east", "south", "west"][(((ev.context.yaw / 90.0 + 0.5).floor() as i32) & 3) as usize];
        Some(level.block_state_id(&format!("{BLOCK}[activated_style=false,cancels_regular_spawns=false,facing={facing}]")))
    }

    /// useWithoutItem → HabitatBlockEntity.onUse: the editor for a creative game master.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let player = host.player(click.player)?;
        if player.permission_level(&*host).unwrap_or(0) < 2 || player.is_creative(&*host) != Some(true) {
            return Some(InteractionResult::Pass);
        }
        let level = host.level(click.dimension.key().id())?;
        let dim = click.dimension.key().id().to_string();
        let nbt = host.block_entity(level, click.pos)?.data(&*host).unwrap_or_default();
        let settings = Settings::from_nbt(&nbt);
        let (spawned, phase) = with(|m| m.get(&(dim, click.pos)).map_or((0, 1), |b| (b.spawned.len(), b.phase)));
        let v = open_payload(click.pos, spawned, phase, &settings);
        let _ = player.send_payload(host, &PayloadId(OPEN.into()), PayloadBytes(v.to_string().into_bytes()));
        Some(InteractionResult::Success)
    }
}

/// OpenHabitatBlockEditorPacket.
fn open_payload(pos: [i32; 3], spawned: usize, phase: i32, settings: &Settings) -> Value {
    json!({
        "pos": pos,
        "currentlySpawned": spawned,
        "currentPhase": phase,
        "maxPokemonLevel": MAX_LEVEL,
        "spawnablePositionTypes": POSITION_TYPES,
        "worldBuckets": best_config::get().world.iter().map(|b| b.0).collect::<Vec<_>>(),
        "activatedHabitatBuckets": best_config::get().habitat.iter().map(|b| b.0).collect::<Vec<_>>(),
        "habitatPools": pools().iter().map(Pool::to_json).collect::<Vec<_>>(),
        "settings": settings.dto(),
    })
}

/// HabitatBlock.getDrops: the mimicked block's item instead of the habitat block (a creative breaker gets nothing,
/// as vanilla already drops nothing for them).
pub fn block_drops(_: &dyn LevelHost, ev: &mut BlockDropsEvent<'_>) {
    let key = (ev.dimension.key().id().to_string(), [ev.pos.x, ev.pos.y, ev.pos.z]);
    let Some(item) = with(|m| m.get(&key).map(|b| b.mimic_item)) else { return };
    // shortcut: engine-blocked: the state isn't checked here (LevelHost can't name a block state's block): only a position with a
    // live habitat entry is touched; upgrade with state_block once BlockDropsEvent's host can name it.
    match item {
        Some(k) => {
            for d in ev.drops.iter_mut() {
                d.stack = ItemStack::of(k);
            }
            ev.drops.truncate(1);
        }
        None => ev.drops.clear(),
    }
    with(|m| m.remove(&key));
}

struct HabitatItem;

#[mod_api::horizon_part]
impl ItemPart for HabitatItem {
    /// The level the block was placed in, kept with it (the block entity tick doesn't know it).
    fn on_block_placed_by(&self, host: &mut dyn ServerHost, ev: &mut OnBlockPlacedByEvent<'_>) {
        let Some(level) = ev.placer.and_then(|p| p.level(&*host)) else { return };
        let Some(entity) = host.block_entity(level, ev.pos) else { return };
        let mut data = Compound::new();
        if let Some(dim) = level.dimension().id(&*host) {
            data.insert(DIM.into(), s(dim.as_str()));
        }
        let _ = entity.merge_data(host, data);
    }
}

// ---- Saving from the editor ------------------------------------------------------------------------------------

static SAVES: Mutex<Vec<(u128, Value)>> = Mutex::new(vec![]);

pub struct SaveHandler;

impl IPayloadHandler for SaveHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        if let Ok(v) = serde_json::from_slice::<Value>(&payload.0) {
            SAVES.lock().unwrap().push((player.uuid(), v));
        }
        Ok(())
    }
}

/// SaveHabitatBlockSettingsHandler: a creative player's settings applied to the block entity at the position.
fn save(host: &mut dyn ServerHost, player: u128, v: &Value) {
    let Some(p) = host.player(player) else { return };
    if p.is_creative(&*host) != Some(true) {
        return; // mf does not have permission
    }
    let Some(level) = p.entity().level(&*host) else { return };
    let pos = &v["pos"];
    let (Some(x), Some(y), Some(z)) = (pos[0].as_i64(), pos[1].as_i64(), pos[2].as_i64()) else { return };
    let pos = [x as i32, y as i32, z as i32];
    let Some(settings) = Settings::from_dto(&v["settings"]) else { return };
    let Some(entity) = host.block_entity(level, pos) else { return };
    let is_habitat = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with(BLOCK));
    if !is_habitat {
        return; // it's broken
    }
    let mut data = entity.data(&*host).unwrap_or_default();
    settings.write(&mut data);
    // A new token: the next tick rebuilds the block's details (refreshFromSettings) and its block state.
    data.insert(REV.into(), Tag::Int(rand(i32::MAX as u32) as i32));
    let _ = entity.replace_data(host, data);
    let _ = entity.set_changed(host);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pools_load() {
        let p = pools();
        assert_eq!(p.len(), 51);
        assert!(p.iter().all(|p| !p.custom() && !p.spawns.is_empty()));
        let fortress = p.iter().find(|p| p.id == "cobblemon:abandoned_fortress").unwrap();
        assert_eq!(fortress.spawns[0].species, "gastly");
        assert!(fortress.phase_count() >= 1);
        // A world-saved pool file in the data pack's own shape.
        let w = world_pool("my_cave", json!({"name": "Cave", "spawns": [
            {"species": "cobblemon:Gastly", "spawnablePositionType": "grounded", "weight": 3, "levelRange": "5 - 9", "phases": 2},
            {"species": "notamon", "spawnablePositionType": "grounded", "levelRange": "1-2"}]}));
        assert_eq!((w.id.as_str(), w.name.as_str(), w.spawns.len()), ("minecraft:my_cave", "Cave", 1));
        assert_eq!((w.spawns[0].species.as_str(), w.spawns[0].level, w.spawns[0].phases.as_deref()), ("gastly", (5, 9), Some("2")));
    }

    #[test]
    fn ranges() {
        assert_eq!(int_range("6-31"), Some((6, 31)));
        assert_eq!(int_range("-3-3"), Some((-3, 3)));
        assert_eq!(int_range("5"), Some((5, 5)));
        assert_eq!(int_ranges("1-3,5"), vec![(1, 3), (5, 5)]);
    }

    #[test]
    fn phases() {
        // Kotlin: Random(0L).nextInt() == -1631398452? The generator must at least stay in range and be stable.
        let mut r = XorWow::new(42);
        let a: Vec<i32> = (0..10).map(|_| r.next_below(5)).collect();
        let mut r = XorWow::new(42);
        let b: Vec<i32> = (0..10).map(|_| r.next_below(5)).collect();
        assert_eq!(a, b);
        assert!(a.iter().all(|x| (0..5).contains(x)));
        assert_eq!(calculate_phase(Order::Simple, 3, [0, 0, 0], 24000 * 4), 2);
        assert_eq!(calculate_phase(Order::Simple, 1, [0, 0, 0], 24000 * 4), 1);
        let fixed: std::collections::BTreeSet<i32> = (0..3).map(|d| calculate_phase(Order::FixedRandom, 3, [5, 6, 7], 24000 * d)).collect();
        assert_eq!(fixed.into_iter().collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(as_long([1, 2, 3]), (1i64 << 38) | (3 << 12) | 2);
    }

    #[test]
    fn settings_round_trip() {
        let mut st = Settings::default();
        st.pool.spawns.push(HabitatSpawn { phases: Some("2".into()), time: Some("night".into()), ..HabitatSpawn::new("Bulbasaur") });
        st.level = (5, 20);
        let mut c = Compound::new();
        st.write(&mut c);
        assert_eq!(Settings::from_nbt(&c), st);
        assert_eq!(Settings::from_dto(&st.dto()), Some(st.clone()));
        st.style = Style::Natural { replace: true, range: 24 };
        st.pool = pools()[0].clone();
        let mut c = Compound::new();
        st.write(&mut c);
        assert_eq!(Settings::from_nbt(&c), st);
        assert!(st.cancels());
        // A detail: the level range is the intersection, the phases kept beside it.
        let sp = HabitatSpawn { level: (1, 10), phases: Some("1-2".into()), ..HabitatSpawn::new("bulbasaur") };
        let mut b = Settings::default();
        b.level = (5, 50);
        b.modifiers = "shiny=yes".into();
        let (d, ph) = sp.detail(&b).unwrap();
        assert_eq!(d["l"], json!([5, 10]));
        assert_eq!(d["q"], "bulbasaur shiny=yes");
        assert_eq!(ph, Some(vec![(1, 2)]));
        b.level = (20, 50);
        assert!(sp.detail(&b).is_none());
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("spawn::habitat::BLOCKS", BLOCKS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("spawn::habitat::SAVES", SAVES.lock().map_or(0, |g| g.len())));
}
