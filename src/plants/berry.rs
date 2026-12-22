//! BerryBlock + BerryBlockEntity + Berry: growth timers kept in a block entity, yields with growth factors and
//! mulch bonuses, mutations between neighbouring bushes, mulch (MulchItem / Mulchable) and berry flavours.
//!
//! A random tick or a bone meal on a bush is queued (their hosts can't reach block entities) and `tick` runs it
//! with the server host on the next server tick, as BerryBlock.randomTick schedules its growth one tick later.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use mod_api::{
    BlockEntitySubmitEvent, BlockState, BlockUpdateFlags, ClientHost, ClientReloadContext, ClientReloadListener,
    Compound, HostBlockStates, ItemStack, LevelRef, ModelPart, PartPose, PlayerRef, RandomSource, ReloadApply,
    ReloadResourceError, ServerHost, SoundSource, Tag,
};

use super::data::BERRIES;

/// One `data/cobblemon/berries/*.json` (Berry.kt), as tools/convert_plants.py writes it.
pub(crate) struct BerryData {
    pub name: &'static str,
    pub base_yield: (i32, i32),
    /// Minutes, ages 0-3 (`growthTime`) and 3-5 (`refreshRate`).
    pub growth_time: (i32, i32),
    pub refresh_rate: (i32, i32),
    pub bone_meal_chance: f32,
    /// Bit `i` set: MULCHES[i] is a favourite.
    pub favorite_mulches: u16,
    pub preferred_biome_tags: &'static [&'static str],
    /// The `cobblemon:preferred_biome` growth factors' bonusYield ranges (the only factor 1.8.4's berries use).
    pub growth_factors: &'static [(i32, i32)],
    pub growth_points: usize,
    pub randomized_growth_points: bool,
    /// (partner berry, resulting berry).
    pub mutations: &'static [(&'static str, &'static str)],
    /// SPICY, DRY, SWEET, BITTER, SOUR.
    pub flavours: [i32; 5],
    /// GrowthPoint (position in texels, rotation in degrees) for each of `growth_points`.
    pub point_poses: &'static [Pose],
    /// stageOnePositioning: where the age-0 bush shows its fruit.
    pub stage_one: Pose,
    /// (model, texture) paths: fruitModel/fruitTexture and flowerModel/flowerTexture.
    pub fruit: (&'static str, &'static str),
    pub flower: (&'static str, &'static str),
}

pub(crate) type Pose = ([f32; 3], [f32; 3]);

/// MulchVariant, in its enum order; the block state's `mulch` values.
pub(crate) const MULCHES: [&str; 9] = ["coarse", "growth", "humid", "loamy", "peat", "rich", "sandy", "surprise", "none"];
const NONE: usize = 8;
const GROWTH: usize = 1;
const RICH: usize = 5;
const SURPRISE: usize = 7;
/// MulchVariant.duration (-1: until removed).
const DURATION: [i32; 9] = [-1, 5, -1, -1, -1, 5, -1, 3, -1];
const GROWTH_TIME_MULTIPLIER: f64 = 0.5;
const RICH_MULCH: (i32, i32) = (1, 2);
const MATURE_AGE: i32 = 3;
const FLOWER_AGE: i32 = 4;
const FRUIT_AGE: i32 = 5;
const TICKS_PER_MINUTE: i32 = 1200;
const SEQUENCE: &str = "0123456789ABCDEF";

pub(crate) fn data(name: &str) -> Option<&'static BerryData> {
    BERRIES.iter().find(|b| b.name == name)
}

/// Berry.flavor: the berry's value for `flavour` (0 SPICY .. 4 SOUR); MILD and unknown berries are 0.
#[allow(dead_code)]
pub(crate) fn flavour(berry: &str, flavour: usize) -> i32 {
    let name = berry.strip_prefix("cobblemon:").unwrap_or(berry);
    data(name).and_then(|b| b.flavours.get(flavour).copied()).unwrap_or(0)
}

/// Nature.dislikedFlavour: the flavour of the stat it lowers (atk spicy, def sour, spa dry, spd bitter, spe sweet).
pub(crate) fn nature_disliked(nature: &str) -> Option<usize> {
    crate::party::nature_stats(nature).map(|(_, down)| [0, 0, 4, 1, 3, 2][down])
}

