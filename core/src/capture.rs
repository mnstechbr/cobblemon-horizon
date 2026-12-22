//! Capturing a wild Pokémon by throwing a Poké Ball at it, in or out of battle: EmptyPokeBallEntity's flow (hit and
//! bounce back, recall, fall, shakes on the ground, then caught or broken free) with CobblemonCaptureCalculator's
//! numbers, every ball's catchRateModifier, critical captures and the balls' CaptureEffects. In a battle the throw is
//! the thrower's turn (battle::wild::capture_hit / capture_done).
use std::sync::Mutex;

use mod_api::{EntityRef, Flow, Identifier, ItemStack, LightLayer, ParticleOptions, ServerHost, Text};

use crate::ball;
use crate::battle::wild;
use crate::party::{self, rand, sendout::OUT_TAG, Pokemon};

/// The thrown balls' entity types (data/cobblemon/horizon/entity_type/thrown_<ball>.json).
const THROWN: &str = "cobblemon:thrown_";
const OPEN_AT: u32 = 4; // the client opens the ball 0.2 s into HIT
const RECALL_AT: u32 = 14; // 0.7 s
const SHUT_AT: u32 = OPEN_AT + 35; // and shuts it 1.75 s later
const DROP_AT: u32 = 44; // 2.2 s
const FALL_MAX: u32 = 30; // still falling after 1.5 s: call it landed
const FIRST_SHAKE: u32 = 20; // 1 s after landing
const SHAKE_EVERY: u32 = 25; // 1.25 s
const BREAK_DISCARD: u32 = 24; // 1.2 s

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Bounced off the Pokémon, beaming it in.
    Hit,
    Fall { since: u32 },
    Shake { landed: u32, rolls: u32 },
    /// Caught: the Pokémon joins the party at `at`.
    Caught { at: u32 },
    /// Broke free: the ball goes at `at`.
    Broken { at: u32 },
}

struct Capture {
    ball: u32,
    item: String,
    target: u32,
    player: u128,
    pokemon: Pokemon,
    /// The capture is the thrower's turn in a battle.
    battle: bool,
    shakes: u32,
    caught: bool,
    critical: bool,
    ticks: u32,
    phase: Phase,
    /// Motion to give the ball next tick (velocity, where to put it, no-gravity): what the impact event sets on the
    /// projectile does not stick, the projectile goes on with its own motion that tick.
    pending: Option<([f64; 3], Option<[f64; 3]>, Option<bool>)>,
}

static CAPTURES: Mutex<Vec<Capture>> = Mutex::new(vec![]);

/// The entity is inside a ball right now (the despawner and battles leave it alone).
pub fn busy(entity: u32) -> bool {
    CAPTURES.lock().unwrap().iter().any(|c| c.target == entity)
}

fn is_ancient(item: &str) -> bool {
    item.contains("ancient_")
}

/// What the balls' catchRateModifiers read about the throw, gathered when the ball lands.
#[derive(Default)]
struct Throw {
    /// The Pokémon is in a battle (PokemonEntity.isBattling).
    in_battle: bool,
    /// BattleModifier: the thrower's battle turn and their Pokémon on the field; None outside a battle.
    battle: Option<(u32, Vec<Pokemon>)>,
    /// WorldStateModifier reads of the Pokémon's entity: isUnderWater, getMaxLocalRawBrightness, dayTime and whether
    /// its biome is #cobblemon:is_temperate.
    underwater: bool,
    light: i32,
    day_time: i64,
    temperate: bool,
    /// The thrower's Pokédex knowledge of the species (Repeat Ball) and of its form (PokedexStatusCaptureInfluencer),
    /// and their CaughtCount (CriticalCaptureProvider), as pokedex::rank numbers.
    species_known: u8,
    form_known: u8,
    caught_count: usize,
}

/// The Pokémon's form data (types, base stats, weight in hectograms).
fn form(p: &Pokemon) -> Option<&'static crate::pokedex::Form> {
    let aspects = p.all_aspects();
    crate::pokedex::data().species.get(p.species.as_str()).map(|s| s.form(&aspects))
}

fn guaranteed(item: &str) -> bool {
    matches!(item.trim_start_matches("cobblemon:"), "master_ball" | "ancient_origin_ball")
}

