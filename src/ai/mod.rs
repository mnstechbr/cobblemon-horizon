//! The Pokémon brain: Cobblemon 1.8.4's behaviours/pokemon/auto (pokemon_core, pokemon_non_party,
//! pokemon_no_underwater, pokemon_owned, pokemon_herdable, pokemon_combat) and the behaviours they apply (wanders,
//! wanders_hover, wanders_water, panics, retaliates, floats, avoids_water, moves_to_water, pokemon_sleeps,
//! pokemon_follows_owner, pokemon_herds), run as their brain tasks in activity and priority order, over each
//! species' PokemonBehaviour (data.rs, tools/convert_behaviour.py).
//!
//! The entity is the wolf template: its goals go, vanilla ground navigation walks the walk targets, and this
//! module flies and swims the rest by velocity (OmniPathNavigation's air and water paths). Speeds are
//! PokemonMoveControl's: MOVEMENT_SPEED 0.7 (LivingEntity's default) x the target's speed modifier x the
//! medium's speed (walk/swim/fly) x 2.5. The brain's sleeping and flying states reach the renderer for the
//! SLEEP, HOVER and FLY poses (render::set_state).
//! The species-specific behaviours (item pickup, pokemon_fox, pokemon_bee, pokemon_eats_grass), alphas and
//! flee_nearest_hostile are in tasks.rs; moveset builders in moveset.rs.
//! Tasks run every server tick in their priority order as Brain.tick does; follow_walk_target keeps vanilla's
//! duration draw (MoveToTargetSink: 150-250 ticks, a path recheck every 20-39). No pasture tethering here
//! (pasture.rs).
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use mod_api::{BlockFace, EntityRef, GoalSpec, HostBlockStates, LevelRef, LightLayer, ServerHost, SupportType};
use serde_json::Value;

use crate::party::rand;

mod data;
pub mod moveset;
mod moveset_data;
mod tasks;
pub(crate) use tasks::register_food_particles;

// ---- species behaviour ----

fn behaviour(species: &str) -> Option<&'static Value> {
    static B: OnceLock<HashMap<String, Value>> = OnceLock::new();
    B.get_or_init(|| serde_json::from_str(data::BEHAVIOUR).unwrap_or_default()).get(species)
}

/// Use the same last matching form as the hitbox. Cosmetic aspects alone do not change the brain.
fn variants(species: &str) -> Option<&'static HashMap<String, Value>> {
    static FORMS: OnceLock<HashMap<String, HashMap<String, Value>>> = OnceLock::new();
    let forms = FORMS.get_or_init(|| serde_json::from_str(data::FORMS).unwrap_or_default());
    forms.get(species)
}

fn profile(species: &str, aspects: &[String], base: &'static Value) -> &'static Value {
    let Some(variants) = variants(species) else { return base };
    let Some(form) = crate::aspects::form(species, aspects) else { return base };
    let key = match form.aspects.as_slice() {
        [] => return base,
        [one] => return variants.get(*one).unwrap_or(base),
        many => many.join("+"),
    };
    variants.get(&key).unwrap_or(base)
}

fn flag(b: &Value, k: &str) -> bool {
    b[k].as_bool().unwrap_or(false)
}

/// A preset of the brain: the entity's custom behaviours (behaviouredit, behavioursAreCustom) when it has them,
/// else `auto`, the auto preset's condition (pokemon_core, _non_party, _owned, _herdable, _no_underwater, _combat).
fn on(b: &Value, preset: &str, auto: bool) -> bool {
    match b["cb"].as_array() {
        Some(l) => l.iter().any(|x| x == preset),
        None => auto,
    }
}

/// PokemonBrain.applyBrain with behavioursAreCustom: only the saved presets apply (ApplyBehaviours over them), the
/// species' own "ai" ones included only when listed; rest and herd data stay unused without their presets.
fn custom_view(b: &Value, list: &[String]) -> Value {
    let mut v = b.clone();
    let has = |p: &str| list.iter().any(|x| x == p);
    v["cb"] = list.into();
    v["ab"] = list.into();
    if !has("cobblemon:pokemon_sleeps") {
        v["r"] = Value::Null;
    }
    if !has("cobblemon:pokemon_herds") {
        v["h"] = Value::Null;
    }
    v
}

fn num(b: &Value, k: &str) -> f64 {
    b[k].as_f64().unwrap_or(0.0)
}

fn species_of(kind: &str) -> Option<&str> {
    kind.strip_prefix("cobblemon:").filter(|s| !s.starts_with("thrown_"))
}

pub(crate) fn pokemon_profile(p: &crate::party::Pokemon) -> &'static Value {
    let Some(base) = behaviour(&p.species) else { return &Value::Null };
    if variants(&p.species).is_none() { return base; }
    profile(&p.species, &p.all_aspects(), base)
}

/// Avoid an entity attachment read on every submerged tick for species
/// whose forms all share the same breathing rule.
pub fn breathes(kind: &str, aspects: impl FnOnce() -> Vec<String>) -> bool {
    let Some(species) = species_of(kind) else { return false };
    let Some(base) = behaviour(species) else { return false };
    let can = flag(base, "bu");
    if variants(species).is_some_and(|forms| forms.values().any(|b| flag(b, "bu") != can)) {
        return flag(profile(species, &aspects(), base), "bu");
    }
    can
}

fn rand_f() -> f64 {
    rand(1 << 24) as f64 / (1u32 << 24) as f64
}

/// `nextIntBetweenInclusive`.
fn between(lo: i32, hi: i32) -> i32 {
    if hi <= lo { lo } else { lo + rand((hi - lo + 1) as u32) as i32 }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// TimeRange.timeRanges (day 23460-12541 wraps midnight, as Cobblemon's TimeRange does).
fn in_times(times: &[Value], t: i64) -> bool {
    times.iter().filter_map(Value::as_str).any(|name| {
        let ranges: &[(i64, i64)] = match name {
            "any" => &[(0, 23999)],
            "day" => &[(23460, 23999), (0, 12541)],
            "night" => &[(12542, 23459)],
            "noon" => &[(5000, 6999)],
            "midnight" => &[(17000, 18999)],
            "dawn" => &[(22300, 23999), (0, 166)],
            "dusk" => &[(12000, 13800)],
            "twilight" => &[(12000, 13800), (22300, 23999), (0, 166)],
            "morning" => &[(0, 4999)],
            "afternoon" => &[(7000, 12039)],
            "predawn" => &[(22300, 23460)],
            _ => &[],
        };
        ranges.iter().any(|&(a, b)| (a..=b).contains(&t))
    })
}

// ---- brain state (memories) ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Activity {
    Idle,
    Panic,
    Fight,
    Sleeping,
    Herd,
    /// cobblemon:pokemon_pollination (pokemon_bee).
    Pollination,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Ground,
    Air,
    Water,
}

/// WALK_TARGET (a CobblemonWalkTarget): where, at what speed modifier, how close is close enough.
#[derive(Clone, Copy, Debug)]
struct Walk {
    pos: [f64; 3],
    speed: f64,
    within: f64,
    mode: Mode,
    started: bool,
    since: u64,
    /// Where it was at the last 10-tick check, to end a straight-line air/water walk that is blocked.
    last: [f64; 3],
    /// The run's end: Behavior's minRunTime + rand(max - min + 1), 150-250.
    until: u64,
}

struct Brain {
    species: String,
    profile: &'static Value,
    level: i32,
    owner: Option<u128>,
    set_up: bool,
    activity: Activity,
    walk: Option<Walk>,
    /// PATH_COOLDOWN's expiry tick.
    cooldown: u64,
    /// FollowWalkTargetTask.pathUpdateCountdownTicks: no new walk starts before this tick.
    walk_wait: u64,
    drowsy: bool,
    /// HURT_BY_ENTITY: attacker and expiry (vanilla's last hurt stays 100 ticks).
    hurt_by: Option<(u32, u64)>,
    /// AVOID_TARGET with expiry.
    avoid: Option<(u32, u64)>,
    /// ANGRY_AT with expiry (600 ticks, as StartAttacking's anger).
    angry: Option<(u32, u64)>,
    leader: Option<u32>,
    herd_size: u32,
    flying: bool,
    /// CircleAroundTask: degrees a tick and the tick it ends.
    circling: Option<(f32, u64)>,
    /// What the renderer was last told.
    shown: Option<u8>,
    /// Pokemon.isAlpha, read when the brain is set up.
    alpha: bool,
    /// The memories of tasks.rs' behaviours.
    x: tasks::Mem,
    /// The custom behaviours it was set up with (a new list remakes the brain, as updateBehaviours).
    custom: Option<Vec<String>>,
    /// The air or water walk's path (OmniPathNavigation), next node last.
    path: Vec<[i32; 3]>,
    /// The air melee's next allowed hit.
    swing: u64,
}