/// Berry.dislikedBy: the nature's disliked flavour (0..4) is one the berry has.
pub(crate) fn disliked_by(berry: &str, disliked_flavour: Option<usize>) -> bool {
    disliked_flavour.is_some_and(|f| flavour(berry, f) > 0)
}

// ---- the block entity's saved data (BerryBlockEntity's keys) ----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entity {
    pub berry: String,
    pub growth_timer: i32,
    pub stage_timer: i32,
    pub growth_points: Vec<String>,
    pub mulch: usize,
    pub mulch_duration: i32,
    pub sequence: String,
    pub last_tick: i64,
}

fn int(c: &Compound, k: &str) -> Option<i32> {
    match c.get(&k.into()) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    }
}

fn string(c: &Compound, k: &str) -> Option<String> {
    match c.get(&k.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

impl Entity {
    /// loadAdditional; None for a block entity never saved by this module.
    fn load(c: &Compound) -> Option<Self> {
        let berry = string(c, "Berry")?;
        let growth_points = match c.get(&"GrowthPoints".into()) {
            Some(Tag::List(l)) => l.iter().filter_map(|t| if let Tag::String(s) = t { Some(s.to_string_lossy().to_string()) } else { None }).collect(),
            _ => vec![],
        };
        let mulch = string(c, "MulchVariant").and_then(|m| MULCHES.iter().position(|v| v.eq_ignore_ascii_case(&m))).unwrap_or(NONE);
        Some(Entity {
            berry,
            growth_timer: int(c, "GrowthTimer").unwrap_or(0).max(0),
            stage_timer: int(c, "StageTimer").unwrap_or(0).max(0),
            growth_points,
            mulch,
            mulch_duration: int(c, "MulchDuration").unwrap_or(0),
            sequence: string(c, "GrowthPointsSequence").unwrap_or_else(|| SEQUENCE.into()),
            last_tick: match c.get(&"LastTickTime".into()) {
                Some(Tag::Long(v)) => *v,
                _ => 0,
            },
        })
    }

    /// saveAdditional.
    fn save(&self) -> Compound {
        let mut c = Compound::new();
        c.insert("GrowthTimer".into(), Tag::Int(self.growth_timer));
        c.insert("StageTimer".into(), Tag::Int(self.stage_timer));
        c.insert("GrowthPoints".into(), Tag::List(self.growth_points.iter().map(|p| Tag::String(p.as_str().into())).collect()));
        c.insert("Berry".into(), Tag::String(self.berry.as_str().into()));
        c.insert("MulchDuration".into(), Tag::Int(self.mulch_duration));
        c.insert("GrowthPointsSequence".into(), Tag::String(self.sequence.as_str().into()));
        c.insert("MulchVariant".into(), Tag::String(MULCHES[self.mulch].to_ascii_uppercase().as_str().into()));
        c.insert("LastTickTime".into(), Tag::Long(self.last_tick));
        c
    }

    fn data(&self) -> Option<&'static BerryData> {
        data(self.berry.strip_prefix("cobblemon:").unwrap_or(&self.berry))
    }

    /// decrementMulchDuration.
    fn decrement_mulch(&mut self) {
        if self.mulch == NONE || DURATION[self.mulch] == -1 {
            return;
        }
        let left = self.mulch_duration - 1;
        if left <= 0 {
            self.mulch = NONE;
            self.mulch_duration = 0;
        } else {
            self.mulch_duration = left;
        }
    }

    /// applyMulchModifier: growth mulch halves a timer (ages 0-4).
    fn mulch_modifier(&mut self, age: i32, timer: i32, decrement: bool) -> i32 {
        if age == FRUIT_AGE || self.mulch != GROWTH {
            return timer;
        }
        if decrement {
            self.decrement_mulch();
        }
        (timer as f64 * GROWTH_TIME_MULTIPLIER) as i32
    }

    /// resetGrowTimers.
    fn reset_grow_timers(&mut self, age: i32, r: &mut impl RandomSource) {
        if age == FRUIT_AGE {
            return;
        }
        let Some(b) = self.data() else { return };
        let range = if age == 0 { b.growth_time } else { b.refresh_rate };
        let (lo, hi) = (range.0 * 14 / 10, range.1 * 14 / 10);
        let minutes = between(r, lo, hi);
        self.growth_timer = self.mulch_modifier(age, minutes * TICKS_PER_MINUTE, true).max(0);
        let stages_left = if age < MATURE_AGE { MATURE_AGE - age } else { FRUIT_AGE - age };
        self.next_stage_timer(stages_left, r);
    }

    /// goToNextStageTimer: 80-100% of the average stage time left.
    fn next_stage_timer(&mut self, stages_left: i32, r: &mut impl RandomSource) {
        let avg = self.growth_timer / stages_left.max(1);
        self.stage_timer = between(r, avg * 8 / 10, avg);
        self.growth_timer = (self.growth_timer - self.stage_timer).max(0);
    }

    /// refreshTimers: a new growth mulch halves both timers.
    fn refresh_timers(&mut self, age: i32) {
        self.growth_timer = self.mulch_modifier(age, self.growth_timer, false);
        self.stage_timer = self.mulch_modifier(age, self.stage_timer, false);
    }

    /// processTick: the game ticks since the last random tick come off the stage timer; true when it ran out.
    fn process_tick(&mut self, now: i64) -> bool {
        let elapsed = if self.last_tick > 0 { (now - self.last_tick).max(1) as i32 } else { 1 };
        self.last_tick = now;
        if self.stage_timer > 0 {
            self.stage_timer = (self.stage_timer - elapsed).max(0);
        }
        self.stage_timer <= 0
    }

    fn shuffle_sequence(&mut self, r: &mut impl RandomSource) {
        let mut chars: Vec<char> = self.sequence.chars().collect();
        for i in (1..chars.len()).rev() {
            let j = r.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
            chars.swap(i, j);
        }
        self.sequence = chars.into_iter().collect();
    }

    /// generateSimpleYields: naturally spawned bushes.
    fn simple_yields(&mut self, r: &mut impl RandomSource) {
        let Some(b) = self.data() else { return };
        let n = between(r, b.base_yield.0, b.base_yield.1);
        self.growth_points.extend((0..n).map(|_| self.berry.clone()));
        if b.randomized_growth_points {
            self.shuffle_sequence(r);
        }
    }

    /// generateGrowthPoints with Berry.calculateYield: base + growth factor bonus (a factor that fails still pays
    /// with a favourite mulch) + rich mulch, capped at the tree's growth points.
    fn generate_growth_points(&mut self, factor_valid: &dyn Fn(&BerryData) -> bool, r: &mut impl RandomSource) {
        let Some(b) = self.data() else { return };
        let mut y = between(r, b.base_yield.0, b.base_yield.1);
        let favourite = self.mulch != NONE && b.favorite_mulches & (1 << self.mulch) != 0;
        let valid = factor_valid(b);
        for &(lo, hi) in b.growth_factors {
            if valid || favourite {
                y += between(r, lo, hi);
            }
        }
        if self.mulch == RICH {
            y += between(r, RICH_MULCH.0, RICH_MULCH.1);
            self.decrement_mulch();
        }
        let y = y.clamp(0, b.growth_points as i32);
        self.growth_points = (0..y).map(|_| self.berry.clone()).collect();
        if b.randomized_growth_points {
            self.shuffle_sequence(r);
        }
    }

    /// mutate: a random growth point becomes `berry`.
    fn mutate(&mut self, berry: &str, r: &mut impl RandomSource) {
        if self.growth_points.is_empty() {
            return;
        }
        let i = r.next_int_bound(self.growth_points.len() as i32).unwrap_or(0) as usize;
        self.growth_points[i] = format!("cobblemon:{berry}");
    }

    /// harvest's drops: each berry's count, in the order the points first name it, split into stacks of 64.
    fn drops(&self) -> Vec<(String, u32)> {
        let mut counts: Vec<(String, u32)> = vec![];
        for p in &self.growth_points {
            match counts.iter_mut().find(|(id, _)| id == p) {
                Some((_, n)) => *n += 1,
                None => counts.push((p.clone(), 1)),
            }
        }
        counts.into_iter().flat_map(|(id, n)| (0..n.div_ceil(64)).map(move |i| (id.clone(), (n - i * 64).min(64)))).collect()
    }
}

fn between(r: &mut impl RandomSource, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return lo;
    }
    r.next_int_between_inclusive(lo, hi).unwrap_or(lo)
}

