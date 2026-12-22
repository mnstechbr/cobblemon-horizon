//! MoveInstruction's action effects: the move's timeline from data/cobblemon/action_effects/moves (bundled by
//! tools/gen_action_effects.py), run with its conditions settled up front from the instructions after the move.

use mod_api::ServerHost;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn timelines() -> &'static HashMap<String, Value> {
    static T: OnceLock<HashMap<String, Value>> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(include_str!("../../assets/cobblemon/action_effects.json")).unwrap_or_default())
}

/// An effect due later on the server: (ticks left, entity, what).
enum Act {
    Anim(Vec<String>),
    Sound(String),
}
static DUE: Mutex<Vec<(u32, u32, Act)>> = Mutex::new(Vec::new());

/// Every server tick: play the effects whose time came.
pub(crate) fn tick(host: &mut dyn ServerHost) {
    face(host);
    let mut all = DUE.lock().unwrap();
    all.iter_mut().for_each(|d| d.0 = d.0.saturating_sub(1));
    let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|d| d.0 == 0);
    *all = later;
    drop(all);
    for (_, id, act) in now {
        match act {
            Act::Anim(names) => crate::render::play_animation(host, id, &names.iter().map(String::as_str).collect::<Vec<_>>()),
            Act::Sound(s) => {
                if let Some(e) = host.entity(id) {
                    e.play_sound(host, &s, 1.0, 1.0);
                }
            }
        }
    }
}

/// One of the action's entities: the user, or the target.
struct Ent<'a> {
    id: u32,
    ident: &'a str,
    user: bool,
    on_ground: bool,
}

impl<'a> Ent<'a> {
    fn snapshot(host: &dyn ServerHost, id: u32, ident: &'a str, user: bool) -> Self {
        // Like the other timeline conditions, evaluate at dispatch. A missing
        // entity is not evidence of contact with the ground.
        let on_ground = host.entity(id).and_then(|e| e.on_ground(host)) == Some(true);
        Self { id, ident, user, on_ground }
    }
}

/// The MoLang context: the move and what the instructions after it say happened.
pub(crate) struct Ctx<'a> {
    pub mv: &'a str,
    pub category: &'a str,
    pub kind: &'a str,
    /// Instruction lines after the move, up to the next move or turn.
    pub after: Vec<String>,
}

impl Ctx<'_> {
    /// Lines of `kind` whose argument `arg` (1-based field) is `ident`, or any line of `kind` with no ident.
    fn has(&self, kind: &str, arg: usize, ident: Option<&str>) -> bool {
        self.after.iter().any(|l| {
            let f: Vec<&str> = l.trim_start_matches('|').split('|').collect();
            f[0] == kind && ident.is_none_or(|i| f.get(arg).is_some_and(|a| same(a, i))) && !(kind == "-damage" && l.contains("[from]"))
        })
    }
    fn hit_count(&self) -> f64 {
        self.after.iter().find_map(|l| l.strip_prefix("|-hitcount|")?.split('|').nth(1)?.trim().parse().ok()).unwrap_or(0.0)
    }
}

/// Two Showdown idents name the same Pokémon (`p2a: x` / `p2: x`).
fn same(a: &str, b: &str) -> bool {
    let k = |s: &str| s.split_once(": ").map(|(p, n)| (p.chars().take(2).collect::<String>(), n.trim().to_owned()));
    k(a).is_some() && k(a) == k(b)
}

#[derive(PartialEq, Debug)]
enum V {
    N(f64),
    S(String),
}

/// A query or literal of the action-effect conditions.
fn value(c: &Ctx, e: Option<&Ent>, s: &str) -> V {
    let s = s.trim();
    let b = |x: bool| V::N(x as u8 as f64);
    let ident = e.map(|e| e.ident);
    let arg = |q: &str| s.strip_prefix(q).filter(|r| r.starts_with('(')).map(|_| ident);
    match s {
        "true" => return b(true),
        "false" => return b(false),
        "q.entity.is_user" => return b(e.is_some_and(|e| e.user)),
        "q.entity.is_on_ground" => return b(e.is_some_and(|e| e.on_ground)),
        "q.missed" => return b(c.has("-miss", 2, None)),
        "q.failed" => return b(c.has("-fail", 1, None)),
        "q.target_fainted" => return b(c.has("faint", 1, None)),
        "q.hit_count" => return V::N(c.hit_count()),
        // walkingInBattleAnimations defaults to false.
        "q.do_effect_walks" => return b(false),
        "q.move.name" => return V::S(c.mv.into()),
        "q.move.damage_category" => return V::S(c.category.into()),
        "q.move.type" => return V::S(c.kind.into()),
        _ => {}
    }
    if let Some(i) = arg("q.missed") {
        return b(c.has("-miss", 2, i));
    }
    if let Some(i) = arg("q.failed") {
        return b(c.has("-fail", 1, i));
    }
    if let Some(i) = arg("q.hurt") {
        return b(c.has("-damage", 1, i));
    }
    if let Some(n) = s.parse::<f64>().ok() {
        return V::N(n);
    }
    V::S(s.trim_matches('\'').into())
}