impl Brain {
    fn new(species: &str, owner: Option<u128>, profile: &'static Value) -> Self {
        Brain {
            profile, level: 0,
            species: species.into(), owner, set_up: false, activity: Activity::Idle, walk: None, cooldown: 0, walk_wait: 0, drowsy: false,
            hurt_by: None, avoid: None, angry: None, leader: None, herd_size: 0, flying: false, circling: None, shown: None,
            alpha: false, x: tasks::Mem::default(), custom: None, path: vec![], swing: 0,
        }
    }
}

static TICK: AtomicU64 = AtomicU64::new(0);
static BRAINS: Mutex<Option<HashMap<u32, Brain>>> = Mutex::new(None);
/// Sent-out Pokémon: entity to owner (party::sendout).
static OWNED: Mutex<Vec<(u32, u128)>> = Mutex::new(vec![]);
/// Hits since the last tick: (victim, attacker); the HurtBySensor reads them.
static HURT: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);
/// Pokémon a thrown ball hit this tick, with the thrower's entity (ThrownPokeballHitEvent).
static BALL_HITS: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);

fn brains<R>(f: impl FnOnce(&mut HashMap<u32, Brain>) -> R) -> R {
    f(BRAINS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// party::sendout: this entity is `owner`'s Pokémon now (is_in_party).
pub fn sent_out(entity: u32, owner: u128) {
    let mut o = OWNED.lock().unwrap();
    o.retain(|&(e, _)| e != entity);
    o.push((entity, owner));
}

/// A sent-out (owned) Pokémon.
pub fn owned(entity: u32) -> bool {
    OWNED.lock().unwrap().iter().any(|&(e, _)| e == entity)
}

pub fn left(entity: u32) {
    OWNED.lock().unwrap().retain(|&(e, _)| e != entity);
    brains(|m| m.remove(&entity));
}

/// living_damage_post: `victim` was hurt by `attacker` (0 when no entity).
pub fn hurt(victim: u32, attacker: u32) {
    HURT.lock().unwrap().push((victim, attacker));
}

/// The hit_by_pokeball entity callback (pokemon_gets_mad_at_thrower's onAdd binds get_mad_at_thrower to it).
pub fn hit_by_ball(pokemon: u32, thrower: u32) {
    BALL_HITS.lock().unwrap().push((pokemon, thrower));
}

/// PokemonEntity.isFlying: the brain has this Pokémon in flight.
pub fn flying(entity: u32) -> bool {
    brains(|m| m.get(&entity).is_some_and(|b| b.flying))
}

/// PokemonEntity.setFlying(true), from a dismount in the air.
pub fn set_flying(entity: u32) {
    brains(|m| m.get_mut(&entity).map(|b| b.flying = true));
}

/// Whether the brain has this Pokémon asleep (the SLEEP pose, and nothing else runs).
pub fn sleeping(entity: u32) -> bool {
    brains(|m| m.get(&entity).is_some_and(|b| b.activity == Activity::Sleeping))
}

// ---- world queries ----

pub(crate) struct W<'a> {
    pub(crate) host: &'a dyn ServerHost,
    pub(crate) level: LevelRef,
}

impl W<'_> {
    fn id(&self, p: [i32; 3]) -> String {
        self.level.block(self.host, p).map(|b| b.id(self.host)).unwrap_or_default()
    }
    fn air(&self, p: [i32; 3]) -> bool {
        let id = self.id(p);
        id.ends_with(":air") || id.ends_with("_air")
    }
    fn water(&self, p: [i32; 3]) -> bool {
        self.level.fluid_state(self.host, p).is_some_and(|f| f.amount > 0 && f.fluid.id(self.host).contains("water"))
    }
    fn fluid(&self, p: [i32; 3]) -> bool {
        self.level.fluid_state(self.host, p).is_some_and(|f| f.amount > 0)
    }
    /// Stands on it: a sturdy top face.
    fn solid(&self, p: [i32; 3]) -> bool {
        self.level.block_face_sturdy(self.host, p, BlockFace::Up, SupportType::Full).unwrap_or(false)
    }
    /// isPathfindable(LAND) for the space a mob takes: not solid and no fluid.
    fn open(&self, p: [i32; 3]) -> bool {
        !self.solid(p) && !self.fluid(p) && !self.id(p).contains("leaves")
    }
    /// WalkNodeEvaluator's WALKABLE, roughly: free feet and head over a floor.
    fn walkable(&self, p: [i32; 3], height: i32) -> bool {
        self.solid([p[0], p[1] - 1, p[2]]) && (0..height.max(1)).all(|dy| self.open([p[0], p[1] + dy, p[2]]))
    }
    /// The ground under `p`: blocks of air down to the first non-air (WanderTaskConfig.MAX_LOOK_DOWN_DISTANCE).
    fn altitude(&self, p: [i32; 3]) -> i32 {
        if !self.air(p) {
            return 0;
        }
        (1..=64).find(|d| !self.air([p[0], p[1] - d, p[2]])).unwrap_or(64)
    }
    fn light_emission(&self, p: [i32; 3]) -> i32 {
        self.level.block_state(self.host, p).and_then(|s| self.host.block_states().light_emission(s)).unwrap_or(0) as i32
    }
}

/// FlyNodeEvaluator / SwimNodeEvaluator + PathFinder, small: A* over the 26 neighbours of cells `ok` accepts,
/// no corner cutting, at most `max` cells visited. Ends at the visited cell nearest `to` when `to` is out of reach
/// (vanilla's partial path). Returned with the next node last; empty if `from` is already the best.
fn path3d(from: [i32; 3], to: [i32; 3], max: usize, ok: impl Fn([i32; 3]) -> bool) -> Vec<[i32; 3]> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let h = |p: [i32; 3]| (((p[0] - to[0]).pow(2) + (p[1] - to[1]).pow(2) + (p[2] - to[2]).pow(2)) as f64).sqrt();
    let key = |f: f64| Reverse((f * 1000.0) as i64);
    let mut came: HashMap<[i32; 3], ([i32; 3], f64)> = HashMap::from([(from, (from, 0.0))]);
    let mut open = BinaryHeap::from([(key(h(from)), from)]);
    let (mut best, mut seen) = (from, 0);
    while let Some((_, p)) = open.pop() {
        if h(p) < h(best) {
            best = p;
        }
        seen += 1;
        if p == to || seen > max {
            break;
        }
        let g = came[&p].1;
        for d in (0..27).map(|i| [i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1]).filter(|d| *d != [0; 3]) {
            let n = [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
            // every cell the step's box sweeps through is free
            let free = (0..8).all(|m| {
                let c = [p[0] + if m & 1 != 0 { d[0] } else { 0 }, p[1] + if m & 2 != 0 { d[1] } else { 0 }, p[2] + if m & 4 != 0 { d[2] } else { 0 }];
                c == p || ok(c)
            });
            let ng = g + ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f64).sqrt();
            if free && came.get(&n).is_none_or(|c| ng < c.1) {
                came.insert(n, (p, ng));
                open.push((key(ng + h(n)), n));
            }
        }
    }
    let mut out = vec![];
    let mut p = best;
    while p != from {
        out.push(p);
        p = came[&p].0;
    }
    out
}

pub(crate) fn block(p: [f64; 3]) -> [i32; 3] {
    [p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32]
}

pub(crate) fn center(p: [i32; 3]) -> [f64; 3] {
    [p[0] as f64 + 0.5, p[1] as f64, p[2] as f64 + 0.5]
}

/// LandRandomPos.getPos: a random standing spot within `h` blocks across and `v` up or down.
pub(crate) fn land_pos(w: &W, from: [f64; 3], h: i32, v: i32, height: i32) -> Option<[i32; 3]> {
    let b = block(from);
    for _ in 0..10 {
        let mut p = [b[0] + between(-h, h), b[1] + between(-v, v), b[2] + between(-h, h)];
        // settle on the surface: down through open space, up out of solid ground
        let mut n = 0;
        while w.open(p) && !w.solid([p[0], p[1] - 1, p[2]]) && n < 2 * v + 2 {
            p[1] -= 1;
            n += 1;
        }
        while !w.open(p) && n < 4 * v + 4 {
            p[1] += 1;
            n += 1;
        }
        if w.walkable(p, height) && !w.water(p) {
            return Some(p);
        }
    }
    None
}

/// HoverRandomPos.getPos then applyHeightConstraints: open air within reach, kept `min..=max` blocks over the ground.
fn hover_pos(w: &W, from: [f64; 3], h: i32, v: i32, min: i32, max: i32) -> Option<[i32; 3]> {
    let b = block(from);
    for _ in 0..10 {
        let p = [b[0] + between(-h, h), b[1] + between(-v, v), b[2] + between(-h, h)];
        if !w.open(p) {
            continue;
        }
        let alt = w.altitude(p);
        let p = if alt > max && max >= 0 {
            [p[0], p[1] - between(alt - max, alt - min), p[2]]
        } else if alt < min && min >= 0 {
            [p[0], p[1] + between(min - alt, max - alt), p[2]]
        } else {
            p
        };
        if w.open(p) {
            return Some(p);
        }
    }
    None
}