// ---- world access -----------------------------------------------------------------------------------------------

#[derive(Default)]
struct Queue {
    pending: Vec<(String, [i32; 3], Op)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Op { Tick, BoneMeal, Placed }

static QUEUE: Mutex<Queue> = Mutex::new(Queue { pending: Vec::new() });

/// BerryBlock.randomTick (only immature, unrooted bushes tick): processed by `tick`.
pub(crate) fn queue_random_tick(dimension: String, pos: [i32; 3]) {
    QUEUE.lock().unwrap().pending.push((dimension, pos, Op::Tick));
}

/// A bush block placed (its block entity is new): BerryBlockEntity's constructor, processed by `tick`.
pub(crate) fn queue_placed(dimension: String, pos: [i32; 3]) {
    QUEUE.lock().unwrap().pending.push((dimension, pos, Op::Placed));
}

/// BerryBlock.performBonemeal: processed by `tick`.
pub(crate) fn queue_bone_meal(dimension: String, pos: [i32; 3]) {
    QUEUE.lock().unwrap().pending.push((dimension, pos, Op::BoneMeal));
}

fn prop(host: &dyn ServerHost, state: BlockState, key: &str) -> Option<String> {
    let meta = host.block_states();
    state.property(&meta, key).ok().flatten().map(str::to_owned)
}

fn with(host: &dyn ServerHost, state: BlockState, key: &str, value: &str) -> Option<BlockState> {
    let meta = host.block_states();
    state.with(&meta, key, value).ok()
}

fn berry_of(host: &dyn ServerHost, state: BlockState) -> Option<&'static BerryData> {
    let id = host.block_state_string(state)?;
    let id = id.split('[').next()?.strip_prefix("cobblemon:")?.to_owned();
    data(&id)
}