/// `a && b && …`, each a query, or `x <op> y`. An empty condition is true.
fn cond(c: &Ctx, e: Option<&Ent>, s: &str) -> bool {
    s.split("&&").all(|t| {
        for op in ["==", "!=", ">=", "<=", ">", "<"] {
            if let Some((l, r)) = t.split_once(op) {
                let (l, r) = (value(c, e, l), value(c, e, r));
                let n = |v: &V| if let V::N(n) = v { Some(*n) } else { None };
                return match (op, n(&l), n(&r)) {
                    ("==", ..) => l == r,
                    ("!=", ..) => l != r,
                    (">=", Some(a), Some(b)) => a >= b,
                    ("<=", Some(a), Some(b)) => a <= b,
                    (">", Some(a), Some(b)) => a > b,
                    ("<", Some(a), Some(b)) => a < b,
                    _ => false,
                };
            }
        }
        t.trim().is_empty() || value(c, e, t) == V::N(1.0)
    })
}

/// A string expression: `'a' + q.move.type`, a query, or a bare id.
fn text(c: &Ctx, s: &str) -> String {
    s.split('+').map(|p| match value(c, None, p) { V::S(s) => s, V::N(n) => n.to_string() }).collect()
}

/// Seconds (a number or `cond ? a : b`) in ticks.
fn ticks(c: &Ctx, v: &Value) -> u32 {
    let secs = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => match s.split_once('?').and_then(|(q, r)| Some((q, r.split_once(':')?))) {
            Some((q, (a, b))) => text(c, if cond(c, None, q) { a } else { b }).trim().parse().unwrap_or(0.0),
            None => s.trim().parse().unwrap_or(0.0),
        },
        _ => 0.0,
    };
    (secs * 20.0).round() as u32
}

/// `'x'` arguments of a call `name(…)` in `s`.
fn args<'a>(s: &'a str, name: &str) -> Option<Vec<&'a str>> {
    let r = &s[s.find(name)? + name.len()..];
    let r = r.strip_prefix('(')?;
    Some(r.split('\'').skip(1).step_by(2).collect())
}

fn sound_id(s: &str) -> String {
    if s.contains(':') { s.into() } else { format!("cobblemon:{s}") }
}

