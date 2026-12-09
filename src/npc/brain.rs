//! NPCBrain.configure: an NPC's behaviours are the auto NPC behaviours (behaviours/npc/auto) plus its class's
//! `apply_behaviours` (resolved through brain_data.rs, tools/convert_npc_brain.py), or only the list saved from the
//! NPC editor when behavioursAreCustom (commands/tools.rs). The brain runs, each tick: look_at_speaker,
//! look_at_entities and look_at_target (LookAtTargetSink, 45-90 ticks per target, eased by the LookControl);
//! wander (1/120 a tick, 10 across and 5 up or down, speed 0.35, then a 100-tick path cooldown) and
//! follow_walk_target (MoveToTargetSink: 150-250 ticks, a retry 20-39 ticks after a failed path); stay_afloat; and
//! panics (switch_to_panic_when_hurt, flee_attacker for 600 ticks, walk_away_from_avoid_target, a 4-block wander
//! at flee_speed_multiplier, back to idle once nothing is avoided).
//! In 1.8.4 the bundled classes reach little of this: ai_test applies core (follow_walk_target, look_at_target),
//! kitchen_sink names its preset under `presets`, which ApplyBehaviours doesn't read, and standard and sacchi apply
//! nothing.
//! The entity is the wandering_trader template with its goals removed (no brain of its own) and NoAI off, so it
//! falls, gets pushed and floats like NPCEntity.
//! shortcut: the fight tasks (retaliates, attacks, melee), flee_nearest_hostile, the healing machine, the hover, air
//! and water wanders, look_at_battling_pokemon and run_script tasks don't run; port them when a bundled class or a
//! player's custom list needs one.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::{EntityRef, ServerHost};
use serde_json::Value;

use super::brain_data;

fn behaviours() -> &'static HashMap<String, Value> {
    static B: OnceLock<HashMap<String, Value>> = OnceLock::new();
    B.get_or_init(|| serde_json::from_str(brain_data::BEHAVIOURS).unwrap_or_default())
}

fn auto() -> &'static Vec<String> {
    static A: OnceLock<Vec<String>> = OnceLock::new();
    A.get_or_init(|| serde_json::from_str(brain_data::AUTO).unwrap_or_default())
}

/// The tasks and variables an NPC class's behaviours add (ApplyBehaviours, recursively; unknown ids skipped).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub tasks: HashSet<String>,
    pub vars: HashMap<String, String>,
}

fn apply(id: &str, plan: &mut Plan, seen: &mut HashSet<String>) {
    let key = if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") };
    if !seen.insert(key.clone()) {
        return;
    }
    let Some(b) = behaviours().get(&key) else { return };
    for t in b["tasks"].as_array().into_iter().flatten() {
        if let Some(name) = t[2]["type"].as_str() {
            plan.tasks.insert(name.into());
            // and by activity, as "idle:wander", for the tasks whose activity matters
            plan.tasks.insert(format!("{}:{name}", t[0].as_str().unwrap_or_default()));
        }
    }
    for (k, v) in b["vars"].as_object().into_iter().flatten() {
        plan.vars.insert(k.clone(), v.as_str().map_or_else(|| v.to_string(), String::from));
    }
    for n in b["apply"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        apply(n, plan, seen);
    }
}

pub fn plan(class: &Value) -> Plan {
    let mut p = Plan::default();
    let mut seen = HashSet::new();
    for a in auto() {
        apply(a, &mut p, &mut seen);
    }
    for b in class_apply(class) {
        apply(b, &mut p, &mut seen);
    }
    p
}

/// behavioursAreCustom: only ApplyBehaviours(entity.behaviours), no auto or class behaviours.
pub fn custom_plan(list: &[String]) -> Plan {
    let mut p = Plan::default();
    let mut seen = HashSet::new();
    for b in list {
        apply(b, &mut p, &mut seen);
    }
    p
}

fn class_apply(class: &Value) -> impl Iterator<Item = &str> {
    class["behaviours"].as_array().into_iter().flatten()
        .filter(|c| matches!(c["type"].as_str(), Some("apply_behaviours" | "cobblemon:apply_behaviours")))
        .flat_map(|c| c["behaviours"].as_array().or(c["behaviors"].as_array()).into_iter().flatten().filter_map(Value::as_str))
}

