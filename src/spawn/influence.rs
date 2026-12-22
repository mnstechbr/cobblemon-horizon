//! Zone influences (SpawningInfluenceDetector.detectors): HabitatBlockDetector (habitat.rs keeps the live blocks) and
//! SaccharineLogSlatheredDetector with SaccharineLogSlatheredInfluence. Cobblemon finds both through POIs; Horizon
//! has no POI query, so slathered logs are tracked where vanilla updates its POIs (on_block_state_change) and kept
//! in a level attachment, and habitat blocks register themselves from their block entity tick.
use std::collections::BTreeSet;
use std::sync::Mutex;

use mod_api::{
    AttachmentCodec, AttachmentType, BlockPart, Compound, Holder, Host, LevelRef, LevelSide, OnBlockStateChangeEvent,
    Registrar, ServerHost, SoundSource, Tag,
};

use super::habitat::Live;
use super::{dist_i, Spawner};
use crate::party::{rand, Pokemon};

const SLATHERED: &str = "cobblemon:saccharine_log_slathered";
const LOG: &str = "cobblemon:saccharine_log";
/// SaccharineLogSlatheredDetector.RANGE.
const HONEY_RANGE: i32 = 32;
const HONEY_DRENCHED: &str = "honey_drenched";
const HIDDEN_ABILITY_CHANCE: f64 = 0.05;
const SAFE_BLOCK_SEARCH_DISTANCE: i32 = 10;
/// CobblemonConfig.honeySlatherAlphaChance / honeySlatherShinyChance.
const HONEY_ALPHA_CHANCE: u32 = 100;
const HONEY_SHINY_CHANCE: u32 = 4000;

/// A zone influence and where it applies (SpatialSpawningZoneInfluence / ConditionalSpawningZoneInfluence).
pub(crate) struct Zonal {
    pub center: [i32; 3],
    pub radius: f64,
    pub what: What,
}

pub(crate) enum What {
    Habitat(Live),
    /// SaccharineLogSlatheredInfluence: `used` is its `activated`.
    Honey { log: [i32; 3], used: bool },
}

impl Zonal {
    pub fn applies(&self, p: [i32; 3]) -> bool {
        dist_i(p, self.center) <= self.radius
    }

    /// SpawningInfluence.affectSpawnable for a detail (`own`: this habitat injected it).
    pub fn allows(&self, own: bool, spawner: Spawner) -> bool {
        match &self.what {
            What::Habitat(h) => h.allows(own, spawner),
            What::Honey { .. } => true,
        }
    }

    /// SpawningInfluence.affectSpawn on a Pokémon just spawned as `entity` (saved after this).
    pub fn affect(&mut self, host: &mut dyn ServerHost, level: LevelRef, entity: u32, mon: &mut Pokemon) {
        let What::Honey { log, used } = &mut self.what else { return };
        if mon.aspects.iter().any(|a| a == HONEY_DRENCHED) || has_hidden_ability(mon) {
            return;
        }
        if rand_f() <= HIDDEN_ABILITY_CHANCE {
            hidden_ability(mon);
        }
        if !mon.shiny && rand(HONEY_SHINY_CHANCE) == 0 {
            mon.shiny = true;
        }
        if !is_alpha(mon) && rand(HONEY_ALPHA_CHANCE) == 0 {
            set_alpha(mon);
        }
        if *used {
            return;
        }
        let state = level.block_state(&*host, *log).and_then(|s| host.block_state_string(s)).unwrap_or_default();
        if state.starts_with(SLATHERED) {
            let facing = level.block_property(&*host, *log, "facing").unwrap_or_else(|| "north".into());
            let safe = safe_move(host, level, entity, mon, *log, &facing);
            if let Some(safe) = safe {
                if let Some(e) = host.entity(entity) {
                    let _ = e.teleport_to(host, [safe[0] as f64 + 0.5, safe[1] as f64, safe[2] as f64 + 0.5], None);
                }
            }
            crate::particles::honey::log_burst(host, level, *log, &facing, safe);
            let at = [log[0] as f64 + 0.5, log[1] as f64 + 0.5, log[2] as f64 + 0.5];
            level.play_sound(host, "minecraft:entity.player.burp", at, SoundSource::Neutral, 1.0, 1.0);
            if let Some(s) = host.block_state_id(LOG) {
                let _ = level.set_block(host, *log, s, mod_api::BlockUpdateFlags::NEIGHBORS | mod_api::BlockUpdateFlags::CLIENTS);
            }
        }
        mon.aspects.push(HONEY_DRENCHED.into());
        *used = true;
    }
}