enum Cue<'a> {
    Deferred(Act),
    Particles(&'a str, &'a str, Option<(u32, &'a str)>),
}

fn run(host: &mut dyn ServerHost, c: &Ctx, ents: &[Ent], kfs: &[Value], t: &mut u32, hold: &mut Option<u32>) {
    schedule(&mut |at, id, cue| match cue {
        Cue::Deferred(act) => DUE.lock().unwrap().push((at + 1, id, act)),
        Cue::Particles(fx, locs, aim) => crate::particles::play_aimed(host, id, fx, locs, at, aim),
    }, c, ents, kfs, t, hold)
}

/// Runs a timeline from tick `t`; gives the tick the "effects" hold lifts at, if it does.
fn schedule(emit: &mut impl FnMut(u32, u32, Cue), c: &Ctx, ents: &[Ent], kfs: &[Value], t: &mut u32, hold: &mut Option<u32>) {
    for k in kfs {
        let Some(ty) = k["type"].as_str() else { continue }; // walking keyframes (save_position, …) aren't ported
        let ok = |e: &Ent, def: &str| cond(c, Some(e), k["entityCondition"].as_str().unwrap_or(def));
        let list = |f: &str| k[f].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>());
        match ty {
            "pause" if cond(c, None, k["condition"].as_str().unwrap_or("")) => *t += ticks(c, &k["pause"]),
            "sequence" if cond(c, None, k["condition"].as_str().unwrap_or("")) => {
                schedule(emit, c, ents, k["keyframes"].as_array().map_or(&[], Vec::as_slice), t, hold)
            }
            "remove_holds" if list("holds").is_some_and(|h| h.contains(&"effects")) => *hold = hold.or(Some(*t)),
            "animation" => {
                let names: Vec<String> = list("animation").unwrap_or_default().iter().map(|n| text(c, n)).collect();
                for e in ents.iter().filter(|e| ok(e, "q.entity.is_user")) {
                    emit(*t, e.id, Cue::Deferred(Act::Anim(names.clone())));
                }
            }
            "entity_particles" => {
                let effect = text(c, k["effect"].as_str().unwrap_or(""));
                // damage_infestation in 1.8.4 misspells the effect used by the move itself.
                let effect = match (c.mv, effect.as_str()) {
                    ("damage_infestation", "cobblemon:intestation_targetsmallhits") => "cobblemon:infestation_targetsmallhits",
                    (_, name) => name,
                };
                let locs = list("locators").unwrap_or(vec!["target"]).join(",");
                let aim = list("targetLocators").map(|l| l.join(","));
                for e in ents.iter().filter(|e| ok(e, "q.entity.is_user")) {
                    match &aim {
                        Some(tl) => {
                            for to in ents.iter().filter(|x| !x.user) {
                                emit(*t, e.id, Cue::Particles(effect, &locs, Some((to.id, tl))));
                            }
                        }
                        None => emit(*t, e.id, Cue::Particles(effect, &locs, None)),
                    }
                }
            }
            "entity_sound" => {
                let s = sound_id(&text(c, k["sound"].as_str().unwrap_or("")));
                for e in ents.iter().filter(|e| ok(e, "q.entity.is_user")) {
                    emit(*t, e.id, Cue::Deferred(Act::Sound(s.clone())));
                }
            }
            "entity_molang" => {
                for e in ents.iter().filter(|e| ok(e, "q.entity.is_user")) {
                    for x in list("expressions").unwrap_or_default() {
                        if let Some(a) = args(x, "q.sound").filter(|a| !a.is_empty()) {
                            emit(*t, e.id, Cue::Deferred(Act::Sound(sound_id(a[0]))));
                        } else if let Some([g, n]) = args(x, "q.bedrock_stateful").as_deref() {
                            emit(*t, e.id, Cue::Deferred(Act::Anim(vec![format!("animation.{g}.{n}")])));
                        } else if let Some([fx, l]) = args(x, "q.particle").as_deref() {
                            emit(*t, e.id, Cue::Particles(fx, l, None));
                        }
                    }
                }
            }
            _ => {}
        }
        // AnimationActionEffectKeyframe, entity_particles and entity_molang wait their delay after playing.
        if k.get("delay").is_some() && ty != "pause" {
            *t += ticks(c, &k["delay"]);
        }
    }
}

/// MoveInstruction: play the timeline once with the user and all targets together.
/// Gives (ticks until its "effects" hold lifts, ticks until it ends).
// shortcut: walking keyframes are skipped.
fn play_move(host: &mut dyn ServerHost, c: &Ctx, species: &str, user: (Option<u32>, &str), targets: &[(u32, &str)]) -> (u32, u32) {
    let all = timelines();
    let species: String = species.rsplit(':').next().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    let Some(tl) = all.get(&format!("{}_{species}", c.mv)).or_else(|| all.get(c.mv)).or_else(|| all.get("generic_move")) else { return (0, 0) };
    let mut ents = vec![];
    if let Some(id) = user.0 {
        ents.push(Ent::snapshot(host, id, user.1, true));
    }
    for &(id, ident) in targets {
        if !ents.iter().any(|e| e.id == id) {
            ents.push(Ent::snapshot(host, id, ident, false));
        }
    }
    let (mut t, mut hold) = (0, None);
    run(host, c, &ents, tl.as_array().map_or(&[], Vec::as_slice), &mut t, &mut hold);
    (hold.unwrap_or(t), t)
}

/// A non-move instruction's action effect (boost, a status, damage_<id>, activate_<id>, start_<id>) with the
/// Pokémon as its user. False when there is no such effect.
pub(crate) fn play_effect(host: &mut dyn ServerHost, name: &str, entity: u32) -> bool {
    let Some(tl) = timelines().get(name) else { return false };
    let c = Ctx { mv: name, category: "", kind: "", after: vec![] };
    let (mut t, mut hold) = (0, None);
    let actor = Ent::snapshot(host, entity, "", true);
    run(host, &c, &[actor], tl.as_array().map_or(&[], Vec::as_slice), &mut t, &mut hold);
    true
}