/// BehaviourConfigurationContext.appliedBehaviours after configure: the top-level ApplyBehaviours ids, from the
/// auto behaviours' configurations and the class's.
pub fn applied(class: &Value) -> Vec<String> {
    let mut out: Vec<String> = auto().iter().filter_map(|a| behaviours().get(a))
        .flat_map(|b| b["apply"].as_array().into_iter().flatten().filter_map(Value::as_str))
        .chain(class_apply(class)).map(String::from).collect();
    let mut seen = HashSet::new();
    out.retain(|b| seen.insert(b.clone()));
    out
}

/// The plan for a class, or for a custom list (key "\n"-joined after a NUL), cached.
fn cached_plan(key: String, make: impl FnOnce() -> Plan) -> Plan {
    static P: Mutex<Option<HashMap<String, Plan>>> = Mutex::new(None);
    let mut g = P.lock().unwrap();
    g.get_or_insert_with(HashMap::new).entry(key).or_insert_with(make).clone()
}

#[derive(Default)]
struct Brain {
    /// LOOK_TARGET: the entity and the ticks left of LookAtTargetSink.
    look: Option<(u32, u32)>,
    set_up: bool,
    /// WALK_TARGET: where, the speed modifier, and once walking the tick it started and the run's end.
    walk: Option<([f64; 3], f64, Option<(u64, u64)>)>,
    /// No new path before this tick (MoveToTargetSink's retry wait).
    wait: u64,
    /// PATH_COOLDOWN's expiry: wander doesn't pick a new spot before it.
    cooldown: u64,
    panic: bool,
    /// HURT_BY_ENTITY and AVOID_TARGET, with their expiry ticks.
    hurt_by: Option<(u32, u64)>,
    avoid: Option<(u32, u64)>,
}

static NPCS: Mutex<Vec<(u32, Brain)>> = Mutex::new(vec![]);
static HURT: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);
static NOW: AtomicU64 = AtomicU64::new(0);

pub fn joined(kind: &str, entity: u32) {
    if kind == super::KIND {
        NPCS.lock().unwrap().push((entity, Brain::default()));
    }
}

/// living_damage_post: `victim` was hurt by `attacker` (0 when no entity).
pub fn hurt(victim: u32, attacker: u32) {
    if attacker != 0 && NPCS.lock().unwrap().iter().any(|(id, _)| *id == victim) {
        HURT.lock().unwrap().push((victim, attacker));
    }
}

/// NPCEntity's mob: LivingEntity's MOVEMENT_SPEED 0.7, the template's goals gone, NoAI off, stay_afloat.
fn set_up(host: &mut dyn ServerHost, e: EntityRef, p: &Plan) {
    if let Some(l) = host.living(e) {
        l.set_attribute_base(host, "minecraft:movement_speed", 0.7);
    }
    let Some(mob) = host.mob(e) else { return };
    mob.set_no_ai(host, false);
    for g in mob.goals(&*host).unwrap_or_default() {
        mob.remove_goal(host, g.id);
    }
    for g in mob.target_goals(&*host).unwrap_or_default() {
        mob.remove_target_goal(host, g.id);
    }
    mob.set_can_float(host, p.tasks.contains("stay_afloat"));
}

/// A standing spot within `h` across and `v` up or down of `from` (LandRandomPos), as a walk target.
fn land(host: &dyn ServerHost, e: EntityRef, from: [f64; 3], h: i32, v: i32) -> Option<[f64; 3]> {
    let level = e.level(host)?;
    crate::ai::land_pos(&crate::ai::W { host, level }, from, h, v, 2).map(crate::ai::center)
}