/// PokeBalls' catchRateModifier for `item` on `p`: (isValid, value). The calculator only multiplies by the value of a
/// valid modifier (every ball's behaviour is MULTIPLY).
fn modifier(item: &str, p: &Pokemon, w: &Throw) -> (bool, f32) {
    let f = form(p);
    // BattleModifier: 1 outside a battle.
    let battle = |calc: &dyn Fn(u32, &[Pokemon]) -> f32| (true, w.battle.as_ref().map_or(1.0, |(turn, team)| calc(*turn, team.as_slice())));
    match item.trim_start_matches("cobblemon:") {
        "great_ball" | "sport_ball" | "ancient_great_ball" | "ancient_leaden_ball" | "ancient_wing_ball" => (true, 1.5),
        "ultra_ball" | "ancient_ultra_ball" | "ancient_gigaton_ball" | "ancient_jet_ball" => (true, 2.0),
        // SAFARI: only outside a battle.
        "safari_ball" => (!w.in_battle, 1.5),
        // BaseStatModifier(SPEED, >= 100, 4)
        "fast_ball" => (f.is_some_and(|f| f.stats[5] >= 100), 4.0),
        "level_ball" => battle(&|_, team| {
            let highest = team.iter().map(|m| m.level).max().unwrap_or(1);
            match highest {
                h if h > p.level * 4 => 4.0,
                h if h > p.level * 2 => 3.0,
                h if h > p.level => 2.0,
                _ => 1.0,
            }
        }),
        // LURE: fished out (FishingSpawnCause.FISHED_ASPECT).
        "lure_ball" => (true, if p.aspects.iter().any(|a| a == "fished") { 4.0 } else { 1.0 }),
        // WEIGHT_BASED, in hectograms; Kotlin's float ranges leave 1999-2000 and 2999-3000 at 1.
        "heavy_ball" => {
            let wt = f.map_or(0.0, |f| f.weight);
            let v = if wt >= 3000.0 {
                4.0
            } else if (2000.0..=2999.0).contains(&wt) {
                2.5
            } else if (1000.0..=1999.0).contains(&wt) {
                1.5
            } else {
                1.0
            };
            (wt >= 1000.0, v)
        }
        "love_ball" => battle(&|_, team| {
            if p.gender == "N" {
                return 1.0;
            }
            let opposite: Vec<&Pokemon> = team.iter().filter(|m| m.gender != "N" && m.gender != p.gender).collect();
            if opposite.iter().any(|m| m.species == p.species) {
                8.0
            } else if !opposite.is_empty() {
                2.5
            } else {
                1.0
            }
        }),
        // MOON_PHASES: at night, by Level.getMoonPhase (day / 24000 % 8).
        "moon_ball" => (true, if w.day_time.rem_euclid(24000) < 12000 {
            1.0
        } else {
            match w.day_time.div_euclid(24000).rem_euclid(8) {
                2 | 6 => 1.5,
                1 | 7 => 2.5,
                0 => 4.0,
                _ => 1.0,
            }
        }),
        "net_ball" => (f.is_some_and(|f| f.types.iter().any(|t| *t == "bug" || *t == "water")), 3.0),
        "dive_ball" => (true, if w.underwater { 3.5 } else { 1.0 }),
        "nest_ball" => (p.level < 30, (41.0 - p.level as f32) / 10.0),
        "repeat_ball" => (true, if w.species_known == 2 { 3.5 } else { 1.0 }),
        "timer_ball" => battle(&|turn, _| (1.0 + turn as f32 * (1229.0 / 4096.0)).min(4.0)),
        "dusk_ball" => (true, match w.light {
            0 => 3.5,
            1..=7 => 3.0,
            _ => 1.0,
        }),
        "quick_ball" => battle(&|turn, _| if turn == 1 { 5.0 } else { 1.0 }),
        "park_ball" => (true, if w.temperate { 2.5 } else { 1.0 }),
        "dream_ball" => (p.status == "slp", 4.0),
        "beast_ball" => (true, if crate::ball::ULTRA_BEASTS.contains(&p.species.as_str()) { 5.0 } else { 0.1 }),
        _ => (true, 1.0),
    }
}

/// CriticalCaptureProvider.shouldHaveCriticalCapture, by the thrower's CaughtCount (no Catching Charm).
fn critical_threshold(caught_count: usize, modified: f32) -> i32 {
    let multiplier = match caught_count {
        0..=30 => 0.0,
        31..=150 => 0.5,
        151..=300 => 1.0,
        301..=450 => 1.5,
        451..=600 => 2.0,
        _ => 2.5,
    };
    (modified * multiplier / 6.0).round() as i32
}

fn critical_roll(caught_count: usize, modified: f32) -> bool {
    (rand(256) as i32) < critical_threshold(caught_count, modified)
}

/// The outcome: shakes, success, critical (CaptureContext).
type Outcome = (u32, bool, bool);

/// PokedexStatusCaptureInfluencer.influence: a success on a form already OWNED becomes a one-shake critical.
fn influence(w: &Throw, o: Outcome) -> Outcome {
    if o.1 && w.form_known == 2 { (1, true, true) } else { o }
}

/// CobblemonCaptureCalculator.processCapture.
// Its difficulty penalty never applies in 1.8.4: findHighestThrowerLevel looks for the wild Pokémon among the
// thrower's own active Pokémon, finds no actor and returns null, so it is left out here too.
fn roll(p: &Pokemon, catch_rate: u32, item: &str, w: &Throw) -> Outcome {
    if guaranteed(item) {
        return influence(w, (4, true, false));
    }
    let modified = modified_rate(p, catch_rate, item, w);
    let critical = critical_roll(w.caught_count, modified);
    let chance = shake_probability(modified as f64);
    shake_roll(w, critical, chance)
}

fn modified_rate(p: &Pokemon, catch_rate: u32, item: &str, w: &Throw) -> f32 {
    let [max,hp,in_battle,status,level_bonus,ball_bonus] = factors(p,item,w);
    (3.0 * max - 2.0 * hp) * catch_rate as f32 * in_battle * ball_bonus / (3.0 * max) * status * level_bonus
}

fn factors(p:&Pokemon,item:&str,w:&Throw)->[f32;6] {
    let (max, hp) = (p.max_hp().max(1) as f32, p.hp as f32);
    let in_battle = if w.in_battle { 1.0 } else { 0.5 };
    let status = match p.status.as_str() {
        "slp" | "frz" => 2.5,
        "par" | "brn" | "psn" | "tox" => 1.5,
        _ => 1.0,
    };
    let level_bonus = if p.level < 13 { ((36 - 2 * p.level as i32) / 10).max(1) as f32 } else { 1.0 };
    let (valid, value) = modifier(item, p, w);
    let ball_bonus = if valid { value } else { 1.0 };
    [max,hp,in_battle,status,level_bonus,ball_bonus]
}