fn age(host: &dyn ServerHost, state: BlockState) -> i32 {
    prop(host, state, "age").and_then(|a| a.parse().ok()).unwrap_or(0)
}

/// The bush's block entity data, created as BerryBlockEntity's constructor would when it has none yet: at
/// placement (`Op::Placed`), or at the first tick of a bush saved before this port.
fn load(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, b: &BerryData) -> Option<Entity> {
    let be = host.block_entity(level, pos)?;
    let nbt = be.data(&*host).unwrap_or_default();
    if let Some(e) = Entity::load(&nbt) {
        return Some(e);
    }
    let mut e = Entity {
        berry: format!("cobblemon:{}", b.name),
        growth_timer: 0,
        stage_timer: 0,
        growth_points: vec![],
        mulch: NONE,
        mulch_duration: 0,
        sequence: SEQUENCE.into(),
        last_tick: 0,
    };
    let a = age(&*host, state);
    let generated = prop(&*host, state, "generated").as_deref() == Some("true");
    level.with_random(host, |r| {
        e.reset_grow_timers(a, r);
        if generated && a >= FLOWER_AGE {
            e.simple_yields(r);
        }
    });
    Some(e)
}

/// Writes the entity back (and sends clients its fruit, `update_tag`) and keeps the block's `mulch` state equal to
/// the entity's mulch: the blockstate's mulch models draw what BerryBlockRenderer.drawMulch draws.
fn store(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], e: &Entity) {
    if let Some(be) = host.block_entity(level, pos) {
        let _ = be.merge_data(host, e.save());
        let _ = level.send_block_updated(host, pos);
    }
    let Some(state) = level.block_state(&*host, pos) else { return };
    if prop(&*host, state, "mulch").as_deref() != Some(MULCHES[e.mulch]) {
        if let Some(s) = with(&*host, state, "mulch", MULCHES[e.mulch]) {
            let _ = level.set_block(host, pos, s, BlockUpdateFlags::CLIENTS);
        }
    }
}