/// The movement tasks: panics, wander and follow_walk_target.
fn movement(host: &mut dyn ServerHost, e: EntityRef, b: &mut Brain, p: &Plan, pos: [f64; 3], now: u64) {
    let Some(m) = host.mob(e) else { return };
    if super::battle::npc_in_battle(e.id()) {
        if b.walk.take().is_some() {
            m.stop(host);
        }
        return;
    }
    b.hurt_by = b.hurt_by.filter(|h| h.1 > now && host.entity(h.0).is_some());
    b.avoid = b.avoid.filter(|a| a.1 > now && host.entity(a.0).is_some());
    // switch_to_panic_when_hurt (idle, priority 10)
    if !b.panic && b.hurt_by.is_some() && p.tasks.contains("idle:switch_to_panic_when_hurt") {
        b.panic = true;
        b.walk = None;
        m.stop(host);
    }
    // flee_attacker: AVOID_TARGET on the attacker for 600 ticks
    if let Some((a, _)) = b.hurt_by.filter(|_| p.tasks.contains("flee_attacker")) {
        if b.avoid.is_none_or(|v| v.0 != a) {
            b.avoid = Some((a, now + 600));
        }
    }
    if b.panic {
        // activity_change: back to idle once AVOID_TARGET is gone
        if b.avoid.is_none() {
            b.panic = false;
        } else if b.walk.is_none() {
            // walk_away_from_avoid_target: SetWalkTargetAwayFrom(HURT_BY_ENTITY, 0.7, 9), ten blocks on
            let from = b.hurt_by.and_then(|h| host.entity(h.0)).and_then(|a| a.position(&*host)).filter(|f| dist2(*f, pos) < 81.0);
            if let Some(f) = from.filter(|_| p.tasks.contains("walk_away_from_avoid_target")) {
                let (dx, dz) = (pos[0] - f[0], pos[2] - f[2]);
                let n = (dx * dx + dz * dz).sqrt().max(1e-6);
                let aim = [pos[0] + dx / n * 10.0, pos[1], pos[2] + dz / n * 10.0];
                b.walk = (0..4).find_map(|_| land(&*host, e, aim, 6, 7)).map(|t| (t, 0.7, None));
            }
            // wander at flee_speed_multiplier, 4 blocks around
            if b.walk.is_none() && p.tasks.contains("panic:wander") {
                let speed = var(p, "flee_speed_multiplier").and_then(|v| v.parse().ok()).unwrap_or(0.5);
                b.walk = land(&*host, e, pos, 4, 4).map(|t| (t, speed, None));
            }
        }
    } else if b.walk.is_none() && now >= b.cooldown && p.tasks.contains("idle:wander") && crate::party::rand(120) == 0 {
        // wander (WanderTaskConfig: wanderChance 1/120, 10 across, 5 up or down, wanderSpeed 0.35)
        b.cooldown = now + 100;
        b.walk = land(&*host, e, pos, 10, 5).map(|t| (t, 0.35, None));
    }
    // follow_walk_target (MoveToTargetSink)
    if !p.tasks.contains("follow_walk_target") {
        return;
    }
    let Some((to, speed, run)) = b.walk else { return };
    let reached = crate::ai::block(pos) == crate::ai::block(to);
    match run {
        None if now < b.wait => {}
        None if reached => b.walk = None,
        None if m.move_to(host, to, speed) => b.walk = Some((to, speed, Some((now, now + 150 + crate::party::rand(101) as u64)))),
        None => {
            b.walk = None;
            b.wait = now + 20 + crate::party::rand(20) as u64;
        }
        Some((since, until)) => {
            if reached || (now > since + 5 && m.is_done(&*host) != Some(false)) || now > until {
                b.walk = None;
                m.stop(host);
            }
        }
    }
}

/// The MoLang-ish variable value: a quoted string loses its quotes.
fn var<'a>(p: &'a Plan, k: &str) -> Option<&'a str> {
    p.vars.get(k).map(|v| v.trim().trim_matches('\''))
}