fn shake_roll(w: &Throw, critical: bool, chance: u32) -> Outcome {
    let mut shakes = 0;
    for i in 0..4 {
        if rand(65537) < chance {
            shakes += 1;
        }
        if i == 0 && critical {
            return (1, shakes == 1, true);
        }
    }
    influence(w, (shakes, shakes == 4, false))
}

fn shake_probability(modified: f64) -> u32 {
    (65536.0 / (255.0 / modified.max(0.0001)).powf(0.1875)).round() as u32
}

fn give_back(host: &mut dyn ServerHost, player: u128, item: &str, at: [f64; 3]) {
    let Some(p) = host.player(player) else { return };
    if p.is_creative(&*host) == Some(true) {
        return;
    }
    let (Ok(id), Some(level)) = (Identifier::parse(item), p.entity().level(&*host)) else { return };
    if let Some(key) = host.item_key(&id) {
        let _ = level.spawn_item(host, at[0], at[1], at[2], ItemStack::of(key), 10);
    }
}

fn tell(host: &mut dyn ServerHost, player: u128, key: &str, args: Vec<Text>, color: Option<&str>) {
    if let Some(p) = host.player(player) {
        let mut t = Text::translate(format!("cobblemon.{key}"), args);
        if let Some(c) = color {
            t = t.with_style(crate::battle::ui::style(false, false, Some(c)));
        }
        let _ = p.tell(host, t);
    }
}

pub fn projectile_impact(host: &mut dyn ServerHost, ev: &mut mod_api::ProjectileImpactEvent<'_>) -> Flow {
    let Some(ball_name) = ev.kind.strip_prefix(THROWN) else { return Flow::Continue };
    // A send-out ball shares the thrown_* types but is not a capture.
    let tagged = host.entity(ev.projectile).and_then(|e| e.tags(&*host)).is_some_and(|t| t.iter().any(|t| t == party::sendout::BALL_TAG));
    if tagged || party::sendout::is_ball(ev.projectile) {
        return Flow::Continue;
    }
    {
        let mut all = CAPTURES.lock().unwrap();
        if let Some(c) = all.iter_mut().find(|c| c.ball == ev.projectile) {
            // onHit / onHitBlock with a capture going: the ground ends a fall, any block stops the bounce.
            if ev.entity.is_none() {
                c.pending = Some(([0.0; 3], Some(ev.at), Some(true)));
                if let Phase::Fall { .. } = c.phase {
                    let t = c.ticks;
                    drop(all);
                    land(host, ev.projectile, t);
                }
            }
            return Flow::Cancel;
        }
    }
    let item = format!("cobblemon:{ball_name}");
    let Some(player) = host.players().server_players().into_iter().find(|p| p.entity().id() == ev.owner).map(|p| p.uuid()) else {
        return Flow::Continue;
    };
    let target = match ev.entity {
        Some(t) if ev.entity_kind.starts_with("cobblemon:") && !ev.entity_kind.starts_with(THROWN) => t,
        _ => {
            // A miss: the ball drops as an item (onHitBlock: two clouds puffing back off the block, a wood sound).
            if let Some(b) = host.entity(ev.projectile) {
                if ev.entity.is_none() {
                    if let (Some(key), Some(pos), Some(level)) = (crate::particles::cloud(), b.position(&*host), b.level(&*host)) {
                        let d = [ev.at[0] - pos[0], ev.at[1] - pos[1], ev.at[2] - pos[2]];
                        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
                        let spread = d.map(|x| -x / len * 0.1);
                        let _ = level.send_particles(host, &ParticleOptions::simple(key), None, ev.at, spread, 0.0, 2);
                    }
                }
                b.play_sound(host, "minecraft:block.wood.place", 1.0, 2.5);
            }
            give_back(host, player, &item, ev.at);
            return Flow::Continue;
        }
    };
    let Some(e) = host.entity(target) else { return Flow::Continue };
    let Some(mut pokemon) = party::entity_pokemon(host, target) else { return Flow::Continue };
    // onHitEntity's checks, in order.
    let mut battle = false;
    let refusal = if e.tags(&*host).unwrap_or_default().iter().any(|t| t == OUT_TAG) {
        Some(("capture.not_wild", vec![pokemon.name()]))
    } else if pokemon.extra.get("uncatchable").and_then(|v| v.as_bool()) == Some(true) {
        Some(("capture.cannot_be_caught", vec![]))
    } else if busy(target) {
        Some(("capture.busy", vec![pokemon.name()]))
    } else {
        match wild::capture_hit(host, player, target, &item) {
            Some(Err(key)) => Some((key, vec![pokemon.name()])),
            Some(Ok(in_battle)) => {
                pokemon = in_battle;
                battle = true;
                None
            }
            None if wild::in_battle(player) => Some(("you_in_battle", vec![])),
            None => None,
        }
    };
    if let Some((key, args)) = refusal {
        tell(host, player, key, args, Some("red"));
        give_back(host, player, &item, ev.at);
        return Flow::Continue;
    }
    crate::ai::hit_by_ball(target, ev.owner);
    let (ball_pos, target_pos) = (host.entity(ev.projectile).and_then(|b| b.position(&*host)), e.position(&*host));
    let mut bounce = None;
    if let Some(b) = host.entity(ev.projectile) {
        // attemptCatch: bounce back away from the Pokémon, turned 60° to a random side.
        let v = b.velocity(&*host).unwrap_or([0.0, 0.0, 1.0]);
        let len = v[0].hypot(v[2]).max(1e-6);
        let a = if rand(2) == 0 { 1.0 } else { -1.0 } * std::f64::consts::FRAC_PI_3;
        let (x, z) = (-v[0] / len, -v[2] / len);
        let (s, c) = a.sin_cos();
        bounce = Some(([(x * c + z * s) * 0.1, 1.0 / 3.0, (z * c - x * s) * 0.1], Some(ev.at), None));
        b.play_sound(host, "cobblemon:poke_ball.hit", 1.0, 1.0);
    }
    // The ball looks at the Pokémon it hit (HIT_TARGET_POSITION).
    let yaw = ball_pos.zip(target_pos).map(|(b, t)| (t[0] - b[0]).atan2(t[2] - b[2]).to_degrees() as f32);
    ball::send(host, ev.projectile, "idle", yaw);
    if let Some(m) = host.mob(e) {
        m.set_no_ai(host, true);
    }
    CAPTURES.lock().unwrap().push(Capture {
        ball: ev.projectile,
        item,
        target,
        player,
        pokemon,
        battle,
        shakes: 0,
        caught: false,
        critical: false,
        ticks: 0,
        phase: Phase::Hit,
        pending: bounce,
    });
    Flow::Cancel
}

