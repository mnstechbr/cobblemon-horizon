//! NPCBrain.configure: an NPC's behaviours are the auto NPC behaviours (behaviours/npc/auto) plus its class's
//! `apply_behaviours` (resolved through brain_data.rs, tools/convert_npc_brain.py), or only the list saved from the
//! NPC editor when behavioursAreCustom (commands/tools.rs); the brain runs the look tasks
//! from them each tick: look_at_speaker (a player in dialogue with it), look_at_entities (SetEntityLookTarget over
//! the nearest visible entity of look_at_entity_types within see_distance) and look_at_target (LookAtTargetSink,
//! 45-90 ticks per target).
//! In 1.8.4 the bundled classes reach little of this: ai_test applies core (follow_walk_target, look_at_target),
//! kitchen_sink names its preset under `presets`, which ApplyBehaviours doesn't read, and standard and sacchi apply
//! nothing.
//! shortcut: engine-blocked: the NPC keeps NoAI (the villager template's own brain would take over), so movement tasks (wander,
//! follow_walk_target, stay_afloat, the healing machine, fight and panic tasks) and look_at_battling_pokemon don't
//! run, and the look turns the head and body at once (no LookControl easing); upgrade when mod entity brains exist.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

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

/// The LOOK_TARGET memory: the entity and the ticks left of LookAtTargetSink.
struct Brain {
    look: Option<(u32, u32)>,
}

static NPCS: Mutex<Vec<(u32, Brain)>> = Mutex::new(vec![]);

pub fn joined(kind: &str, entity: u32) {
    if kind == super::KIND {
        NPCS.lock().unwrap().push((entity, Brain { look: None }));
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
    let mut list = std::mem::take(&mut *NPCS.lock().unwrap());
    list.retain(|(id, _)| host.entity(*id).is_some());
    for (id, b) in &mut list {
        let Some(e) = host.entity(*id) else { continue };
        let Some(class) = super::with(host, *id, |n| n.class.clone()) else { continue };
        let p = match crate::commands::tools::custom_behaviours(host, *id) {
            Some(list) => { let k = format!("\0{}", list.join("\n")); cached_plan(k, || custom_plan(&list)) }
            None => cached_plan(class.clone(), || plan(super::classes().get(&class).unwrap_or(&Value::Null))),
        };
        if p.tasks.is_empty() {
            continue;
        }
        let Some(pos) = e.position(&*host) else { continue };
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
        let (Some(te), Some(eye), true) = (target, e.eye_position(&*host), left > 0) else {
            b.look = None;
            continue;
        };
        let Some(to) = te.eye_position(&*host) else { continue };
        let (dx, dy, dz) = (to[0] - eye[0], to[1] - eye[1], to[2] - eye[2]);
        let yaw = (dz.atan2(dx).to_degrees() - 90.0) as f32;
        let pitch = (-dy.atan2((dx * dx + dz * dz).sqrt()).to_degrees()) as f32;
        let _ = e.set_rotation(host, yaw, pitch);
        let _ = e.set_head_yaw(host, yaw);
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
        let ids = applied(&serde_json::json!({"behaviours": [{"type": "apply_behaviours", "behaviours": ["cobblemon:core"]}]}));
        assert_eq!(ids.last().map(String::as_str), Some("cobblemon:core"));
    }
}