fn visible(host: &dyn ServerHost, e: EntityRef, t: EntityRef) -> bool {
    host.living(e).and_then(|l| l.has_line_of_sight(host, t)) == Some(true)
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

pub fn tick(host: &mut dyn ServerHost) {
    let now = NOW.fetch_add(1, Ordering::Relaxed);
    let mut list = std::mem::take(&mut *NPCS.lock().unwrap());
    list.retain(|(id, _)| host.entity(*id).is_some());
    let hurt = std::mem::take(&mut *HURT.lock().unwrap());
    for (id, b) in &mut list {
        if let Some(&(_, a)) = hurt.iter().rev().find(|h| h.0 == *id) {
            b.hurt_by = Some((a, now + 100));
        }
        let Some(e) = host.entity(*id) else { continue };
        let Some(class) = super::with(host, *id, |n| n.class.clone()) else { continue };
        let p = match crate::commands::tools::custom_behaviours(host, *id) {
            Some(list) => { let k = format!("\0{}", list.join("\n")); cached_plan(k, || custom_plan(&list)) }
            None => cached_plan(class.clone(), || plan(super::classes().get(&class).unwrap_or(&Value::Null))),
        };
        if !b.set_up {
            set_up(host, e, &p);
            b.set_up = true;
        }
        if p.tasks.is_empty() {
            continue;
        }
        let Some(pos) = e.position(&*host) else { continue };
        movement(host, e, b, &p, pos, now);
        // LookAtSpeakerTask: a player in dialogue with it, kept while still one.
        if p.tasks.contains("look_at_speaker") {
            let speakers: Vec<u32> = super::dialogue::speakers(*id).into_iter().filter_map(|u| host.player(u).map(|pe| pe.entity().id())).collect();
            if b.look.is_none_or(|(t, _)| !speakers.contains(&t)) {
                b.look = speakers.get(crate::party::rand(speakers.len().max(1) as u32) as usize).map(|t| (*t, 45 + crate::party::rand(46)));
            }
        }
        // look_at_entities (SetEntityLookTarget): the nearest visible match within see_distance, with no target yet.
        if b.look.is_none() && p.tasks.contains("look_at_entities") && var(&p, "look_at_entities") != Some("false") {
            let range = var(&p, "see_distance").and_then(|v| v.parse::<f64>().ok()).unwrap_or(15.0);
            let types: Vec<&str> = var(&p, "look_at_entity_types").unwrap_or("").split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            if let Some(level) = e.level(&*host) {
                let (lo, hi) = (pos.map(|c| c - range), pos.map(|c| c + range));
                let best = level.entities_in(&*host, lo, hi).unwrap_or_default().into_iter()
                    .filter(|t| t.id() != *id && host.living(*t).is_some())
                    .filter(|t| types.is_empty() || t.kind(&*host).is_some_and(|k| types.contains(&k.id(&*host).as_str())))
                    .filter_map(|t| Some((t, dist2(pos, t.position(&*host)?))))
                    .filter(|(t, d)| *d <= range * range && visible(&*host, e, *t))
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                b.look = best.map(|(t, _)| (t.id(), 45 + crate::party::rand(46)));
            }
        }
        // look_at_target (LookAtTargetSink): face the target while it's there and seen, for its duration.
        if !p.tasks.contains("look_at_target") {
            continue;
        }
        let Some((t, left)) = b.look else { continue };
        let target = host.entity(t).filter(|te| visible(&*host, e, *te));
        let (Some(te), true) = (target, left > 0) else {
            b.look = None;
            continue;
        };
        let (Some(to), Some(m)) = (te.eye_position(&*host), host.mob(e)) else { continue };
        m.look_at(host, to);
        b.look = Some((t, left - 1));
    }
    let mut g = NPCS.lock().unwrap();
    list.append(&mut g);
    *g = list;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_behaviours() {
        let core = plan(&serde_json::json!({"behaviours": [{"type": "apply_behaviours", "behaviours": ["cobblemon:core"]}]}));
        assert!(core.tasks.contains("look_at_target") && core.tasks.contains("follow_walk_target"));
        // presets aren't read by ApplyBehaviours
        let sink = plan(&serde_json::json!({"behaviours": [{"type": "apply_behaviours", "presets": ["cobblemon:kitchen_sink"]}]}));
        assert!(!sink.tasks.contains("wander"));
        let p = plan(&serde_json::json!({"behaviours": [{"type": "apply_behaviours", "behaviours": ["looks_at_players"]}]}));
        assert_eq!(var(&p, "look_at_entity_types"), Some("minecraft:player"));
        // a custom list skips the auto behaviours and the class
        let c = custom_plan(&["cobblemon:core".into()]);
        assert!(c.tasks.contains("look_at_target") && !c.tasks.contains("look_at_speaker"));
        assert!(custom_plan(&[]).tasks.is_empty());
        // the activity-keyed names: panics' wander is only a panic one
        let panics = custom_plan(&["cobblemon:panics".into()]);
        assert!(panics.tasks.contains("panic:wander") && !panics.tasks.contains("idle:wander"));
        assert!(custom_plan(&["cobblemon:wanders".into()]).tasks.contains("idle:wander"));
        let ids = applied(&serde_json::json!({"behaviours": [{"type": "apply_behaviours", "behaviours": ["cobblemon:core"]}]}));
        assert_eq!(ids.last().map(String::as_str), Some("cobblemon:core"));
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("npc::brain::NPCS", NPCS.lock().map_or(0, |g| g.len())));
    out.push(("npc::brain::HURT", HURT.lock().map_or(0, |g| g.len())));
}