fn rand_f() -> f64 {
    rand(1 << 24) as f64 / (1u32 << 24) as f64
}

/// rollAlpha / isAlpha (spawn/alpha.rs).
pub(crate) use super::alpha::is_alpha;

/// rollAlpha's Pokemon.isAlpha = true.
pub(crate) fn set_alpha(mon: &mut Pokemon) {
    let was = super::alpha::is_alpha(mon);
    super::alpha::set_alpha(mon, true);
    if !was {
        crate::ai::moveset::initialize_default(mon); // isAlpha = true; initializeMovesetFromDefault()
    }
}

/// The species' hidden abilities (fishing's species data: weight, EV yield, egg groups, hidden abilities).
pub(crate) fn hidden_abilities(species: &str) -> Vec<String> {
    crate::fishing::species_data(species).and_then(|d| d[3].as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// ability.priority !== Priority.LOWEST: the Pokémon already has its hidden ability.
fn has_hidden_ability(mon: &Pokemon) -> bool {
    hidden_abilities(&mon.species).iter().any(|a| *a == mon.ability)
}

/// FishingSpawnCause.alterHAAttempt: a random hidden ability, if the species has one.
pub(crate) fn hidden_ability(mon: &mut Pokemon) {
    let hidden = hidden_abilities(&mon.species);
    if !hidden.is_empty() {
        mon.set_ability(&hidden[rand(hidden.len() as u32) as usize]);
    }
}

fn step(facing: &str) -> [i32; 2] {
    match facing {
        "south" => [0, 1],
        "west" => [-1, 0],
        "east" => [1, 0],
        _ => [0, -1],
    }
}

/// attemptSafeMove / searchInHalfCircle: from the block the log faces, rings of growing radius in front of it, ten
/// blocks down each time, for a spot with room for the Pokémon on solid ground (on water if it is in water).
fn safe_move(host: &mut dyn ServerHost, level: LevelRef, entity: u32, mon: &Pokemon, log: [i32; 3], facing: &str) -> Option<[i32; 3]> {
    let in_water = host.entity(entity).and_then(|e| e.is_in_water(&*host)).unwrap_or(false);
    let aspects = mon.all_aspects();
    let (w, h) = crate::aspects::form(&mon.species, &aspects).map_or((0.6, 1.0), |f| ((f.hitbox[0] * f.base_scale) as f64, (f.hitbox[1] * f.base_scale) as f64));
    let d = step(facing);
    let origin = [log[0] + d[0], log[1], log[2] + d[1]];
    for radius in 0..=SAFE_BLOCK_SEARCH_DISTANCE {
        for down in 0..SAFE_BLOCK_SEARCH_DISTANCE {
            let c = [origin[0], origin[1] - down, origin[2]];
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    if dx * dx + dz * dz > radius * radius || dx * d[0] + dz * d[1] < 0 {
                        continue;
                    }
                    let p = [c[0] + dx, c[1], c[2] + dz];
                    let (x, z) = (p[0] as f64 + 0.5, p[2] as f64 + 0.5);
                    let bb = [x - w / 2.0, p[1] as f64, z - w / 2.0, x + w / 2.0, p[1] as f64 + h, z + w / 2.0];
                    if level.has_collisions(&*host, bb) != Some(false) {
                        continue;
                    }
                    let below = level.block(&*host, [p[0], p[1] - 1, p[2]]).map(|b| b.id(&*host)).unwrap_or_default();
                    let ok = if in_water { below == "minecraft:water" } else { !below.ends_with("air") && !below.is_empty() };
                    if ok {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

// ---- slathered logs (the saccharine_log_slathered POI) ----

/// (dimension, position) of every slathered log known, and whether it changed since the attachment was written.
type LogKey = (String, [i32; 3]);

#[derive(Default)]
struct Logs {
    known: Option<BTreeSet<LogKey>>,
    pending: Vec<(LogKey, bool)>,
    dirty: bool,
}

impl Logs {
    fn change(&mut self, key: LogKey, present: bool) {
        if let Some(set) = &mut self.known {
            self.dirty |= if present { set.insert(key) } else { set.remove(&key) };
        } else {
            self.pending.push((key, present));
        }
    }

    /// LogKey sorts by dimension, then X/Y/Z. Limit the scan before applying the spherical test.
    fn nearby(&self, dim: String, center: [i32; 3], radius: i32, mut visit: impl FnMut([i32; 3])) {
        let Some(set) = &self.known else { return };
        if set.is_empty() || radius < 0 {
            return;
        }
        let lo = (dim.clone(), [center[0].saturating_sub(radius), i32::MIN, i32::MIN]);
        let hi = (dim, [center[0].saturating_add(radius), i32::MAX, i32::MAX]);
        for (_, pos) in set.range(lo..=hi) {
            if dist_i(*pos, center) <= f64::from(radius) {
                visit(*pos);
            }
        }
    }

    fn load(&mut self, saved: BTreeSet<LogKey>) {
        self.known = Some(saved);
        for (key, present) in std::mem::take(&mut self.pending) {
            self.change(key, present);
        }
    }
}

static LOGS: Mutex<Logs> = Mutex::new(Logs { known: None, pending: Vec::new(), dirty: false });

static LOGS_SAVED: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "saccharine_log_slathered",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: false,
};

pub(crate) fn register(r: &mut dyn Registrar) {
    let key = r.block_key(SLATHERED);
    r.block_part(key, SlatheredLog);
}

struct SlatheredLog;

#[mod_api::horizon_part]
impl BlockPart for SlatheredLog {
    /// updatePOIOnBlockStateChange: a slathered log appearing or going.
    fn on_block_state_change(&self, side: LevelSide, ev: &mut OnBlockStateChangeEvent) {
        let LevelSide::Server(level) = side else { return };
        if ev.predicted {
            return;
        }
        let is = level.state_block(ev.new) == Some(SLATHERED);
        let was = level.state_block(ev.old) == Some(SLATHERED);
        if is == was {
            return;
        }
        let key = (ev.dimension.key().id().to_string(), [ev.pos.x, ev.pos.y, ev.pos.z]);
        LOGS.lock().unwrap().change(key, is);
    }
}

/// The server tick: the known logs loaded from the attachment once, written back when they changed.
/// shortcut: engine-blocked: one attachment on the server host's current level holds every dimension's logs (Holder::Level is
/// relative to it); upgrade to one per level when the host can name the level it writes.
pub(crate) fn tick(host: &mut dyn ServerHost) {
    let mut g = LOGS.lock().unwrap();
    if g.known.is_none() {
        let Ok(saved) = LOGS_SAVED.get_existing(&mut *host, Holder::Level) else { return };
        let saved = saved.unwrap_or_default();
        let mut set = BTreeSet::new();
        if let Some(Tag::List(list)) = saved.get(&"logs".into()) {
            for t in list.iter() {
                if let Tag::String(s) = t {
                    let s = s.to_string_lossy();
                    let mut it = s.rsplitn(4, ' ');
                    let (Some(z), Some(y), Some(x), Some(dim)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
                    if let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) {
                        set.insert((dim.to_owned(), [x, y, z]));
                    }
                }
            }
        }
        g.load(set);
    }
    if g.dirty {
        let mut c = Compound::new();
        c.insert("logs".into(), Tag::List(g.known.iter().flatten().map(|(d, p)| Tag::String(format!("{d} {} {} {}", p[0], p[1], p[2]).as_str().into())).collect()));
        if let Err(e) = LOGS_SAVED.set(&mut *host, Holder::Level, c) {
            eprintln!("[cobblemon] slathered logs not saved: {e:?}");
        } else {
            g.dirty = false;
        }
    }
}

pub(crate) fn stop(host: &mut dyn ServerHost) {
    tick(host);
    *LOGS.lock().unwrap() = Logs::default();
}

#[test]
fn logs_search_includes_edges_and_filters_dimension_and_diagonal() {
    let mut logs = Logs::default();
    logs.load(BTreeSet::from([
        ("a".into(), [-32, 0, 0]),
        ("a".into(), [32, 0, 0]),
        ("b".into(), [32, 0, 0]),
        ("a".into(), [32, 0, 1]),
        ("a".into(), [-33, 0, 0]),
        ("a".into(), [0, 0, 1_000_000]),
    ]));
    let mut hits = Vec::new();
    logs.nearby("a".into(), [0, 0, 0], 32, |p| hits.push(p));
    assert_eq!(hits, vec![[-32, 0, 0], [32, 0, 0]]);
}

#[test]
fn early_log_events_merge_with_saved_positions() {
    let mut logs = Logs::default();
    let a = ("a".to_string(), [1, 2, 3]);
    let b = ("b".to_string(), [1, 2, 3]);
    let c = ("b".to_string(), [4, 5, 6]);
    logs.change(a.clone(), false);
    logs.change(c.clone(), true);
    logs.load(BTreeSet::from([a, b.clone()]));
    assert!(logs.dirty);
    assert_eq!(logs.known.unwrap(), BTreeSet::from([b, c]));
}

/// SpawningInfluenceDetector.detectors over a zone centred on `center`: habitat blocks whose influential range for
/// `spawner` is above 0, and slathered logs within RANGE + the zone's diagonal.
pub(crate) fn detect(host: &dyn Host, level: LevelRef, center: [i32; 3], size: [i32; 3], spawner: Spawner) -> Vec<Zonal> {
    let dim = level.dimension().id(host).map(|d| d.as_str().to_owned()).unwrap_or_default();
    let mut out = vec![];
    // HabitatBlockDetector: RANGE 128 (or twice the zone), each block applying within its own range.
    let search = 128.max(size[0] * 2).max(size[1] * 2) as f64;
    for h in super::habitat::live(&dim) {
        let range = h.influential_range(spawner);
        if range > 0 && dist_i(h.pos, center) <= search {
            out.push(Zonal { center: h.pos, radius: if spawner == Spawner::Fishing { f64::INFINITY } else { range as f64 }, what: What::Habitat(h) });
        }
    }
    if spawner != Spawner::Fishing {
        let search = HONEY_RANGE + f64::from(size[0]).hypot(f64::from(size[2])).ceil() as i32;
        LOGS.lock().unwrap().nearby(dim, center, search, |log| {
            out.push(Zonal { center: log, radius: HONEY_RANGE as f64, what: What::Honey { log, used: false } });
        });
    }
    out
}

#[cfg(test)]
#[test]
fn honey_steps() {
    assert_eq!(step("south"), [0, 1]);
    assert_eq!(step("north"), [0, -1]);
    let mut p = crate::party::parse_properties("bulbasaur level=5").unwrap();
    set_alpha(&mut p);
    set_alpha(&mut p);
    assert!(is_alpha(&p) && p.aspects.iter().filter(|a| *a == crate::party::ALPHA_ASPECT).count() == 1);
}