/// BehaviorUtils.getRandomSwimmablePos.
fn swim_pos(w: &W, from: [f64; 3], h: i32, v: i32) -> Option<[i32; 3]> {
    let b = block(from);
    (0..10).map(|_| [b[0] + between(-h, h), b[1] + between(-v, v), b[2] + between(-h, h)]).find(|&p| w.water(p))
}

/// The nearest of the positions in the box that `ok` accepts (`closestPosition`).
fn closest(from: [f64; 3], lo: [i32; 3], hi: [i32; 3], ok: impl Fn([i32; 3]) -> bool) -> Option<[i32; 3]> {
    let mut best: Option<([i32; 3], f64)> = None;
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let p = [x, y, z];
                let d = dist(center(p), from);
                if best.is_none_or(|(_, bd)| d < bd) && ok(p) {
                    best = Some((p, d));
                }
            }
        }
    }
    best.map(|(p, _)| p)
}

/// RegistryLikeCondition.fits: `#tag` or the id itself.
fn fits(cond: &Value, id: &str, in_tag: impl Fn(&str) -> bool) -> bool {
    let c = cond.as_str().unwrap_or("");
    c.strip_prefix('#').map_or(c == id, in_tag)
}

/// PokemonEntity.canSleepAt: the block's own light (getLightEmission), sky light, the block, biome, the fluid
/// above and the sky.
fn can_sleep_at(w: &W, r: &Value, p: [i32; 3], height: i32) -> bool {
    let light = w.light_emission(p);
    let range = |v: &Value| (v[0].as_i64().unwrap_or(0), v[1].as_i64().unwrap_or(15));
    let (lo, hi) = range(&r["l"]);
    let above = [p[0], p[1] + 1, p[2]];
    let list = |k: &str| r[k].as_array().cloned().unwrap_or_default();
    let (blocks, biomes, fluids) = (list("bl"), list("bi"), list("fl"));
    let sky_ok = r["s"].as_array().is_none() || {
        let (a, b) = range(&r["s"]);
        (a..=b).contains(&(w.level.brightness(w.host, LightLayer::Sky, p).unwrap_or(0) as i64))
    };
    let block = w.level.block(w.host, p);
    let block_ok = blocks.is_empty() || block.is_some_and(|b| {
        let id = b.id(w.host);
        blocks.iter().any(|c| fits(c, &id, |t| w.host.block_in_tag(b, t) == Some(true)))
    });
    let biome_ok = biomes.is_empty() || w.level.biome_at(w.host, p).is_some_and(|bi| {
        biomes.iter().any(|c| fits(c, &bi, |t| w.level.biome_in_tag(w.host, &bi, t) == Some(true)))
    });
    let fluid = w.level.fluid_state(w.host, above).filter(|f| f.amount > 0).map(|f| f.fluid.id(w.host));
    let fluid_ok = match &fluid {
        None => fluids.is_empty(),
        Some(id) => fluids.iter().any(|c| fits(c, id, |t| w.host.fluid_in_tag(id, t) == Some(true))),
    };
    let sees = w.level.can_see_sky(w.host, above).unwrap_or(false);
    (lo..=hi).contains(&(light as i64))
        && sky_ok
        && block_ok
        && biome_ok
        && fluid_ok
        && r["k"].as_bool().is_none_or(|k| k == sees)
        && w.walkable(above, height)
}

// ---- the tick ----

/// Every server tick: `wild` are the wild Pokémon entities (spawn), the sent-out ones come from `sent_out`.
pub fn tick(host: &mut dyn ServerHost, wild: &[u32]) {
    let now = TICK.fetch_add(1, Ordering::Relaxed) + 1;
    let owned = OWNED.lock().unwrap().clone();
    let mut map = brains(std::mem::take);
    let hurts = std::mem::take(&mut *HURT.lock().unwrap());
    let ball_hits = std::mem::take(&mut *BALL_HITS.lock().unwrap());
    let ids: Vec<(u32, Option<u128>)> = wild.iter().map(|&id| (id, None)).chain(owned.iter().map(|&(e, o)| (e, Some(o)))).collect();
    map.retain(|id, _| ids.iter().any(|(i, _)| i == id));
    OWNED.lock().unwrap().retain(|&(e, _)| host.entity(e).is_some());
    // DefendOwnerTask's sensor: who hurt each owner, as player entity ids.
    let owner_hurt: Vec<(u128, u32)> = owned.iter().filter_map(|&(_, o)| {
        let pid = host.player(o)?.entity().id();
        hurts.iter().find(|h| h.0 == pid && h.1 != 0).map(|h| (o, h.1))
    }).collect();
    for (id, owner) in ids {
        let Some(e) = host.entity(id) else { continue };
        let Some(kind) = e.kind(&*host).map(|k| k.id(&*host)) else { continue };
        let Some(species) = species_of(&kind).map(String::from) else { continue };
        let Some(base) = behaviour(&species) else { continue };
        let (aspects, level) = crate::render::published(host, id);
        let selected = profile(&species, &aspects, base);
        // The debug command caches a species-wide speed override. Keep the active form's other fields.
        let custom = crate::commands::tools::custom_behaviours(host, id);
        let mut view = custom.as_deref().map(|l| custom_view(selected, l));
        if let Some(speed) = crate::commands::dev::walk_speed(&species) {
            view.get_or_insert_with(|| selected.clone())["ws"] = speed.into();
        }
        let b = view.as_ref().unwrap_or(selected);
        let brain = map.entry(id).or_insert_with(|| Brain::new(&species, owner, selected));
        if brain.species != species || brain.owner != owner || brain.custom != custom || !std::ptr::eq(brain.profile, selected) {
            *brain = Brain::new(&species, owner, selected);
            brain.custom = custom;
        }
        if brain.set_up && brain.level != level && level > 0 {
            update_attributes(host, e);
        }
        brain.level = level;
        if !brain.set_up {
            brain.set_up = true;
            brain.alpha = aspects.iter().any(|a| a == "alpha");
            set_up(host, e, b, owner.is_some(), brain.alpha);
        }
        for &(_, attacker) in hurts.iter().filter(|h| h.0 == id) {
            if attacker != 0 {
                brain.hurt_by = Some((attacker, now + 100));
            }
        }
        // get_mad_at_thrower: angry_at the thrower for 30 seconds.
        if let Some(&(_, thrower)) = ball_hits.iter().find(|h| h.0 == id).filter(|_| on(b, "cobblemon:pokemon_gets_mad_at_thrower", false)) {
            brain.angry = Some((thrower, now + 600));
        }
        if let Some(&(_, attacker)) = owner_hurt.iter().find(|(o, _)| Some(*o) == owner) {
            if on(b, "cobblemon:defend_owner", flag(b, "do")) && host.player(owner.unwrap()).map(|p| p.entity().id()) != Some(attacker) {
                brain.angry = Some((attacker, now + 600));
            }
        }
        if crate::battle::entity_battling(id) || crate::capture::busy(id) {
            // DrowsySensor while battling: awake unless forced asleep (no sleep status out here).
            if brain.activity == Activity::Sleeping {
                wake(host, e, brain);
            }
            brain.walk = None;
            manage_flight_in_battle(host, e, b, brain);
        } else {
            think(host, e, b, brain, now);
        }
        let mut bits = (brain.activity == Activity::Sleeping) as u8 | (brain.flying as u8) << 1;
        // Only these three 1.8.4 posers test isInWaterOrRain. Piggyback on the pose change packet.
        if matches!(species.as_str(), "kingler" | "krabby" | "quaquaval")
            && let Some(level) = e.level(&*host)
            && level.is_raining(&*host) == Some(true)
            && let Some(pos) = e.position(&*host)
        {
            let feet = block(pos);
            let wet = |p| level.is_raining_at(&*host, p) == Some(true);
            if wet(feet) || e.bounding_box(&*host).is_some_and(|[_, hi]| {
                let top = [feet[0], hi[1].floor() as i32, feet[2]];
                top != feet && wet(top)
            }) {
                bits |= crate::render::IN_RAIN;
            }
        }
        if brain.shown != Some(bits) {
            brain.shown = Some(bits);
            crate::render::set_state(host, id, bits);
        }
    }
    // the herd: followers counted and leaders chosen from the other brains
    herd(host, &mut map, now);
    brains(|m| m.extend(map));
}

/// ManageFlightInBattleTask (pokemon_battles): a flier with three free blocks under it flies, and rises 0.2.
fn manage_flight_in_battle(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain) {
    let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { return };
    let p = block(pos);
    // isPathfindable(AIR): no full collision block
    let airborne = { let w = W { host: &*host, level }; (0..3).all(|d| !w.solid([p[0], p[1] - d, p[2]])) };
    if flag(b, "f") && !brain.flying && airborne {
        brain.flying = true;
        e.set_no_gravity(host, true);
        // navigation.moveTo(y + 0.2): the battle holds the mob still (NoAI), so it is placed there
        e.teleport_to(host, [pos[0], pos[1] + 0.2, pos[2]], None);
    }
}