/// Runs the queued random ticks and bone meals.
pub(crate) fn tick(host: &mut dyn ServerHost) {
    let pending = std::mem::take(&mut QUEUE.lock().unwrap().pending);
    for (dim, pos, op) in pending {
        let Some(level) = host.level(&dim) else { continue };
        let Some(state) = level.block_state(&*host, pos) else { continue };
        let Some(b) = berry_of(&*host, state) else { continue };
        let Some(mut e) = load(host, level, pos, state, b) else { continue };
        if op == Op::Placed {
            // load just created the data; store below saves it
        } else if op == Op::BoneMeal {
            grow(host, level, pos, state, b, &mut e, true);
        } else {
            if prop(&*host, state, "rooted").as_deref() == Some("true") || age(&*host, state) >= FRUIT_AGE {
                continue;
            }
            let now = level.game_time(&*host).unwrap_or(0);
            if e.process_tick(now) {
                grow(host, level, pos, state, b, &mut e, false);
            }
        }
        store(host, level, pos, &e);
    }
}

/// BerryBlock.growHelper.
fn grow(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, b: &BerryData, e: &mut Entity, bone_meal: bool) {
    if bone_meal && level.with_random(host, |r| r.next_float()).unwrap_or(1.0) > b.bone_meal_chance {
        return;
    }
    let cur = age(&*host, state);
    if cur + 1 > FRUIT_AGE {
        return;
    }
    let Some(new_state) = with(&*host, state, "age", &(cur + 1).to_string()) else { return };
    if cur == MATURE_AGE {
        let biome = level.biome_at(&*host, pos).unwrap_or_default();
        // PreferredBiomeGrowthFactor.isValid.
        let valid = b.preferred_biome_tags.iter().any(|t| level.biome_in_tag(&*host, &biome, t) == Some(true));
        level.with_random(host, |r| e.generate_growth_points(&|_| valid, r));
        mutation(host, level, pos, b, e);
    }
    let _ = level.set_block(host, pos, new_state, BlockUpdateFlags::CLIENTS);
    level.with_random(host, |r| e.next_stage_timer(FRUIT_AGE - cur, r));
}

/// BerryBlock.determineMutation: a partner bush beside it (N, E, W, S) offers its mutation; 12.5% (50% with
/// surprise mulch, which then wears) to take one.
fn mutation(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], b: &BerryData, e: &mut Entity) {
    let mut offers: Vec<&'static str> = vec![];
    for [dx, dz] in [[0, -1], [1, 0], [-1, 0], [0, 1]] {
        let p = [pos[0] + dx, pos[1], pos[2] + dz];
        let Some(partner) = level.block_state(&*host, p).and_then(|s| berry_of(&*host, s)) else { continue };
        if let Some(&(_, result)) = b.mutations.iter().find(|(m, _)| *m == partner.name) {
            if !offers.contains(&result) {
                offers.push(result);
            }
        }
    }
    if offers.is_empty() {
        return;
    }
    let mut chance = 125;
    if e.mulch == SURPRISE {
        chance *= 4;
        e.decrement_mulch();
    }
    level.with_random(host, |r| {
        if r.next_int_bound(1000).unwrap_or(999) < chance {
            let pick = offers[r.next_int_bound(offers.len() as i32).unwrap_or(0) as usize];
            e.mutate(pick, r);
        }
    });
}