/// beginCapture: the ball is on the ground; roll the shakes. A critical capture plays its own animation first and
/// shakes once, a step later.
fn land(host: &mut dyn ServerHost, ball_id: u32, t: u32) {
    let Some((player, target, pokemon, in_battle)) =
        CAPTURES.lock().unwrap().iter().find(|c| c.ball == ball_id).map(|c| (c.player, c.target, c.pokemon.clone(), c.battle))
    else {
        return;
    };
    let w = throw_state(host, player, target, &pokemon, in_battle);
    let mut all = CAPTURES.lock().unwrap();
    let Some(c) = all.iter_mut().find(|c| c.ball == ball_id) else { return };
    let catch_rate = c.pokemon.data().map_or(45, |s| s.catch_rate);
    (c.shakes, c.caught, c.critical) = roll(&c.pokemon, catch_rate, &c.item, &w);
    let ancient = is_ancient(&c.item);
    let rolls = if ancient { c.shakes.min(1) } else { c.shakes.min(3) };
    let critical = c.critical;
    // The critical step (CaptureState.CRITICAL) takes the first shake slot.
    c.phase = Phase::Shake { landed: if critical { t + SHAKE_EVERY } else { t }, rolls };
    drop(all);
    let Some(b) = host.entity(ball_id) else { return };
    b.set_velocity(host, [0.0; 3]);
    b.set_no_gravity(host, true);
    // PokeBallPosableState: CRITICAL plays "critical" and skips the bounce; the animations' sound keyframes.
    if critical {
        ball::send(host, ball_id, "critical", None);
        b.play_sound(host, "cobblemon:poke_ball.shake.critical", 1.0, 1.0);
    } else {
        ball::send(host, ball_id, "bounce", None);
        b.play_sound(host, if ancient { "cobblemon:poke_ball.bounce.ancient" } else { "cobblemon:poke_ball.bounce" }, 1.0, 1.0);
    }
}

/// What the modifiers and the critical roll read, for `player`'s ball landing under `target`.
fn throw_state(host: &mut dyn ServerHost, player: u128, target: u32, p: &Pokemon, in_battle: bool) -> Throw {
    context(host, player, target, p, in_battle, wild::capture_info(player))
}

// The caller already holds the wild battle lock during synchronization. Never call
// wild::capture_info from this path. Only the player's own packet gets these odds.
pub(crate) fn comparison(host: &mut dyn ServerHost, player: u128, target: u32, p: &Pokemon, turn: u32, active: &Pokemon) -> (Vec<f64>,serde_json::Value) {
    if p.hp == 0 || p.extra.get("uncatchable").and_then(|v| v.as_bool()) == Some(true) {
        return (vec![],serde_json::Value::Null);
    }
    let w = context(host, player, target, p, true, Some((turn, vec![active.clone()])));
    let rate = p.data().map_or(45, |s| s.catch_rate);
    let bonuses:Vec<_>=crate::ball::BALLS.iter().map(|ball| breakdown(p,rate,ball,&w)).collect();
    (crate::ball::BALLS.iter().map(|ball| estimate(p, rate, ball, &w)).collect(),serde_json::Value::Array(bonuses))
}

fn breakdown(p:&Pokemon,rate:u32,ball:&str,w:&Throw)->serde_json::Value {
    if guaranteed(ball) {return serde_json::json!({"certain":true})}
    let [max,hp,context,status,level,bonus]=factors(p,ball,w);
    let crit=critical_threshold(w.caught_count,modified_rate(p,rate,ball,w)).clamp(0,256) as f64/256.;
    serde_json::json!([bonus, (3.*max-2.*hp)/(3.*max),status,level,context,crit])
}

#[test]
fn breakdown_tracks_actual_context() {
    let mut p=Pokemon::new("pidgey",5).unwrap();
    p.status="slp".into();
    let w=Throw::default();
    let b=breakdown(&p,45,"ultra_ball",&w);
    assert_eq!(b[0],2.0);
    assert_eq!(b[2],2.5);
    assert_eq!(b[4],0.5);
    assert_eq!(breakdown(&p,45,"master_ball",&w)["certain"],true);
    let rate=(0..5).fold(45.,|a,i|a*b[i].as_f64().unwrap());
    assert!((rate-modified_rate(&p,45,"ultra_ball",&w) as f64).abs()<0.001);
}