/// PokemonServerDelegate.updateAttributes + updateHealth: hearts, armour and melee damage from the stats.
// shortcut: setup and level changes refresh the attributes. Reapplying on every tick would undo
// world damage unless HP-only changes are tracked separately from the entity's own hearts.
fn update_attributes(host: &mut dyn ServerHost, e: EntityRef) {
    let Some(p) = crate::party::entity_load(host, e.id()) else { return };
    let Some(l) = host.living(e) else { return };
    let st = p.stats();
    let max = match st[0] {
        0..=1 => 1.0,
        2..=11 => 6.0,
        hp => (hp as f64).powf(1.402).sqrt().round(),
    };
    let def = st[2] as f64;
    let armour = if def < 200.0 { 0.0 } else { ((def - 200.0) / 10.0).round().min(30.0) };
    let tough = if def < 300.0 { 0.0 } else { ((def - 300.0) / 7.5).round().min(20.0) };
    let atk = st[1] as f64;
    let dmg = if atk < 10.0 { 1.0 } else { (atk - 10.0).powf(0.875).sqrt().ceil().max(1.0) };
    if p.ability == "levitate" {
        l.set_attribute_base(host, "minecraft:gravity", 0.04);
    }
    l.set_attribute_base(host, "minecraft:max_health", max);
    l.set_attribute_base(host, "minecraft:armor", armour);
    l.set_attribute_base(host, "minecraft:armor_toughness", tough);
    l.set_attribute_base(host, "minecraft:attack_damage", dmg);
    let ratio = p.hp as f64 / p.max_hp().max(1) as f64;
    let health = if p.hp == 0 { 0.0 } else { (max * ratio).ceil() };
    if ratio.is_finite() {
        l.set_health(host, health as f32);
    }
}

/// PokemonServerDelegate.updatePathfindingPenalties permits wandering in lava only for lava breathers.
fn lava_malus(b: &Value) -> f32 {
    if !flag(b, "sl") { -1.0 } else if flag(b, "bl") { 0.0 } else { 12.0 }
}

/// The brain's configuration (BehaviourConfigurationContext.apply): the wolf's goals go; looking, floating and
/// melee stay as the vanilla goals Cobblemon's tasks match.
fn set_up(host: &mut dyn ServerHost, e: EntityRef, b: &Value, owned: bool, alpha: bool) {
    if let Some(l) = host.living(e) {
        l.set_attribute_base(host, "minecraft:movement_speed", 0.7);
        l.set_attribute_base(host, "minecraft:follow_range", 32.0);
    }
    update_attributes(host, e);
    let Some(mob) = host.mob(e) else { return };
    if !owned {
        // A server stop mid-battle saves the battle's NoAI with the mob (battle/wild.rs); a fresh wild one is never frozen.
        mob.set_no_ai(host, false);
    }
    for g in mob.goals(&*host).unwrap_or_default() {
        mob.remove_goal(host, g.id);
    }
    for g in mob.target_goals(&*host).unwrap_or_default() {
        mob.remove_target_goal(host, g.id);
    }
    // PokemonServerDelegate.updatePathfindingPenalties.
    let malus = |name: &str, v: f32| (mod_api::PathType::from_name(name), v);
    for (t, v) in [
        malus("LAVA", lava_malus(b)),
        malus("WATER", if flag(b, "bu") { 0.0 } else if flag(b, "sw") { 12.0 } else { -1.0 }),
        malus("WATER_BORDER", if flag(b, "sw") || flag(b, "al") || flag(b, "bu") { 6.0 } else { -1.0 }),
    ] {
        mob.set_pathfinding_malus(host, t, v);
    }
    if flag(b, "al") {
        mob.set_pathfinding_malus(host, mod_api::PathType::from_name("WALKABLE"), 12.0);
    }
    if flag(b, "w") && flag(b, "f") {
        mob.set_pathfinding_malus(host, mod_api::PathType::from_name("WALKABLE"), 0.0);
    }
    // floats (pokemon_no_underwater): set_can_float, a water malus of 16 and stay_afloat.
    if on(b, "cobblemon:floats", !flag(b, "bu")) {
        mob.set_can_float(host, true);
        if on(b, "cobblemon:floats", !flag(b, "ww")) {
            mob.set_pathfinding_malus(host, mod_api::PathType::from_name("WATER"), 16.0);
        }
    } else if b["cb"].is_array() {
        // floats' onRemove (a remade brain without it): vanilla's WATER malus 8.
        mob.set_can_float(host, false);
        mob.set_pathfinding_malus(host, mod_api::PathType::from_name("WATER"), 8.0);
    }
    // pokemon_bee: a LEAVES malus of 4; its onRemove puts back the one saved, vanilla's -1.
    if tasks::is_bee(b) {
        mob.set_pathfinding_malus(host, mod_api::PathType::from_name("LEAVES"), 4.0);
    } else if b["cb"].is_array() {
        mob.set_pathfinding_malus(host, mod_api::PathType::from_name("LEAVES"), -1.0);
    }
    // retaliates / defend_owner with fights_melee (pokemon_combat): the melee the brain's attack target drives.
    // retaliates is applied to wild alphas too (pokemon_non_party: will_defend_self || is_alpha).
    let fights = if owned { on(b, "cobblemon:defend_owner", flag(b, "do")) } else { on(b, "cobblemon:retaliates", flag(b, "ds") || alpha) };
    // a flier that can't walk chases in the air instead (think's air melee), as PokemonMoveControl flies it
    if fights && on(b, "cobblemon:fights_melee", flag(b, "fm")) && !(flag(b, "f") && !flag(b, "w")) {
        mob.add_goal(host, 2, &GoalSpec::MeleeAttack { speed: 1.2, follow_unseen: false });
    }
    // looks_around: look_at_entities (15 blocks) and the idle glances.
    if on(b, "cobblemon:looks_around", flag(b, "lk")) {
        mob.add_goal(host, 8, &GoalSpec::LookAtPlayer { range: 15.0, probability: 1.0, only_horizontal: false, mobs: true, only: None });
        mob.add_goal(host, 9, &GoalSpec::RandomLookAround);
    }
    e.set_no_gravity(host, flag(b, "f") && !flag(b, "w"));
}

fn wake(host: &mut dyn ServerHost, e: EntityRef, brain: &mut Brain) {
    brain.activity = Activity::Idle;
    if let Some(m) = host.mob(e) {
        let _ = m.set_ai_paused(host, false);
    }
}

fn alive(host: &dyn ServerHost, id: u32) -> Option<EntityRef> {
    host.entity(id).filter(|e| host.living(*e).and_then(|l| l.health(host)).is_some_and(|h| h > 0.0))
}

/// The medium's speed (PokemonMoveControl: walk, swim or fly speed x 2.5) x MOVEMENT_SPEED 0.7 is applied by the
/// mob for ground paths; air and water moves here use it as blocks a tick.
fn medium(b: &Value, mode: Mode) -> f64 {
    2.5 * match mode {
        Mode::Ground => num(b, "ws"),
        Mode::Water => num(b, "ss"),
        Mode::Air => num(b, "fs"),
    }
}

/// Sets WALK_TARGET, choosing how it is reached: through the air for fliers going up (or that can't walk),
/// through water for swimmers in it, else on foot.
fn set_walk(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, target: [f64; 3], speed: f64, within: f64, now: u64) {
    let in_water = e.is_in_water(&*host) == Some(true);
    let tb = block(target);
    let Some(level) = e.level(&*host) else { return };
    let (alt, water) = { let w = W { host: &*host, level }; (w.altitude(tb), w.water(tb)) };
    let mode = if flag(b, "f") && (!flag(b, "w") || brain.flying || alt > 1) {
        Mode::Air
    } else if in_water && flag(b, "sw") && water {
        Mode::Water
    } else {
        Mode::Ground
    };
    brain.walk = Some(Walk { pos: target, speed, within, mode, started: false, since: now, until: 0, last: [f64::MAX; 3] });
    if let Some(m) = host.mob(e) {
        m.look_at(host, [target[0], target[1] + 1.0, target[2]]);
    }
}

/// follow_walk_target (core): paths on foot; flies and swims straight at the target.
/// FollowWalkTargetTask.hasReached: the block distance (manhattan) within closeEnoughDist.
fn reached(pos: [f64; 3], target: [f64; 3], within: f64) -> bool {
    let (a, t) = (block(pos), block(target));
    (0..3).map(|i| (a[i] - t[i]).abs()).sum::<i32>() as f64 <= within
}