/// BerryBlockEntity.harvest + popResource of each drop; the bush goes back to age 3 with fresh timers.
/// No `player` (attemptShear): the shear sound instead of the harvest one.
pub(crate) fn harvest(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, player: Option<mod_api::EntityRef>) -> bool {
    let Some(b) = berry_of(&*host, state) else { return false };
    let Some(mut e) = load(host, level, pos, state, b) else { return false };
    for (id, n) in e.drops() {
        let key = mod_api::Identifier::parse(&id).ok().and_then(|i| host.item_key(&i));
        if let Some(stack) = key.and_then(|k| ItemStack::new(k, n)) {
            let _ = level.pop_resource(host, pos, stack);
        }
    }
    e.growth_points.clear();
    if let Some(s) = with(&*host, state, "age", "3") {
        let _ = level.set_block(host, pos, s, BlockUpdateFlags::CLIENTS);
    }
    level.with_random(host, |r| e.reset_grow_timers(MATURE_AGE, r));
    store(host, level, pos, &e);
    let center = pos.map(|c| c as f64 + 0.5);
    let _ = level.game_event(host, "minecraft:block_change", center, mod_api::GameEventContext { source_entity: player, affected_state: None });
    let sound = if player.is_none() { "minecraft:entity.sheep.shear" } else { "cobblemon:block.berry_bush.harvest" };
    level.play_sound(host, sound, pos.map(|c| c as f64 + 0.5), SoundSource::Blocks, 1.0, 1.0);
    true
}

/// BerryBlock.useWithoutItem's shovel branch: a shovel scrapes the mulch off.
pub(crate) fn remove_mulch(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState) -> bool {
    let Some(b) = berry_of(&*host, state) else { return false };
    let Some(mut e) = load(host, level, pos, state, b) else { return false };
    if e.mulch == NONE {
        return false;
    }
    e.mulch = NONE;
    e.mulch_duration = 0;
    store(host, level, pos, &e);
    level.play_sound(host, "cobblemon:block.mulch.remove", pos.map(|c| c as f64 + 0.5), SoundSource::Blocks, 0.6, 1.0);
    // BerryBlock.useWithoutItem uses the planted model for the debris, keeping the bush at its real age.
    if let Some(planted) = with(&*host, state, "age", "0") {
        let _ = level.block_break_effect(host, pos, planted);
    }
    true
}

/// BerryBlock.canHaveMulchApplied + applyMulch: no mulch yet, younger than flowering, on berry soil (or rooted).
pub(crate) fn apply_mulch(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], state: BlockState, mulch: usize) -> bool {
    let Some(b) = berry_of(&*host, state) else { return false };
    let rooted = prop(&*host, state, "rooted").as_deref() == Some("true");
    let below = level.block_state(&*host, [pos[0], pos[1] - 1, pos[2]]);
    let soil = rooted || below.is_some_and(|s| host.block_in_tag(s.block(), "cobblemon:berry_soil") == Some(true));
    let a = age(&*host, state);
    let Some(mut e) = load(host, level, pos, state, b) else { return false };
    if e.mulch != NONE || a >= FLOWER_AGE || !soil {
        return false;
    }
    e.mulch = mulch;
    e.mulch_duration = DURATION[mulch];
    e.refresh_timers(a);
    store(host, level, pos, &e);
    level.play_sound(host, "cobblemon:block.mulch.place", pos.map(|c| c as f64 + 0.5), SoundSource::Blocks, 0.6, 1.0);
    true
}

/// BerryBlock.playerWillDestroy: breaking a ripe bush outside creative drops its harvest.
pub(crate) fn player_will_destroy(host: &mut dyn ServerHost, player: PlayerRef, pos: [i32; 3], state: BlockState) {
    if player.is_creative(&*host) == Some(true) || age(&*host, state) != FRUIT_AGE {
        return;
    }
    let Some(level) = player.level(&*host) else { return };
    let Some(b) = berry_of(&*host, state) else { return };
    let Some(e) = load(host, level, pos, state, b) else { return };
    for (id, n) in e.drops() {
        let key = mod_api::Identifier::parse(&id).ok().and_then(|i| host.item_key(&i));
        if let Some(stack) = key.and_then(|k| ItemStack::new(k, n)) {
            let _ = level.pop_resource(host, pos, stack);
        }
    }
}

// ---- BerryBlockRenderer ------------------------------------------------------------------------------------------

/// BerryModelRepository: assets/*/bedrock/berries/*.geo.json by path (`oran_berry.geo`), each root put at the
/// origin unturned (the renderer places it per growth point).
static MODELS: RwLock<Option<Arc<HashMap<String, ModelPart>>>> = RwLock::new(None);

pub struct ModelListener;