pub(crate) fn field_estimate(host: &mut dyn ServerHost, player: u128, target: u32, ball: &str, compare:bool) -> Option<(f64,serde_json::Value,Vec<f64>)> {
    let p = party::entity_load(host, target)?;
    if busy(target) || p.hp == 0 || p.extra.get("uncatchable").and_then(|v| v.as_bool()) == Some(true) {
        return None;
    }
    let w = context(host, player, target, &p, false, None);
    let rate=p.data()?.catch_rate;
    let odds=if compare {crate::ball::BALLS.iter().map(|id|estimate(&p,rate,id,&w)).collect()} else {vec![]};
    Some((estimate(&p,rate,ball,&w),breakdown(&p,rate,ball,&w),odds))
}

fn estimate(p: &Pokemon, rate: u32, ball: &str, w: &Throw) -> f64 {
    if guaranteed(ball) { return 1.0; }
    let m = modified_rate(p, rate, ball, w);
    let crit = critical_threshold(w.caught_count, m).clamp(0, 256) as f64 / 256.0;
    let pass = shake_probability(m as f64).min(65537) as f64 / 65537.0;
    crit * pass + (1.0 - crit) * pass.powi(4)
}

#[test]
fn capture_preview_uses_one_or_four_checks() {
    let m = Pokemon::new("pidgey", 5).unwrap();
    let mut w = Throw::default();
    let prob = shake_probability(85.0) as f64 / 65537.0;
    assert!((estimate(&m, 255, "poke_ball", &w) - prob.powi(4)).abs() < 1e-9);
    w.caught_count = 700;
    assert!(estimate(&m, 255, "poke_ball", &w) > prob.powi(4));
    assert!(estimate(&m, 255, "ultra_ball", &w) > estimate(&m, 255, "poke_ball", &w));
    assert_eq!(estimate(&m, 3, "master_ball", &w), 1.0);
    w.in_battle = true;
    w.battle = Some((1, vec![]));
    assert!(estimate(&m, 35, "quick_ball", &w) > estimate(&m, 35, "timer_ball", &w));
    w.battle = Some((10, vec![]));
    assert!(estimate(&m, 35, "quick_ball", &w) < estimate(&m, 35, "timer_ball", &w));
}

fn context(host: &mut dyn ServerHost, player: u128, target: u32, p: &Pokemon, in_battle: bool, battle: Option<(u32, Vec<Pokemon>)>) -> Throw {
    let (caught_count, species_known, form_known) = crate::pokedex::capture_knowledge(host, player, p);
    let mut w = Throw { in_battle, battle, species_known, form_known, caught_count, ..Throw::default() };
    let Some(e) = host.entity(target) else { return w };
    w.underwater = e.eye_fluid(&*host).flatten().is_some_and(|f| f == "minecraft:water");
    if let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) {
        let at = pos.map(|v| v.floor() as i32);
        let dark = level.get_sky_darken(&*host).unwrap_or(0);
        let block = level.brightness(&*host, LightLayer::Block, at).unwrap_or(0);
        w.light = block.max(level.brightness(&*host, LightLayer::Sky, at).unwrap_or(0) - dark);
        w.day_time = level.day_time(&*host).unwrap_or(0);
        w.temperate = level.biome_at(&*host, at).and_then(|b| level.biome_in_tag(&*host, &b, "cobblemon:is_temperate")).unwrap_or(false);
    }
    w
}

/// PokeBallItem.throwPokeBall, applied to the ball the item just threw: shootFromRotation at the ball's throwPower,
/// tipped up by the overhand factor (5° looking level or down), then moved a block along its flight.
pub fn launched(host: &mut dyn ServerHost, player: Option<u128>, entity: u32, kind: &str) {
    let (Some(ball_name), Some(player)) = (kind.strip_prefix(THROWN), player) else { return };
    let Some(b) = host.entity(entity) else { return };
    let send_out = b.tags(&*host).is_some_and(|t| t.iter().any(|t| t == party::sendout::BALL_TAG));
    if send_out || party::sendout::is_ball(entity) {
        return;
    }
    let Some(pe) = host.player(player).map(|p| p.entity()) else { return };
    let (Some([yaw, pitch]), Some(v), Some(pos)) = (pe.rotation(&*host), b.velocity(&*host), b.position(&*host)) else { return };
    // shootFromRotation adds the shooter's movement (vertical only while airborne).
    let m = pe.velocity(&*host).unwrap_or([0.0; 3]);
    let m = [m[0], if pe.on_ground(&*host).unwrap_or(true) { 0.0 } else { m[1] }, m[2]];
    let own = [v[0] - m[0], v[1] - m[1], v[2] - m[2]];
    let len = (own[0] * own[0] + own[1] * own[1] + own[2] * own[2]).sqrt();
    if len < 1e-6 {
        return;
    }
    // Keep the throw's own spread (its offset from the look direction), turned to the overhand aim.
    let look = look_dir(pitch, yaw);
    let noise = [0, 1, 2].map(|i| own[i] / len - look[i]);
    let overhand = if pitch < 0.0 { 5.0 * pitch.to_radians().cos() } else { 5.0 };
    let aim = look_dir(pitch - overhand, yaw);
    let d = [0, 1, 2].map(|i| aim[i] + noise[i]);
    let dl = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
    let power = ball::throw_power(ball_name) as f64;
    let new = [0, 1, 2].map(|i| d[i] / dl * power + m[i]);
    let nl = (new[0] * new[0] + new[1] * new[1] + new[2] * new[2]).sqrt().max(1e-6);
    // teleport_to clears the velocity, so it goes first.
    b.teleport_to(host, [0, 1, 2].map(|i| pos[i] + new[i] / nl), None);
    b.set_velocity(host, new);
    if ball_name == "dive_ball" {
        DIVE.lock().unwrap().push(entity);
    }
}