fn follow_walk(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(mut walk) = brain.walk else { return };
    let starting = !walk.started;
    if starting {
        if now < brain.walk_wait {
            return;
        }
        if reached(pos, walk.pos, walk.within) {
            brain.walk = None;
            return;
        }
        walk.since = now;
        walk.until = now + 150 + rand(101) as u64;
        walk.started = true;
    }
    let arrived = reached(pos, walk.pos, walk.within);
    let done = match walk.mode {
        Mode::Ground => {
            let Some(m) = host.mob(e) else { return };
            if starting {
                if !m.move_to(host, walk.pos, walk.speed * medium(b, Mode::Ground)) {
                    brain.walk = None;
                    brain.walk_wait = now + 20 + rand(20) as u64;
                    return;
                }
            }
            arrived || (now > walk.since + 5 && m.is_done(&*host) != Some(false)) || now > walk.until
        }
        mode => {
            if mode == Mode::Air && !brain.flying {
                brain.flying = true;
                e.set_no_gravity(host, true);
            }
            if starting {
                let Some(level) = e.level(&*host) else { return };
                let w = W { host: &*host, level };
                let tall = e.dimensions(&*host).map_or(1, |d| d[1].ceil() as i32).max(1);
                let fits = |c: [i32; 3]| match mode {
                    Mode::Water => !w.solid(c) && w.water(c),
                    _ => (0..tall).all(|dy| w.open([c[0], c[1] + dy, c[2]])),
                };
                brain.path = path3d(block(pos), block(walk.pos), 400, fits);
            }
            // steer at the next path node (the last one is the target itself)
            while brain.path.len() > 1 && dist(center(*brain.path.last().unwrap()), pos) < 0.8 {
                brain.path.pop();
            }
            let aim = if brain.path.len() > 1 { center(*brain.path.last().unwrap()) } else { walk.pos };
            let d = dist(aim, pos);
            let step = (0.7 * walk.speed * medium(b, mode)).min(d);
            let v = [aim[0] - pos[0], aim[1] - pos[1], aim[2] - pos[2]];
            let n = d.max(1e-6);
            e.set_rotation(host, (-v[0]).atan2(v[2]).to_degrees() as f32, 0.0);
            e.set_velocity(host, [v[0] / n * step, v[1] / n * step, v[2] / n * step]);
            if arrived {
                e.set_velocity(host, [0.0; 3]);
            }
            // a walk that stops moving (blocked, or a partial path's end) ends so a new target is picked
            let stuck = (now - walk.since) % 10 == 0 && dist(walk.last, pos) < 0.1;
            if (now - walk.since) % 10 == 0 {
                walk.last = pos;
            }
            arrived || stuck || now > walk.until
        }
    };
    if done {
        // the countdown drawn when the task started runs once it stops
        brain.walk_wait = now + 20 + rand(20) as u64;
    }
    brain.walk = if done { None } else { Some(walk) };
}

fn think(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, now: u64) {
    let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { return };
    let w = W { host: &*host, level };
    let height = e.dimensions(&*host).map_or(1, |d| d[1].ceil() as i32);
    let width = e.dimensions(&*host).map_or(0.6, |d| d[0]);
    let in_water = e.is_in_water(&*host) == Some(true);
    let eye = e.eye_height(&*host).unwrap_or(0.5);
    let submerged = w.water(block([pos[0], pos[1] + eye, pos[2]]));
    let party = brain.owner.is_some();
    let on_ground = e.on_ground(&*host) == Some(true);
    drop(w);

    // memories expire
    brain.hurt_by = brain.hurt_by.filter(|h| h.1 > now && alive(host, h.0).is_some());
    brain.avoid = brain.avoid.filter(|a| a.1 > now);
    // stop_being_angry_if_attacker_dead
    brain.angry = brain.angry.filter(|a| a.1 > now && alive(host, a.0).is_some());

    // ---- core ----
    let retaliates = !party && on(b, "cobblemon:retaliates", flag(b, "ds") || brain.alpha);
    if retaliates {
        // get_angry_at_attacker
        if let Some((attacker, _)) = brain.hurt_by {
            if brain.angry.is_none_or(|a| a.0 != attacker) {
                brain.angry = Some((attacker, now + 600));
            }
        }
    }
    brain.x.prey = b.get("target_magikarp").and_then(Value::as_f64)
        .and_then(|range| tasks::target_magikarp(&*host, e, brain, pos, now, range));
    // Explicit anger takes precedence over target_entity.
    if let Some(m) = host.mob(e) {
        let target = brain.angry.map(|a| a.0).or(brain.x.prey).and_then(|id| alive(host, id)).and_then(|t| host.living(t));
        if target.map(|t| t.entity().id()) != m.target(&*host).map(|t| t.entity().id()) {
            m.set_target(host, target);
        }
        // MeleeAttackGoal for a pure flier: fly at the target (repathed every 20 ticks), hit within reach every 20.
        let fighter = if party { on(b, "cobblemon:defend_owner", flag(b, "do")) } else { retaliates };
        if let (Some(t), true) = (target, fighter && flag(b, "f") && !flag(b, "w") && on(b, "cobblemon:fights_melee", flag(b, "fm"))) {
            if let Some(tp) = t.entity().position(&*host) {
                let aim = [tp[0], tp[1] + 0.5, tp[2]];
                if brain.walk.is_none_or(|w| now >= w.since + 20) {
                    brain.walk = None;
                    set_walk(host, e, b, brain, aim, 1.2, 1.0, now);
                }
                let reach = width + t.entity().dimensions(&*host).map_or(0.6, |d| d[0]) + 0.5;
                if dist(aim, pos) <= reach && now >= brain.swing {
                    brain.swing = now + 20;
                    let dmg = host.living(e).and_then(|l| l.attribute_value(&*host, "minecraft:attack_damage")).unwrap_or(1.0);
                    t.entity().hurt(host, "minecraft:mob_attack", dmg as f32, Some(e), Some(e));
                }
            }
        }
    }
    // stay_afloat (floats): swim up out of water 80% of ticks.
    if in_water && on(b, "cobblemon:floats", !flag(b, "bu")) && rand_f() < 0.8 {
        if let Some(m) = host.mob(e) {
            m.jump(host);
        }
    }
    // A flier that can walk drops back to the ground once it has nowhere to fly to.
    if brain.flying && brain.walk.is_none() && flag(b, "w") {
        if on_ground || in_water {
            brain.flying = false;
            e.set_no_gravity(host, false);
        } else {
            e.set_velocity(host, [0.0, -0.08, 0.0]);
        }
    }
    follow_walk(host, e, b, brain, pos, now);

    // DrowsySensor, once a second
    if now % 20 == 0 {
        if let Some(r) = b["r"].as_object() {
            let t = level.day_time(&*host).unwrap_or(0).rem_euclid(24000);
            let times = r.get("t").and_then(Value::as_array).cloned().unwrap_or_default();
            let should = brain.hurt_by.is_none() && in_times(&times, t) && brain.angry.is_none();
            let (drowsy, rouse) = (r.get("d").and_then(Value::as_f64).unwrap_or(0.0), r.get("u").and_then(Value::as_f64).unwrap_or(0.0));
            if !brain.drowsy && should && rand_f() < drowsy {
                brain.drowsy = true;
            } else if brain.drowsy && (!should || rand_f() < rouse) {
                brain.drowsy = false;
            }
        }
    }

    tasks::sense(host, e, b, brain, pos, now);

    match brain.activity {
        Activity::Pollination => {
            tasks::pollination(host, e, b, brain, pos, now);
        }
        Activity::Sleeping => {
            // wake_up
            if !brain.drowsy {
                wake(host, e, brain);
            }
        }
        Activity::Fight => {
            // switch_from_fight
            if brain.angry.is_none() && brain.x.prey.is_none() {
                brain.activity = Activity::Idle;
            }
        }
        Activity::Panic => {
            panic(host, e, b, brain, pos, height, now);
        }
        Activity::Herd => {
            // switch_from_herd
            if brain.leader.is_none() {
                brain.activity = Activity::Idle;
            } else {
                // 2: eat_grass (pokemon_eats_grass adds it to the herd activity too)
                if !party && tasks::eats_grass(b) {
                    tasks::eat_grass(host, e, brain, pos, now);
                }
                follow_leader(host, e, b, brain, pos, now);
            }
        }
        Activity::Idle => {
            idle(host, e, b, brain, pos, height, width, in_water, submerged, now);
        }
    }
}