impl ClientReloadListener for ModelListener {
    fn prepare(&self, cx: &ClientReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let mut out = HashMap::new();
        for id in cx.list() {
            let Some(geo) = cx.read(id).and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok()) else { continue };
            match crate::render::load_model(&geo) {
                Ok((mut m, _)) => {
                    m.load_pose(PartPose::offset_and_rotation(0.0, 0.0, 0.0, 0.0, 0.0, 0.0));
                    out.insert(id.path().to_string(), m);
                }
                Err(e) => eprintln!("[cobblemon] berry model {}: {e}", id.path()),
            }
        }
        Ok(<dyn ReloadApply>::new(move || *MODELS.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(out))))
    }
}

/// BerryBlockEntity.berryAndGrowthPoint: each grown berry (its own model, so mutations show) with the base berry's
/// growth point that the sequence's next usable hex digit picks.
fn berry_and_growth_point<'a>(base: &BerryData, points: &'a [String], sequence: &str) -> Vec<(&'a str, usize)> {
    let seq: Vec<usize> = sequence.chars().filter_map(|c| c.to_digit(16).map(|d| d as usize)).filter(|&d| d < base.point_poses.len()).collect();
    points.iter().zip(seq).map(|(id, i)| (id.strip_prefix("cobblemon:").unwrap_or(id), i)).collect()
}

/// Block entity update tag: what the renderer reads.
pub(crate) fn update_tag(nbt: &Compound) -> Option<Compound> {
    let mut tag = Compound::new();
    for key in ["Berry", "GrowthPoints", "GrowthPointsSequence"] {
        if let Some(v) = nbt.get(&key.into()) {
            tag.insert(key.into(), v.clone());
        }
    }
    Some(tag)
}