/// MoveInstruction for a battle: the move's effects, then the instructions after it wait for its hold.
pub(crate) fn on_move(
    host: &mut dyn ServerHost, battle: super::BattleId, mv: &str, species: &str,
    user: &str, target: &str, spread: Option<Vec<String>>, entity_at: impl Fn(&str) -> Option<u32>,
) {
    let user_id = entity_at(user);
    let primary = entity_at(target);
    // MoveInstruction: the user and its target remember each other as TARGETED_BATTLE_POKEMON.
    if let (Some(u), Some(t)) = (user_id, primary) && u != t {
        let mut m = TARGETED.lock().unwrap();
        m.retain(|(a, _)| *a != u && *a != t);
        m.extend([(u, t), (t, u)]);
    }
    let Some(d) = crate::party::move_data(mv) else { return };
    let c = Ctx { mv, category: &d.category, kind: &d.kind, after: super::protocol::upcoming(battle) };
    let targets: Vec<_> = match &spread {
        Some(idents) => idents.iter().filter_map(|i| Some((entity_at(i)?, i.as_str()))).collect(),
        None => primary.into_iter().map(|id| (id, target)).collect(),
    };
    let (hold, total) = play_move(host, &c, species, (user_id, user), &targets);
    super::protocol::hold(battle, hold, total);
}

static TARGETED: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