/// Entity.calculateViewVector.
fn look_dir(pitch: f32, yaw: f32) -> [f64; 3] {
    let (x, y) = ((pitch as f64).to_radians(), (yaw as f64).to_radians());
    [-y.sin() * x.cos(), -x.sin(), y.cos() * x.cos()]
}

/// Dive Balls in flight (waterDragValue 0.99 instead of PokeBall's default 0.8).
static DIVE: Mutex<Vec<u32>> = Mutex::new(vec![]);

/// ThrownEntityMixin: in water a thrown ball keeps its PokeBall.waterDragValue of its speed each tick instead of
/// vanilla's 0.8. Only the Dive Ball differs (0.99), so its velocity is given back the difference after the
/// projectile's own tick: v = (v' + g) * 0.99 / 0.8 - g, with the snowball template's gravity 0.03.
fn dive_drag(host: &mut dyn ServerHost) {
    const G: f64 = 0.03;
    let ids = std::mem::take(&mut *DIVE.lock().unwrap());
    let mut keep = vec![];
    for id in ids {
        let Some(b) = host.entity(id) else { continue };
        if CAPTURES.lock().unwrap().iter().any(|c| c.ball == id) {
            continue; // hit a Pokémon: the capture moves it from now on
        }
        keep.push(id);
        let (Some(pos), Some(v), Some(level)) = (b.position(&*host), b.velocity(&*host), b.level(&*host)) else { continue };
        let at = pos.map(|x| x.floor() as i32);
        let wet = level.fluid_state(&*host, at).is_some_and(|f| f.amount > 0 && f.fluid.id(&*host).contains("water"));
        if wet {
            let k = 0.99 / 0.8;
            b.set_velocity(host, [v[0] * k, (v[1] + G) * k - G, v[2] * k]);
        }
    }
    keep.truncate(64);
    DIVE.lock().unwrap().extend(keep);
}

pub fn tick(host: &mut dyn ServerHost) {
    dive_drag(host);
    let mut all = std::mem::take(&mut *CAPTURES.lock().unwrap());
    for c in &mut all {
        c.ticks += 1;
    }
    CAPTURES.lock().unwrap().extend(all);
    // One at a time, unlocked: a step may call land(), which locks.
    let ids: Vec<u32> = CAPTURES.lock().unwrap().iter().map(|c| c.ball).collect();
    for id in ids {
        if !step(host, id) {
            CAPTURES.lock().unwrap().retain(|c| c.ball != id);
        }
    }
}

/// One tick of a capture; false once it is over.
fn step(host: &mut dyn ServerHost, id: u32) -> bool {
    let Some((target_id, t, phase, item)) =
        CAPTURES.lock().unwrap().iter().find(|c| c.ball == id).map(|c| (c.target, c.ticks, c.phase, c.item.clone()))
    else {
        return false;
    };
    let ancient = is_ancient(&item);
    let suffix = if ancient { ".ancient" } else { "" };
    let (Some(ball), Some(target)) = (host.entity(id), host.entity(target_id)) else {
        // The ball or the Pokémon vanished (unloaded, killed): undo what we can.
        if !matches!(phase, Phase::Caught { .. } | Phase::Broken { .. }) {
            if let Some(c) = take(id) {
                if c.battle {
                    wild::capture_done(host, c.target, false);
                }
            }
            if let Some(t) = host.entity(target_id) {
                release(host, t, None);
            }
        }
        if let Some(b) = host.entity(id) {
            b.discard(host);
        }
        return false;
    };
    let pending = CAPTURES.lock().unwrap().iter_mut().find(|c| c.ball == id).and_then(|c| c.pending.take());
    if let Some((v, at, no_gravity)) = pending {
        // teleport_to clears the velocity, so it goes first.
        if let Some(at) = at {
            ball.teleport_to(host, at, None);
        }
        ball.set_velocity(host, v);
        if let Some(g) = no_gravity {
            ball.set_no_gravity(host, g);
        }
    }
    match phase {
        Phase::Hit => {
            if t == OPEN_AT {
                ball::send(host, id, "open", None);
            } else if t == RECALL_AT {
                // Start beaming them up.
                ball.set_velocity(host, [0.0; 3]);
                ball.set_no_gravity(host, true);
                ball.play_sound(host, "cobblemon:poke_ball.recall", 0.6, 1.0);
                // beamMode 3: the red beam from the ball to the Pokémon's middle.
                if let (Some(b), Some(bb)) = (ball.position(&*host), target.bounding_box(&*host)) {
                    let mid = [(bb[0][0] + bb[1][0]) / 2.0, (bb[0][1] + bb[1][1]) / 2.0, (bb[0][2] + bb[1][2]) / 2.0];
                    ball::beam(host, id, [0, 1, 2].map(|i| mid[i] - b[i]));
                }
            } else if t == SHUT_AT {
                ball::send(host, id, "shut", None);
                ball.play_sound(host, &format!("cobblemon:poke_ball.shut{suffix}"), 1.0, 1.0);
            } else if t == DROP_AT {
                target.set_invisible(host, true);
                target.set_silent(host, true);
                ball.set_no_gravity(host, false);
                set_phase(id, Phase::Fall { since: t });
            }
            if (RECALL_AT..DROP_AT).contains(&t) {
                ball.set_velocity(host, [0.0; 3]);
            }
        }
        Phase::Fall { since } if t >= since + FALL_MAX => land(host, id, t),
        Phase::Fall { .. } => {}
        Phase::Shake { landed, rolls } => {
            if t.checked_sub(landed + FIRST_SHAKE).is_none_or(|k| k % SHAKE_EVERY != 0) {
                return true;
            }
            if rolls > 0 {
                let shakes = CAPTURES.lock().unwrap().iter().find(|c| c.ball == id).map_or(0, |c| c.shakes);
                let anim = if ancient {
                    ["weirdhop", "bighop", "midhop1", "smallhop1"][(shakes.clamp(1, 4) - 1) as usize].to_string()
                } else {
                    format!("bob{}", 1 + rand(6))
                };
                ball::send(host, id, &anim, None);
                ball.play_sound(host, &format!("cobblemon:poke_ball.shake{suffix}"), 1.0, 1.0);
                set_phase(id, Phase::Shake { landed, rolls: rolls - 1 });
            } else if CAPTURES.lock().unwrap().iter().any(|c| c.ball == id && c.caught) {
                ball::send(host, id, "capture", None);
                ball.play_sound(host, &format!("cobblemon:poke_ball.capture_succeeded{suffix}"), 1.0, 1.0);
                set_phase(id, Phase::Caught { at: t + if ancient { 36 } else { 20 } });
            } else {
                break_free(host, id, ball, target, suffix);
            }
        }
        Phase::Caught { at } if t >= at => {
            if let Some(c) = take(id) {
                caught(host, c, ball, target);
            }
            return false;
        }
        Phase::Broken { at } if t >= at => {
            ball.discard(host);
            return false;
        }
        Phase::Caught { .. } | Phase::Broken { .. } => {}
    }
    true
}