/// The idle activity's tasks by priority.
#[allow(clippy::too_many_arguments)]
fn idle(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], height: i32, width: f64, in_water: bool, submerged: bool, now: u64) {
    let Some(level) = e.level(&*host) else { return };
    let party = brain.owner.is_some();
    let panics = !party && on(b, "cobblemon:panics", flag(b, "fl") && !flag(b, "ds"));
    let cool = brain.cooldown <= now;
    // 0: flee_attacker (panics)
    if panics {
        if let Some((attacker, _)) = brain.hurt_by {
            if brain.avoid.is_none_or(|a| a.0 != attacker) {
                brain.avoid = Some((attacker, now + 600));
            }
        }
    }
    // 7: hate_entity (zangoose, seviper); angry at once, so it switches to fight below
    if brain.angry.is_none() {
        tasks::hate_entity(host, e, b, brain, pos, now);
    }
    // 1: switch_to_fight (retaliates)
    if (brain.angry.is_some() || brain.x.prey.is_some()) && (party && on(b, "cobblemon:defend_owner", flag(b, "do")) || !party && on(b, "cobblemon:retaliates", flag(b, "ds") || brain.alpha)) {
        brain.activity = Activity::Fight;
        return;
    }
    // 0-2: pokemon_bee's switch to pollination; item pickup, pokemon_fox and eat_grass
    if tasks::idle(host, e, b, brain, pos, now) {
        return;
    }
    // 2: point_to_spawn (Nosepass).
    if brain.walk.is_none() && brain.custom.is_none() && flag(b, "point_to_spawn") {
        tasks::point_to_spawn(host, e, level, pos[1]);
    }
    let no_underwater = on(b, "cobblemon:avoids_water", !flag(b, "bu") && !flag(b, "ww"));
    // 3: move_into_fluid (moves_to_water)
    if !party && on(b, "cobblemon:moves_to_water", flag(b, "al") && flag(b, "sw")) && brain.walk.is_none() && cool && !in_water {
        brain.cooldown = now + 100;
        let w = W { host: &*host, level };
        let (bp, size) = (block(pos), width.ceil() as i32);
        let t = closest(pos, [bp[0] - 8, bp[1] - 8, bp[2] - 8], [bp[0] + 8, bp[1] + 8, bp[2] + 8], |p| {
            (0..size).all(|dx| (-1..height.max(1) - 1).all(|dy| (0..size).all(|dz| w.water([p[0] + dx, p[1] + dy, p[2] + dz]))))
        });
        drop(w);
        if let Some(t) = t {
            set_walk(host, e, b, brain, center(t), 0.5, 0.0, now);
        }
    }
    // 4: find_air (avoids_water)
    if no_underwater && brain.walk.is_none() && brain.cooldown <= now && submerged {
        brain.cooldown = now + 20;
        let w = W { host: &*host, level };
        let bp = block(pos);
        let t = closest(pos, [bp[0] - 4, bp[1] - 1, bp[2] - 4], [bp[0] + 4, bp[1] + 8, bp[2] + 4], |p| {
            let above = [p[0], p[1] + 1, p[2]];
            !w.fluid(above) && w.open(above) && !w.open(p)
        });
        drop(w);
        if let Some(t) = t {
            set_walk(host, e, b, brain, center([t[0], t[1] + 1, t[2]]), 0.35, 0.0, now);
        }
    }
    // 4: move_to_owner (pokemon_follows_owner)
    if let Some(owner) = brain.owner.filter(|_| on(b, "cobblemon:pokemon_follows_owner", true)) {
        move_to_owner(host, e, b, brain, owner, pos, width, height, now);
    }
    // 5: go_to_land (avoids_water)
    if no_underwater && brain.walk.is_none() && brain.cooldown <= now && in_water {
        brain.cooldown = now + 40;
        let w = W { host: &*host, level };
        let bp = block(pos);
        let wide = width.floor() as i32;
        let safe = |p: [i32; 3]| (0..=wide).all(|dx| (0..=wide).all(|dz| {
            let q = [p[0] + dx, p[1], p[2] + dz];
            !w.fluid([q[0], q[1] + 1, q[2]]) && (w.solid(q) || flag(b, "f")) && (1..=height.max(1)).all(|dy| w.open([q[0], q[1] + dy, q[2]]))
        }));
        let t = closest(pos, [bp[0] - 8, bp[1], bp[2] - 8], [bp[0] + 8, bp[1] + 2, bp[2] + 8], safe);
        drop(w);
        if let Some(t) = t {
            set_walk(host, e, b, brain, center([t[0], t[1] + 1, t[2]]), 0.35, 0.0, now);
        }
    }
    // 5: find_resting_place / go_to_sleep (pokemon_sleeps)
    if let Some(r) = b.get("r").filter(|r| r.is_object()) {
        let bp = block(pos);
        if !party && brain.drowsy && brain.walk.is_none() && brain.cooldown <= now {
            brain.cooldown = now + 80;
            // AABB.ofSize(position, 16, 5, 16)
            let w = W { host: &*host, level };
            let t = closest(pos, [bp[0] - 8, bp[1] - 2, bp[2] - 8], [bp[0] + 8, bp[1] + 2, bp[2] + 8], |p| can_sleep_at(&w, r, p, height));
            drop(w);
            // shortcut: the walk target is the spot itself, not FindRestingPlaceTask's block below it (that one sinks the target into the floor).
            if let Some(t) = t.filter(|t| [t[0], t[1] + 1, t[2]] != bp) {
                set_walk(host, e, b, brain, center([t[0], t[1] + 1, t[2]]), 0.3, 1.0, now);
            }
        }
        // party Pokémon sleep only from a sleep status (onlyFromStatus), which the field never gives here.
        let fits = !party && brain.drowsy && brain.walk.is_none() && can_sleep_at(&W { host: &*host, level }, r, [bp[0], bp[1] - 1, bp[2]], height);
        if fits {
            if let Some(m) = host.mob(e) {
                m.stop(host);
                let _ = m.set_ai_paused(host, true);
            }
            e.set_velocity(host, [0.0; 3]);
            brain.activity = Activity::Sleeping;
            return;
        }
    }
    // 7: wander / wanders_hover / water_wander (pokemon_non_party); pokemon_wander_control's allowances.
    if !party {
        // a swimmer under water wanders by water_wander, and avoids_land species never pick a land spot
        let underwater_ok = !submerged || (flag(b, "bu") && !flag(b, "sw"));
        if on(b, "cobblemon:wanders", flag(b, "w")) && !flag(b, "al") && brain.walk.is_none() && brain.cooldown <= now && underwater_ok && rand_f() <= 1.0 / 120.0 {
            brain.cooldown = now + 100;
            let t = (0..4).find_map(|_| land_pos(&W { host: &*host, level }, pos, 10, 5, height));
            if let Some(t) = t {
                set_walk(host, e, b, brain, center(t), 0.35, 0.0, now);
            }
        }
        if on(b, "cobblemon:wanders_hover", flag(b, "f")) && brain.walk.is_none() && brain.cooldown <= now && rand_f() <= 1.0 / 120.0 {
            brain.cooldown = now + 100;
            let lo = b["hover"][0].as_i64().unwrap_or(0) as i32;
            let hi = b["hover"][1].as_i64().unwrap_or(6) as i32;
            let t = (0..4).find_map(|_| hover_pos(&W { host: &*host, level }, pos, 10, 5, lo, hi));
            if let Some(t) = t {
                set_walk(host, e, b, brain, center(t), 0.35, 0.0, now);
            }
        }
        if on(b, "cobblemon:wanders_water", flag(b, "sw") && !flag(b, "aw")) && in_water && brain.walk.is_none() && rand_f() <= 1.0 / 60.0 {
            brain.cooldown = now + 100;
            let required = (0.5 + e.eye_height(&*host).unwrap_or(0.5)).ceil() as i32;
            let w = W { host: &*host, level };
            let t = (0..4).find_map(|_| swim_pos(&w, pos, 10, 7)).and_then(|mut p| {
                // deep enough that it doesn't leave the water
                let mut depth = 1;
                while w.water([p[0], p[1] + depth, p[2]]) && depth < 64 {
                    depth += 1;
                }
                while depth < required && w.water([p[0], p[1] - 1, p[2]]) {
                    p[1] -= 1;
                    depth += 1;
                }
                (depth >= required).then(|| [p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5])
            });
            drop(w);
            if let Some(t) = t {
                set_walk(host, e, b, brain, t, 0.35, 0.0, now);
            }
        }
    }
    // 9: switch_to_herd
    if brain.leader.is_some() {
        brain.activity = Activity::Herd;
        brain.herd_size = 0;
        return;
    }
    // 9: fly_in_circles (wanders_water): swimming or floating with nowhere to go, it circles.
    if !party && on(b, "cobblemon:wanders_water", flag(b, "sw") && !flag(b, "aw")) && in_water && brain.walk.is_none() {
        let (deg, until) = *brain.circling.get_or_insert_with(|| {
            let d = rand_f() as f32 * 1.0;
            (if rand(2) == 0 { -d } else { d }, now + between(60, 180) as u64)
        });
        if now < until {
            let yaw = e.rotation(&*host).map_or(0.0, |r| r[0]) + deg;
            e.set_rotation(host, yaw, 0.0);
            // banking: travel(0, 0, 2.3 x medium) under water's 0.02 thrust and 0.8 drag
            let speed = 0.1 * 2.3 * medium(b, Mode::Water) * 0.35;
            let r = (yaw as f64).to_radians();
            e.set_velocity(host, [-r.sin() * speed, 0.0, r.cos() * speed]);
        } else {
            brain.circling = None;
        }
    } else {
        brain.circling = None;
    }
    // 10: switch_to_panic_when_hurt (panics)
    if panics && brain.hurt_by.is_some() {
        if let Some(m) = host.mob(e) {
            m.stop(host);
        }
        brain.walk = None;
        brain.activity = Activity::Panic;
    }
}