/// BerryBlockRenderer.renderToBuffer: the fruit at stageOnePositioning on a sprout (age 0), and the flowers (age 4)
/// or fruit (age 5) at the growth points.
pub(crate) fn submit(host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
    let Some(state) = host.block_state_string(ev.state) else { return };
    let Some(base) = state.split('[').next().and_then(|id| id.strip_prefix("cobblemon:")).and_then(data) else { return };
    let age: i32 = state.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix("age=")).and_then(|a| a.parse().ok()).unwrap_or(0);
    let Some(models) = MODELS.read().ok().and_then(|m| m.clone()) else { return };
    let mut draw = |(model, texture): (&str, &str), (pos, rot): Pose| {
        let Some(m) = models.get(model) else { return };
        let d = &mut *ev.draw;
        d.push();
        // ModelPart.translateAndRotate with the root at `pos`, turned (180 - x, 180 + y, z).
        d.translate([pos[0] / 16.0, pos[1] / 16.0, pos[2] / 16.0]);
        d.rotate_about([0.0, 0.0, 1.0], rot[2], [0.0; 3]);
        d.rotate_about([0.0, 1.0, 0.0], 180.0 + rot[1], [0.0; 3]);
        d.rotate_about([1.0, 0.0, 0.0], 180.0 - rot[0], [0.0; 3]);
        d.model_part(m, &format!("cobblemon:entity/berries/{texture}"), 0xFFFFFF);
        d.pop();
    };
    if age == 0 {
        draw(base.fruit, base.stage_one);
    } else if age > MATURE_AGE {
        let Some(e) = Entity::load(&ev.entity.nbt) else { return };
        for (berry, i) in berry_and_growth_point(base, &e.growth_points, &e.sequence) {
            let Some(b) = data(berry) else { continue };
            draw(if age == FLOWER_AGE { b.flower } else { b.fruit }, base.point_poses[i]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_point_pairs() {
        let oran = data("oran_berry").unwrap();
        let pts: Vec<String> = ["cobblemon:oran_berry", "cobblemon:lum_berry", "cobblemon:oran_berry"].map(String::from).into();
        // F and A..E are past oran's 10 points and skipped; the third berry pairs with digit 3.
        assert_eq!(berry_and_growth_point(oran, &pts, "9FABCDE13"), vec![("oran_berry", 9), ("lum_berry", 1), ("oran_berry", 3)]);
        assert_eq!(berry_and_growth_point(oran, &pts, "2").len(), 1);
    }

    fn entity(berry: &str) -> Entity {
        Entity { berry: format!("cobblemon:{berry}"), growth_timer: 0, stage_timer: 0, growth_points: vec![], mulch: NONE, mulch_duration: 0, sequence: SEQUENCE.into(), last_tick: 0 }
    }

    fn with_rng<T>(f: impl FnOnce(&mut mod_api::LegacyRandom) -> T) -> T {
        let mut r = mod_api::LegacyRandom::new(42);
        f(&mut r)
    }

    #[test]
    fn timers_follow_growth_time() {
        let mut e = entity("oran_berry");
        with_rng(|r| e.reset_grow_timers(0, r));
        // growthTime 36-44 min * 1.4 -> 50..61 min; the first stage takes 80-100% of a third of it.
        let total = e.growth_timer + e.stage_timer;
        assert!((50 * 1200..=61 * 1200).contains(&total), "{total}");
        assert!(e.stage_timer * 3 >= total * 8 / 10 - 3 && e.stage_timer * 3 <= total + 3);
        let mut g = entity("oran_berry");
        g.mulch = GROWTH;
        g.mulch_duration = 5;
        with_rng(|r| g.reset_grow_timers(0, r));
        assert_eq!(g.mulch_duration, 4);
        assert!(g.growth_timer + g.stage_timer <= 31 * 1200);
    }

    #[test]
    fn process_tick_compensates() {
        let mut e = entity("oran_berry");
        e.stage_timer = 100;
        assert!(!e.process_tick(1000));
        assert_eq!(e.stage_timer, 99);
        assert!(e.process_tick(1200));
        assert_eq!(e.stage_timer, 0);
    }

    #[test]
    fn yields_and_mulch() {
        let mut e = entity("oran_berry");
        e.mulch = RICH;
        e.mulch_duration = 5;
        with_rng(|r| e.generate_growth_points(&|_| true, r));
        // base 2-3, preferred biome +0-1, rich +1-2, capped by growth points.
        assert!((3..=6).contains(&e.growth_points.len()), "{}", e.growth_points.len());
        assert_eq!(e.mulch_duration, 4);
        let mut s = e.clone();
        s.sequence = SEQUENCE.into();
        with_rng(|r| s.shuffle_sequence(r));
        let mut sorted: Vec<char> = s.sequence.chars().collect();
        sorted.sort();
        assert_eq!(sorted.into_iter().collect::<String>(), SEQUENCE);
    }

    #[test]
    fn drops_group_and_split() {
        let mut e = entity("oran_berry");
        e.growth_points = vec!["cobblemon:oran_berry".into(), "cobblemon:lum_berry".into(), "cobblemon:oran_berry".into()];
        assert_eq!(e.drops(), vec![("cobblemon:oran_berry".into(), 2), ("cobblemon:lum_berry".into(), 1)]);
        e.growth_points = vec!["cobblemon:oran_berry".into(); 130];
        assert_eq!(e.drops().iter().map(|d| d.1).collect::<Vec<_>>(), vec![64, 64, 2]);
    }

    #[test]
    fn save_load_round_trip() {
        let mut e = entity("oran_berry");
        e.growth_points = vec!["cobblemon:oran_berry".into()];
        e.mulch = SURPRISE;
        e.mulch_duration = 2;
        e.last_tick = 77;
        assert_eq!(Entity::load(&e.save()), Some(e));
    }

    #[test]
    fn flavours_and_mutations() {
        assert_eq!(flavour("cobblemon:oran_berry", 0), 10);
        assert!(!disliked_by("oran_berry", Some(2)) && disliked_by("oran_berry", Some(0)));
        // Bold lowers attack (spicy, so it dislikes Figy), Adamant special attack (dry); Hardy dislikes nothing.
        assert_eq!((nature_disliked("bold"), nature_disliked("adamant"), nature_disliked("hardy")), (Some(0), Some(1), None));
        assert!(disliked_by("figy_berry", nature_disliked("bold")) && !disliked_by("figy_berry", nature_disliked("hardy")));
        let oran = data("oran_berry").unwrap();
        assert!(oran.mutations.contains(&("cheri_berry", "lum_berry")));
        assert_eq!(BERRIES.len(), 70);
    }
}