fn set_phase(id: u32, phase: Phase) {
    if let Some(c) = CAPTURES.lock().unwrap().iter_mut().find(|c| c.ball == id) {
        c.phase = phase;
    }
}

fn take(id: u32) -> Option<Capture> {
    let mut all = CAPTURES.lock().unwrap();
    let i = all.iter().position(|c| c.ball == id)?;
    Some(all.remove(i))
}

/// The Pokémon is visible again, at `at` if given; its AI wakes unless a battle holds it.
fn release(host: &mut dyn ServerHost, t: EntityRef, at: Option<[f64; 3]>) {
    if let Some(p) = at {
        crate::safe_pos::place(host, t, p);
    }
    t.set_invisible(host, false);
    t.set_silent(host, false);
    if !wild::entity_in_battle(t.id()) {
        if let Some(m) = host.mob(t) {
            m.set_no_ai(host, false);
        }
    }
}

/// breakFree: out at the ball, the battle goes on (or a sleeping wild Pokémon wakes).
fn break_free(host: &mut dyn ServerHost, id: u32, ball: EntityRef, target: EntityRef, suffix: &str) {
    let Some((player, battle, name, target_id)) =
        CAPTURES.lock().unwrap().iter().find(|c| c.ball == id).map(|c| (c.player, c.battle, c.pokemon.name(), c.target))
    else {
        return;
    };
    ball::send(host, id, "break", None);
    ball.play_sound(host, &format!("cobblemon:poke_ball.break{suffix}"), 1.0, 1.0);
    if battle {
        wild::capture_done(host, target_id, false);
    } else {
        tell(host, player, "capture.broke_free", vec![name], Some("red"));
        if let Some(mut p) = party::entity_load(host, target_id).filter(|p| p.status == "slp") {
            p.status.clear();
            party::entity_save(host, target_id, &p);
        }
    }
    let at = ball.position(&*host);
    release(host, target, at);
    // The casual sendflash at the ball 0.1 s later, and a shiny's ring after 0.5 s.
    let ball_type = CAPTURES.lock().unwrap().iter().find(|c| c.ball == id).map(|c| c.item.trim_start_matches("cobblemon:").replace('_', ""));
    if let Some(ball_type) = ball_type {
        crate::particles::play(host, target_id, &format!("cobblemon:{ball_type}/casual/sendflash"), "root", 2);
    }
    if CAPTURES.lock().unwrap().iter().any(|c| c.ball == id && c.pokemon.shiny) {
        crate::particles::play(host, target_id, "cobblemon:shiny_ring", "shiny_particles,middle", 10);
    }
    let t = CAPTURES.lock().unwrap().iter().find(|c| c.ball == id).map_or(0, |c| c.ticks);
    set_phase(id, Phase::Broken { at: t + BREAK_DISCARD });
}

/// The capture went through: the Pokémon joins the party.
fn caught(host: &mut dyn ServerHost, c: Capture, ball: EntityRef, target: EntityRef) {
    let name = c.pokemon.name();
    let mon = if c.battle {
        // The battle's copy, with its HP and status (Showdown's `>capture` ends the battle).
        wild::capture_done(host, c.target, true).unwrap_or(c.pokemon)
    } else {
        // The entity may have changed (HP) since the hit; take its saved copy.
        party::entity_load(host, c.target).unwrap_or(c.pokemon)
    };
    let mut mon = mon;
    target.discard(host);
    ball.discard(host);
    // pokemon.caughtBall = pokeBall, then the ball's CaptureEffects.
    ball::set_caught_ball(&mut mon, &c.item);
    ball::capture_effects(&mut mon, &c.item);
    party::marks::on_capture(&mut mon);
    crate::spawn::callbacks::captured(host, c.player, &mon);
    crate::advancements::on_capture(host, c.player, &mon);
    // This is the single commit point for both catch paths. A full/unavailable PC
    // must never grant XP, and command gifts/trades do not pass through here.
    let reward = crate::config::get().captureTeamXp.then(|| mon.clone());
    let stored = crate::pc::give(host, c.player, mon);
    if let Some(foe) = reward.filter(|_| stored) {
        if !c.battle || !wild::defer_capture_xp(c.player, c.target) {
            let mut team = party::load(host, c.player);
            if crate::battle::rewards::capture_xp(Some(&*host), c.player, &mut team, &foe, c.battle.then_some(&[][..]), &crate::config::get()) {
                party::save(host, c.player, &team);
            }
        }
    }
    if !c.battle {
        tell(host, c.player, "capture.succeeded", vec![name], Some("green"));
    }
}