/// LookAtTargetedBattlePokemonTask (pokemon_battles' look_at_target): each Pokémon out in a battle faces its targeted
/// opponent, else the nearest one on the other side.
fn face(host: &mut dyn ServerHost) {
    let sides = super::sides();
    let pos = |host: &dyn ServerHost, id: u32| host.entity(id).and_then(|e| e.position(host));
    let mut seen = vec![];
    for (a, b) in &sides {
        for (me, foes) in [(a, b), (b, a)] {
            for &id in me {
                seen.push(id);
                let Some(p) = pos(&*host, id) else { continue };
                let targeted = TARGETED.lock().unwrap().iter().find(|t| t.0 == id).map(|t| t.1).filter(|t| foes.contains(t));
                let to = targeted.and_then(|t| pos(&*host, t)).or_else(|| {
                    foes.iter().filter_map(|&f| pos(&*host, f)).min_by(|x, y| dist2(p, *x).total_cmp(&dist2(p, *y)))
                });
                let (Some(to), Some(e)) = (to, host.entity(id)) else { continue };
                let y = yaw_to(p, to);
                let _ = e.set_rotation(host, y, 0.0);
                let _ = e.set_head_yaw(host, y);
            }
        }
    }
    TARGETED.lock().unwrap().retain(|t| seen.contains(&t.0));
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

/// Minecraft's yaw from `from` toward `to`: 0 faces +z (south), -90 faces +x (east).
fn yaw_to(from: [f64; 3], to: [f64; 3]) -> f32 {
    (-(to[0] - from[0])).atan2(to[2] - from[2]).to_degrees() as f32
}

#[cfg(test)]
#[test]
fn faces_the_target() {
    assert_eq!(yaw_to([0.0; 3], [0.0, 0.0, 5.0]), 0.0);
    assert_eq!(yaw_to([0.0; 3], [5.0, 0.0, 0.0]), -90.0);
    assert_eq!(yaw_to([0.0; 3], [-5.0, 0.0, 0.0]), 90.0);
}

#[cfg(test)]
#[test]
fn flamethrower_targets_the_opponent_and_distinguishes_hits_from_misses() {
    let ents = [
        Ent { id: 1, ident: "p1a: u", user: true, on_ground: true },
        Ent { id: 2, ident: "p2a: t", user: false, on_ground: true },
    ];
    for (line, contact, hurt) in [
        ("|-damage|p2a: t|20/100", true, true),
        ("|-miss|p1a: u|p2a: t", false, false),
        ("|-damage|p2a: t|20/100|[from] psn", true, false),
    ] {
        let c = Ctx { mv: "flamethrower", category: "special", kind: "fire", after: vec![line.into()] };
        let mut actions = vec![];
        let (mut end, mut hold) = (0, None);
        schedule(&mut |at, id, cue| match cue {
            Cue::Deferred(Act::Anim(names)) => actions.push((at, id, names[0].clone())),
            Cue::Particles(fx, locs, aim) => {
                if fx == "cobblemon:flamethrower_actor" {
                    assert_eq!((locs, aim), ("special,target", Some((2, "middle"))));
                }
                actions.push((at, id, fx.to_owned()));
            }
            _ => {}
        }, &c, &ents, timelines()[c.mv].as_array().unwrap(), &mut end, &mut hold);
        let has = |t, id, name: &str| actions.contains(&(t, id, name.to_owned()));
        assert!(has(0, 1, "flamethrower"));
        assert!(has(25, 1, "cobblemon:flamethrower_actor"));
        assert_eq!(has(30, 2, "cobblemon:flamethrower_target"), contact);
        assert_eq!(has(30, 2, "recoil"), hurt);
        assert_eq!(has(43, 2, "cobblemon:flamethrower_targetburst"), hurt);
        assert_eq!((hold, end), (Some(43), 81));
    }
}

#[test]
fn blizzard_runs_one_timeline_and_aims_at_each_spread_target() {
    let ents = [
        Ent { id: 1, ident: "p1a: u", user: true, on_ground: true },
        Ent { id: 2, ident: "p2a: a", user: false, on_ground: true },
        Ent { id: 3, ident: "p2b: b", user: false, on_ground: true },
    ];
    for count in 0..=2 {
        let c = Ctx { mv: "blizzard", category: "special", kind: "ice", after: vec![] };
        let (mut end, mut hold) = (0, None);
        let (mut starts, mut aimed, mut swirls) = (0, vec![], vec![]);
        schedule(&mut |at, id, cue| match cue {
            Cue::Deferred(Act::Anim(names)) if names[0] == "blizzard" => {
                assert_eq!((at, id), (0, 1));
                starts += 1;
            }
            Cue::Particles("cobblemon:blizzard_actor", "root", Some((to, "middle"))) => {
                assert_eq!((at, id), (25, 1));
                aimed.push(to);
            }
            Cue::Particles("cobblemon:blizzard_targetswirl", "middle", None) => {
                assert_eq!(at, 31);
                swirls.push(id);
            }
            _ => {}
        }, &c, &ents[..=count], timelines()[c.mv].as_array().unwrap(), &mut end, &mut hold);
        assert_eq!(starts, 1);
        assert_eq!(aimed, [2, 3][..count]);
        assert_eq!(swirls, aimed);
        assert_eq!((hold, end), (Some(49), 81));
    }
}

#[test]
fn infestation_residual_uses_the_packaged_effect() {
    let c = Ctx { mv: "damage_infestation", category: "", kind: "", after: vec![] };
    let actor = Ent { id: 1, ident: "", user: true, on_ground: true };
    let mut small_hits = 0;
    schedule(&mut |_, _, cue| {
        if let Cue::Particles("cobblemon:infestation_targetsmallhits", "middle", None) = cue {
            small_hits += 1;
        }
    }, &c, &[actor], timelines()[c.mv].as_array().unwrap(), &mut 0, &mut None);
    assert_eq!(small_hits, 1);
}

#[test]
fn ground_effects_require_contact_and_a_hit() {
    for (mv, expected) in [("explosion", 1), ("selfdestruct", 1), ("thunder", 2)] {
        let mut c = Ctx { mv, category: "", kind: "", after: vec![] };
        let mut e = Ent { id: 2, ident: "p2a: t", user: mv != "thunder", on_ground: false };
        let checks: Vec<_> = timelines()[mv].as_array().unwrap().iter()
            .filter_map(|k| k["entityCondition"].as_str())
            .filter(|q| q.contains("is_on_ground")).collect();
        assert_eq!(checks.len(), expected, "{mv}");
        assert!(checks.iter().all(|q| !cond(&c, Some(&e), q)));
        e.on_ground = true;
        assert!(checks.iter().all(|q| cond(&c, Some(&e), q)));
        if mv == "thunder" {
            c.after.push("|-miss|p1a: u|p2a: t".into());
            assert!(checks.iter().all(|q| !cond(&c, Some(&e), q)));
        }
    }
}

#[test]
fn evaluates_conditions() {
    let c = Ctx { mv: "ember", category: "special", kind: "fire", after: vec!["|-miss|p1a: u|p2a: t".into(), "|-hitcount|p2a: t|3".into()] };
    let t = Ent { id: 2, ident: "p2a: t", user: false, on_ground: false };
    assert!(!cond(&c, Some(&t), "q.entity.is_user == false && q.missed(q.entity.uuid) == false"));
    assert!(cond(&c, Some(&t), "q.entity.is_user == false && q.hit_count >= 3"));
    assert!(cond(&c, None, "q.move.damage_category != 'status'"));
    assert!(!cond(&c, None, "q.do_effect_walks"));
    assert_eq!(text(&c, "'cobblemon:impact_' + q.move.type"), "cobblemon:impact_fire");
    assert_eq!(ticks(&c, &Value::String("q.do_effect_walks ? 3 : 1".into())), 20);
    assert_eq!(args("q.play_animation(q.bedrock_stateful('tackle', 'actor'))", "q.bedrock_stateful"), Some(vec!["tackle", "actor"]));
}

#[cfg(test)]
pub(crate) fn names() -> Vec<&'static str> {
    timelines().keys().map(String::as_str).collect()
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::effects::DUE", DUE.lock().map_or(0, |g| g.len())));
    out.push(("battle::effects::TARGETED", TARGETED.lock().map_or(0, |g| g.len())));
}
