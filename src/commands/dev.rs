//! What Cobblemon's species dev commands change at runtime (ChangeScaleAndSize, ChangeWalkSpeed, ChangeEyeHeight,
//! TransformModelPartCommand): kept here until the game restarts, as Kotlin keeps them on the loaded species and
//! models. The renderer and the AI read them back.
//! shortcut: engine-blocked: the overrides live in this process, so they reach the renderer of a single player game (Kotlin's
//! TransformModelPartCommand is client-only too) but not a remote client; eye heights are stored and shown, but
//! no API sets an entity's eye height, so they change nothing yet.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::ModelPart;

use crate::riding::props::{Props, Style};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub scale: f32,
    pub width: f32,
    pub height: f32,
}

/// A ModelPartTransformation: added position and rotation, multiplied scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for Transform {
    fn default() -> Transform {
        Transform { position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] }
    }
}

impl Transform {
    /// ModelPartTransformation.apply at intensity 1.
    pub fn apply(&self, p: &mut ModelPart) {
        p.x += self.position[0];
        p.y += self.position[1];
        p.z += self.position[2];
        p.x_rot += self.rotation[0];
        p.y_rot += self.rotation[1];
        p.z_rot += self.rotation[2];
        p.x_scale *= self.scale[0];
        p.y_scale *= self.scale[1];
        p.z_scale *= self.scale[2];
    }
}

#[derive(Default)]
struct State {
    sizes: HashMap<String, Size>,
    walk: HashMap<String, (f64, &'static Value)>,
    /// standing, flying, swimming.
    eyes: HashMap<String, [Option<f32>; 3]>,
    parts: HashMap<String, Vec<(String, Transform)>>,
    /// The riding debug screens' changes: stat ranges and setting expressions per "species/form" and style (Kotlin
    /// changes the form's rideProp), stat overrides per Pokémon uuid and style (the entity's rideStatOverrides).
    ride_ranges: HashMap<(String, Style, String), [i32; 2]>,
    ride_sets: HashMap<(String, Style, String), String>,
    ride_stats: HashMap<(String, Style, String), f64>,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(S.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

pub fn set_size(species: &str, size: Size) {
    with(|s| s.sizes.insert(species.into(), size));
}

/// Species.baseScale and hitbox set by /changescaleandsize.
pub fn size(species: &str) -> Option<Size> {
    with(|s| s.sizes.get(species).copied())
}

pub fn set_walk_speed(species: &str, speed: f64) {
    with(|s| s.walk.retain(|k, _| k != species));
    with(|s| s.walk.insert(format!("pending:{species}"), (speed, &Value::Null)));
}

/// The species' behaviour with /changewalkspeed's walk speed (`ws`); each new speed leaks one copy, only on use
/// of the dev command.
pub fn behaviour(species: &str, b: &'static Value) -> &'static Value {
    with(|s| {
        if let Some((speed, _)) = s.walk.remove(&format!("pending:{species}")) {
            let mut v = b.clone();
            v["ws"] = speed.into();
            let leaked: &'static Value = Box::leak(Box::new(v));
            s.walk.insert(species.into(), (speed, leaked));
        }
        s.walk.get(species).map_or(b, |w| w.1)
    })
}

pub fn set_eye_height(species: &str, which: usize, height: f32) {
    with(|s| s.eyes.entry(species.into()).or_default()[which] = Some(height));
}

pub fn eye_height(species: &str, which: usize) -> Option<f32> {
    with(|s| s.eyes.get(species).and_then(|e| e[which]))
}

/// TransformModelPartCommand: the part's transformation gets this type's values (others kept).
pub fn transform_part(species: &str, part: &str, kind: &str, v: [f32; 3]) {
    with(|s| {
        let list = s.parts.entry(species.into()).or_default();
        let i = list.iter().position(|(p, _)| p == part).unwrap_or_else(|| {
            list.push((part.into(), Transform::default()));
            list.len() - 1
        });
        let t = &mut list[i].1;
        match kind {
            "position" => t.position = v,
            "rotation" => t.rotation = v,
            _ => t.scale = v,
        }
    });
}

/// The transformed parts of the species' model, by bone name.
pub fn part_transforms(species: &str) -> Vec<(String, Transform)> {
    with(|s| s.parts.get(species).cloned().unwrap_or_default())
}

/// The riding debug screens' Saves (kinds "range", "set", "stat"), kept for later rides.
pub fn set_ride(kind: &str, key: &str, style: Style, name: &str, v: &Value) {
    with(|s| {
        let k = (key.to_string(), style, name.to_string());
        match kind {
            "range" => _ = v.as_array().and_then(|a| Some(s.ride_ranges.insert(k, [a.first()?.as_i64()? as i32, a.get(1)?.as_i64()? as i32]))),
            "set" => _ = v.as_str().map(|e| s.ride_sets.insert(k, e.to_string())),
            _ => _ = v.as_f64().map(|f| s.ride_stats.insert(k, f)),
        }
    })
}

/// A ride's properties with the debug screens' changes (`key` "species/form", `uuid` the Pokémon's).
pub fn ride_overrides(key: &str, uuid: &str, mut p: Props) -> Props {
    with(|s| {
        for ((k, style, stat), r) in &s.ride_ranges {
            if let Some(st) = p.styles.get_mut(style).filter(|_| k == key) {
                st.stats.insert(stat.clone(), *r);
            }
        }
        for ((k, style, name), e) in &s.ride_sets {
            if let Some(st) = p.styles.get_mut(style).filter(|_| k == key) {
                st.set.insert(name.clone(), e.clone());
            }
        }
        for ((u, style, stat), v) in &s.ride_stats {
            if u == uuid {
                p.overrides.insert((*style, stat.clone()), *v);
            }
        }
    });
    p
}

#[cfg(test)]
#[test]
fn overrides() {
    static B: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let b = B.get_or_init(|| serde_json::json!({"ws": 0.35}));
    assert_eq!(behaviour("devtest", b)["ws"], 0.35);
    set_walk_speed("devtest", 0.8);
    assert_eq!(behaviour("devtest", b)["ws"], 0.8);
    assert_eq!(behaviour("devtest", b)["ws"], 0.8);
    transform_part("devtest", "head", "rotation", [1.0, 0.0, 0.0]);
    transform_part("devtest", "head", "scale", [2.0, 2.0, 2.0]);
    let t = part_transforms("devtest");
    assert_eq!((t.len(), t[0].1.rotation[0], t[0].1.scale[1], t[0].1.position[0]), (1, 1.0, 2.0, 0.0));
}