#[cfg(test)]
#[test]
fn numbers() {
    // modified 255 (or more) always passes; a tiny one almost never does.
    assert_eq!(shake_probability(255.0), 65536);
    assert!(shake_probability(1.0) < 25000);
    let w = Throw::default();
    let mon = Pokemon::new("pidgey", 5).unwrap();
    assert_eq!(modifier("cobblemon:ultra_ball", &mon, &w), (true, 2.0));
    assert_eq!(modifier("cobblemon:poke_ball", &mon, &w).1, 1.0);
    // Level 5 Pidgey-like (catch rate 255) at full HP in a Poké Ball: (3-2)/3*255*0.5*2 = 85, about 81% per shake.
    let p = shake_probability(85.0);
    assert!((52000..54000).contains(&p), "{p}");
    // In battle (1x, not 0.5x) and asleep (2.5x), a catch-rate-255 Pokémon is always caught.
    let mut mon = Pokemon::new("pidgey", 5).unwrap();
    mon.status = "slp".into();
    let battle = Throw { in_battle: true, ..Throw::default() };
    assert_eq!(roll(&mon, 255, "cobblemon:poke_ball", &battle), (4, true, false));
    assert_eq!(roll(&mon, 3, "cobblemon:master_ball", &w), (4, true, false));
    // An owned form turns a success into a one-shake critical.
    let owned = Throw { form_known: 2, ..Throw::default() };
    assert_eq!(roll(&mon, 3, "cobblemon:master_ball", &owned), (1, true, true));
    // No critical captures under 31 species caught.
    assert!(!(0..100).any(|_| critical_roll(30, 255.0)));
    // 700 caught: round(255 * 2.5 / 6) = 106, so about 106 of 256 rolls are critical (expected 828 of 2000).
    let n = (0..2000).filter(|_| critical_roll(700, 255.0)).count();
    assert!((700..960).contains(&n), "{n}");
}

#[cfg(test)]
#[test]
fn conditional_balls() {
    let mut mon = Pokemon::new("pidgey", 10).unwrap();
    let mut w = Throw::default();
    // Battle-only balls are 1x outside a battle.
    assert_eq!(modifier("quick_ball", &mon, &w), (true, 1.0));
    assert_eq!(modifier("safari_ball", &mon, &w), (true, 1.5));
    let mut ally = Pokemon::new("pidgey", 41).unwrap();
    ally.gender = if mon.gender == "M" { "F".into() } else { "M".into() };
    w.battle = Some((1, vec![ally]));
    w.in_battle = true;
    assert_eq!(modifier("quick_ball", &mon, &w), (true, 5.0));
    assert_eq!(modifier("timer_ball", &mon, &w).1, 1.0 + 1229.0 / 4096.0);
    assert_eq!(modifier("level_ball", &mon, &w).1, 4.0);
    assert_eq!(modifier("safari_ball", &mon, &w).0, false);
    if mon.gender != "N" {
        assert_eq!(modifier("love_ball", &mon, &w).1, 8.0);
    }
    w.battle = Some((30, vec![]));
    assert_eq!(modifier("timer_ball", &mon, &w).1, 4.0);
    assert_eq!(modifier("nest_ball", &mon, &w), (true, 3.1));
    assert_eq!(modifier("dream_ball", &mon, &w).0, false);
    mon.status = "slp".into();
    assert_eq!(modifier("dream_ball", &mon, &w), (true, 4.0));
    w.light = 0;
    assert_eq!(modifier("dusk_ball", &mon, &w).1, 3.5);
    w.light = 12;
    assert_eq!(modifier("dusk_ball", &mon, &w).1, 1.0);
    // Full moon (phase 0) at night: 4x; by day 1x.
    w.day_time = 13000;
    assert_eq!(modifier("moon_ball", &mon, &w).1, 4.0);
    w.day_time = 24000 + 13000;
    assert_eq!(modifier("moon_ball", &mon, &w).1, 2.5);
    w.day_time = 1000;
    assert_eq!(modifier("moon_ball", &mon, &w).1, 1.0);
    assert_eq!(modifier("beast_ball", &mon, &w).1, 0.1);
    mon.aspects.push("fished".into());
    assert_eq!(modifier("lure_ball", &mon, &w).1, 4.0);
    // Snorlax weighs 4600 hg; Magikarp is a water type.
    let snorlax = Pokemon::new("snorlax", 10).unwrap();
    assert_eq!(modifier("heavy_ball", &snorlax, &w), (true, 4.0));
    assert_eq!(modifier("heavy_ball", &mon, &w).0, false);
    let magikarp = Pokemon::new("magikarp", 10).unwrap();
    assert_eq!(modifier("net_ball", &magikarp, &w), (true, 3.0));
    assert_eq!(modifier("fast_ball", &magikarp, &w).0, false);
    assert_eq!(look_dir(0.0, 0.0), [-0.0, -0.0, 1.0]);
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("capture::CAPTURES", CAPTURES.lock().map_or(0, |g| g.len())));
    out.push(("capture::DIVE", DIVE.lock().map_or(0, |g| g.len())));
}