/// The panic activity (panics): flee the attacker, walk away from it, wander quickly; idle again once nothing is avoided.
fn panic(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], height: i32, now: u64) {
    if let Some((attacker, _)) = brain.hurt_by {
        if brain.avoid.is_none_or(|a| a.0 != attacker) {
            brain.avoid = Some((attacker, now + 600));
        }
    }
    let Some((avoid, _)) = brain.avoid else {
        brain.activity = Activity::Idle;
        return;
    };
    let Some(level) = e.level(&*host) else { return };
    // 1: flee_nearest_hostile
    tasks::flee_hostile(host, e, b, brain, pos, height, now);
    // 2: walk_away_from_avoid_target: SetWalkTargetAwayFrom(HURT_BY_ENTITY, 0.7, 9)
    let from = brain.hurt_by.and_then(|h| host.entity(h.0)).and_then(|a| a.position(&*host));
    if let (Some(from), None) = (from, brain.walk) {
        if dist(from, pos) < 9.0 {
            walk_away(host, e, b, brain, pos, from, 0.7, height, now);
        }
    }
    // 3: wander, speed flee_speed_multiplier 0.5, 4 blocks around
    if brain.walk.is_none() && !flag(b, "al") {
        let t = land_pos(&W { host: &*host, level }, pos, 4, 4, height);
        if let Some(t) = t {
            set_walk(host, e, b, brain, center(t), 0.5, 0.0, now);
        }
    }
    let _ = avoid;
}

/// SetWalkTargetAwayFrom's walk: a standing spot ten blocks on from `pos`, directly away from `from`.
#[allow(clippy::too_many_arguments)]
fn walk_away(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], from: [f64; 3], speed: f64, height: i32, now: u64) {
    let Some(level) = e.level(&*host) else { return };
    if flag(b, "al") {
        return;
    }
    let away = [pos[0] - from[0], pos[2] - from[2]];
    let n = (away[0] * away[0] + away[1] * away[1]).sqrt().max(1e-6);
    let aim = [pos[0] + away[0] / n * 10.0, pos[1], pos[2] + away[1] / n * 10.0];
    let t = (0..4).find_map(|_| land_pos(&W { host: &*host, level }, aim, 6, 7, height));
    if let Some(t) = t {
        set_walk(host, e, b, brain, center(t), speed, 0.0, now);
    }
}

/// MoveToOwnerTask (pokemon_follows_owner for a party Pokémon: teleport past 32, walk at 0.4 past 5).
#[allow(clippy::too_many_arguments)]
fn move_to_owner(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, owner: u128, pos: [f64; 3], width: f64, height: i32, now: u64) {
    let Some(player) = host.player(owner) else { return };
    let Some(op) = player.entity().position(&*host) else { return };
    let (Some(ol), Some(level)) = (player.entity().level(&*host), e.level(&*host)) else { return };
    if ol.dimension().id(&*host) != level.dimension().id(&*host) {
        return;
    }
    let can_move = flag(b, "w") || flag(b, "sw") || flag(b, "sl") || flag(b, "f");
    let (teleport, max) = (32.0, if can_move { 5.0 } else { 99999.0 });
    let r = width / 2.0;
    let d = dist(op, pos) - r;
    if d > teleport {
        // tryTeleport: ten random spots around the owner, not right next to them
        let w = W { host: &*host, level };
        let ob = block(op);
        let spot = (0..10).map(|_| [ob[0] + between(-3, 3), ob[1] + between(-1, 1), ob[2] + between(-3, 3)])
            .find(|p| !((p[0] as f64 - op[0]).abs() < 2.0 && (p[2] as f64 - op[2]).abs() < 2.0) && w.walkable(*p, height));
        drop(w);
        if let Some(p) = spot {
            e.teleport_to(host, center(p), None);
            if let Some(m) = host.mob(e) {
                m.stop(host);
            }
            brain.walk = None;
        }
    } else if d > max && brain.walk.is_none() && brain.cooldown <= now {
        brain.cooldown = now + 60;
        let within = (4.0f64.max(r.ceil()) - 1.0).max(0.0);
        set_walk(host, e, b, brain, op, 0.4, within, now);
    }
}

// ---- herds (pokemon_herds, pokemon_herdable) ----

/// HerdBehaviour.bestMatchLeader: the tier of the best definition that tolerates this leader (0: none), and its
/// follow distance.
fn best_match(b: &Value, my_level: i32, leader: &crate::party::Pokemon) -> Option<(i64, [f64; 2])> {
    let h = &b["h"];
    let mut best: Option<(i64, [f64; 2])> = None;
    let default = [h["d"][0].as_f64().unwrap_or(4.0), h["d"][1].as_f64().unwrap_or(8.0)];
    for l in h["l"].as_array().into_iter().flatten() {
        let (props, tier, ignores) = (l[0].as_str().unwrap_or(""), l[1].as_i64().unwrap_or(0), l[2].as_bool().unwrap_or(false));
        // ToleratedHerdLeader.pokemon: the full PokemonProperties against the leader.
        if crate::properties::Properties::parse(props).matches(leader) && (ignores || my_level <= leader.level as i32) && best.is_none_or(|(t, _)| tier >= t) {
            let d = l[3].as_array().map_or(default, |d| [d[0].as_f64().unwrap_or(4.0), d[1].as_f64().unwrap_or(8.0)]);
            best = Some((tier, d));
        }
    }
    best
}

/// count_followers, find_herd_leader and maintain_herd_leader over every brain; the leader's walk is followed in
/// `follow_leader`.
fn herd(host: &mut dyn ServerHost, map: &mut HashMap<u32, Brain>, now: u64) {
    let info: HashMap<u32, (&'static Value, i32, [f64; 3])> = map.iter().filter_map(|(&id, br)| {
        let e = host.entity(id)?;
        Some((id, (br.profile, br.level, e.position(&*host)?)))
    }).collect();
    // count_followers, every 10 ticks
    if now % 10 == 0 {
        let counts: HashMap<u32, u32> = map.values().filter_map(|b| b.leader).fold(HashMap::new(), |mut m, l| { *m.entry(l).or_default() += 1; m });
        for (id, b) in map.iter_mut() {
            if b.leader.is_none() {
                b.herd_size = counts.get(id).copied().unwrap_or(0);
            }
        }
    }
    // find_herd_leader (checkTicks 20) / maintain_herd_leader (60): the candidates' Pokémon, loaded on those ticks only.
    let mons: HashMap<u32, crate::party::Pokemon> =
        if now % 20 == 0 { info.keys().filter_map(|&id| Some((id, crate::party::entity_load(host, id)?))).collect() } else { HashMap::new() };
    let ids: Vec<u32> = map.keys().copied().collect();
    for id in ids {
        let br = &map[&id];
        if br.owner.is_some() || matches!(br.activity, Activity::Sleeping | Activity::Panic | Activity::Fight) && br.leader.is_none() {
            continue;
        }
        let custom = br.custom.as_deref().map(|l| l.iter().any(|x| x == "cobblemon:pokemon_herds"));
        let Some(&(b, my_level, my_pos)) = info.get(&id) else { continue };
        if custom == Some(false) || !b["h"]["l"].as_array().is_some_and(|l| !l.is_empty()) { continue; }
        if let Some(l) = br.leader {
            if !info.contains_key(&l) {
                map.get_mut(&id).unwrap().leader = None;
                continue;
            }
            if now % 60 != 0 {
                continue;
            }
        } else if now % 20 != 0 {
            continue;
        }
        let current = br.leader;
        let tier_of = |leader: u32, follower: u32| -> i64 {
            let (Some(lp), Some(&(fb, fl, _))) = (mons.get(&leader), info.get(&follower)) else { return 0 };
            best_match(fb, fl, lp).map_or(0, |m| m.0)
        };
        let my_tier = match current {
            Some(l) => tier_of(l, id),
            None => map.iter().filter(|(_, o)| o.leader == Some(id)).map(|(&f, _)| tier_of(id, f)).max().unwrap_or(0),
        };
        let mut best_tier = current.map_or(0, |_| my_tier + 1);
        let (mut best, mut best_d) = (None, f64::MAX);
        for (&other, (other_profile, _, op)) in &info {
            let Some(ob) = map.get(&other) else { continue };
            let max = other_profile["h"]["m"].as_u64().unwrap_or(0) as u32;
            let size = ob.leader.and_then(|l| map.get(&l)).map_or(ob.herd_size, |l| l.herd_size);
            if other == id || ob.owner.is_some() || size >= max || ob.drowsy || dist(*op, my_pos) > 16.0 {
                continue;
            }
            let Some((tier, _)) = mons.get(&other).and_then(|lp| best_match(b, my_level, lp)) else { continue };
            if my_tier >= tier || tier < best_tier {
                continue;
            }
            let d = dist(*op, my_pos);
            let already = ob.herd_size > 0;
            if d > best_d && !already && tier == best_tier {
                continue;
            }
            (best, best_d, best_tier) = (Some(other), d, tier);
        }
        if let Some(l) = best.filter(|&l| Some(l) != current) {
            if let Some(lb) = map.get_mut(&l) {
                lb.leader = None;
                lb.herd_size += 1;
            }
            if let Some(old) = current.and_then(|c| map.get_mut(&c)) {
                old.herd_size = old.herd_size.saturating_sub(1);
            }
            map.get_mut(&id).unwrap().leader = Some(l);
        }
    }
    // a leader's walk target, shared through these brains for follow_leader
    let walks: Vec<(u32, Option<[f64; 3]>, bool, bool)> = map.iter().map(|(&id, b)| (id, b.walk.map(|w| w.pos), b.flying, b.activity == Activity::Sleeping)).collect();
    *LEADERS.lock().unwrap() = walks;
}

/// Each brain's walk target, flight and sleep, for followers to copy (the leader's brain, as FollowHerdLeaderTask reads it).
static LEADERS: Mutex<Vec<(u32, Option<[f64; 3]>, bool, bool)>> = Mutex::new(vec![]);

/// FollowHerdLeaderTask: catch up when too far, take off after a flying leader, share its walk now and then,
/// doze off with it and wake with it.
fn follow_leader(host: &mut dyn ServerHost, e: EntityRef, b: &Value, brain: &mut Brain, pos: [f64; 3], now: u64) {
    let Some(leader) = brain.leader else { return };
    let Some(lp) = alive(host, leader).and_then(|l| l.position(&*host)) else {
        brain.leader = None;
        return;
    };
    let my_level = crate::render::published(host, e.id()).1;
    let Some((_, [close, far])) = crate::party::entity_load(host, leader).and_then(|l| best_match(b, my_level, &l)) else {
        brain.leader = None;
        return;
    };
    if brain.walk.is_some() {
        return;
    }
    let Some(lv) = e.level(&*host) else { return };
    let offset = |vertical: bool| {
        let r = close + rand_f() * ((far - close / 2.0) - close).max(0.0);
        let a = rand_f() * std::f64::consts::TAU;
        let y = if vertical { (rand_f() * 2.0 - 1.0) * r * 0.5 } else { 0.0 };
        [a.cos() * r, y, a.sin() * r]
    };
    let state = LEADERS.lock().unwrap().iter().find(|l| l.0 == leader).copied();
    let (lwalk, lfly, lsleep) = state.map_or((None, false, false), |s| (s.1, s.2, s.3));
    if dist(lp, pos) > far {
        let o = offset(brain.flying && lfly);
        set_walk(host, e, b, brain, [lp[0] + o[0], lp[1] + o[1], lp[2] + o[2]], 0.4, close, now);
    } else if lfly && !brain.flying {
        if !flag(b, "f") {
            brain.leader = None; // can't go where it is going
            return;
        }
        let o = offset(true);
        set_walk(host, e, b, brain, [lp[0] + o[0], lp[1] + o[1], lp[2] + o[2]], 0.3, close, now);
    } else if let Some(t) = lwalk {
        if rand_f() > 1.0 / 60.0 || dist(pos, t) + close < dist(lp, t) {
            return;
        }
        let o = offset(false);
        set_walk(host, e, b, brain, [t[0] + o[0], t[1], t[2] + o[2]], 0.35, close, now);
    } else if lsleep {
        let bp = block(pos);
        let fits = b.get("r").filter(|r| r.is_object()).is_some_and(|r| can_sleep_at(&W { host: &*host, level: lv }, r, [bp[0], bp[1] - 1, bp[2]], 1));
        if fits && brain.drowsy && rand_f() < 1.0 / 40.0 {
            if let Some(m) = host.mob(e) {
                m.stop(host);
                let _ = m.set_ai_paused(host, true);
            }
            brain.activity = Activity::Sleeping;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path3d_goes_around_a_wall() {
        // a wall at x = 2 from z = -5 to 5, open above y = 3 only past z = 5
        let ok = |c: [i32; 3]| !(c[0] == 2 && (-5..=5).contains(&c[2])) && (0..4).contains(&c[1]);
        let p = path3d([0, 1, 0], [4, 1, 0], 400, ok);
        assert_eq!(p.first(), Some(&[4, 1, 0]));
        assert!(p.iter().all(|&c| ok(c)));
        assert!(path3d([0, 1, 0], [0, 1, 0], 400, ok).is_empty());
    }

    #[test]
    fn lava_swimmers_and_breathers_have_distinct_costs() {
        for species in ["slugma", "magcargo", "sizzlipede", "centiskorch"] {
            assert_eq!(lava_malus(behaviour(species).unwrap()), 0.0, "{species}");
        }
        assert_eq!(lava_malus(behaviour("vulpix").unwrap()), 12.0);
        assert_eq!(lava_malus(&serde_json::json!({"bl": true})), -1.0);
    }

    #[test]
    fn regional_brains() {
        let articuno = behaviour("articuno").unwrap();
        assert!(flag(articuno, "w"));
        assert!(!flag(profile("articuno", &["galarian".into(), "shiny".into()], articuno), "w"));
        let vulpix = behaviour("vulpix").unwrap();
        let alola = profile("vulpix", &["alolan".into()], vulpix);
        assert!(flag(vulpix, "sl") && !flag(alola, "sl"));
        assert_eq!(alola["ab"], vulpix["ab"]);
        assert!(std::ptr::eq(vulpix, profile("vulpix", &["shiny".into()], vulpix)));
        let tauros = behaviour("tauros").unwrap();
        let blaze = profile("tauros", &["paldean".into(), "blaze-breed".into()], tauros);
        assert!(!flag(tauros, "sl") && flag(blaze, "sl"));
    }

    #[test]
    fn data_and_rules() {
        let pidgey = behaviour("pidgey").expect("pidgey behaviour");
        assert!(flag(pidgey, "w") && flag(pidgey, "f") && num(pidgey, "ws") > 0.0);
        assert!(breathes("cobblemon:magikarp", || panic!()));
        assert!(!breathes("cobblemon:pidgey", || panic!()));
        assert!(!breathes("cobblemon:thrown_poke_ball", || panic!()));
        assert!(breathes("cobblemon:stunfisk", Vec::new));
        assert!(!breathes("cobblemon:stunfisk", || vec!["galarian".into()]));
        assert!(!breathes("cobblemon:eiscue", Vec::new));
        assert!(breathes("cobblemon:eiscue", || vec!["noice_face".into()]));
        let day = [Value::from("day")];
        assert!(in_times(&day, 23500) && in_times(&day, 6000) && !in_times(&day, 18000));
        assert!(in_times(&[Value::from("night")], 18000));
        // pidgey follows a pidgeotto (tier 4) of at least its level, never a lower-level one
        let pidgeotto = crate::party::Pokemon::new("pidgeotto", 10).unwrap();
        assert_eq!(best_match(pidgey, 5, &pidgeotto).map(|m| m.0), Some(4));
        assert_eq!(best_match(pidgey, 12, &pidgeotto), None);
        assert_eq!(best_match(pidgey, 5, &crate::party::Pokemon::new("rattata", 10).unwrap()), None);
        // hasReached is the manhattan block distance; RegistryLikeCondition is a #tag or an id
        assert!(reached([0.5, 64.0, 0.5], [0.9, 64.2, 0.1], 0.0) && !reached([0.5, 64.0, 0.5], [1.5, 64.0, 1.5], 1.0));
        assert!(reached([0.5, 64.0, 0.5], [1.5, 64.0, 1.5], 2.0));
        assert!(fits(&Value::from("#minecraft:water"), "minecraft:water", |t| t == "minecraft:water"));
        assert!(fits(&Value::from("minecraft:sand"), "minecraft:sand", |_| false) && !fits(&Value::from("minecraft:sand"), "minecraft:dirt", |_| true));
        for _ in 0..100 {
            let x = between(-3, 3);
            assert!((-3..=3).contains(&x));
        }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    let (total, moving, eating, angry, queued) = BRAINS.lock().ok().and_then(|g| {
        let map = g.as_ref()?;
        Some((map.len(), map.values().filter(|b| b.walk.is_some()).count(),
            map.values().filter(|b| b.x.feeding()).count(), map.values().filter(|b| b.angry.is_some()).count(),
            map.values().map(|b| b.path.len()).sum::<usize>()))
    }).unwrap_or_default();
    out.extend([("ai::BRAINS", total), ("ai::moving", moving), ("ai::feeding", eating),
        ("ai::angry", angry), ("ai::path_nodes", queued)]);
    out.push(("ai::OWNED", OWNED.lock().map_or(0, |g| g.len())));
    out.push(("ai::HURT", HURT.lock().map_or(0, |g| g.len())));
    out.push(("ai::BALL_HITS", BALL_HITS.lock().map_or(0, |g| g.len())));
    out.push(("ai::LEADERS", LEADERS.lock().map_or(0, |g| g.len())));
}
