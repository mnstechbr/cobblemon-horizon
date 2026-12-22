//! What Cobblemon's species dev commands change at runtime (ChangeScaleAndSize, ChangeWalkSpeed, ChangeEyeHeight,
//! TransformModelPartCommand): kept here until the game restarts, as Kotlin keeps them on the loaded species and
//! models. The renderer and the AI read them back.
//! Model transforms are local to the issuing client. Size and eye edits are shared with all viewers.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{IPayloadContext, IPayloadHandler, ModelPart, PayloadBytes, PayloadHandleError, ServerHost};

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
    walk: HashMap<String, f64>,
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

pub const OVERRIDES: &str = "cobblemon:dev_overrides";

// One species per packet, including on login. Only the server sends dimensions.
// Use absolute values because the integrated server shares this state with its client.
fn snapshot(s: &State, species: &str) -> Value {
    let size = s.sizes.get(species).map(|v| [v.scale, v.width, v.height]);
    let eyes = s.eyes.get(species).copied().unwrap_or_default();
    serde_json::json!([species, size, eyes])
}

pub(super) fn broadcast(host: &mut dyn ServerHost, species: &str) {
    let data = with(|s| snapshot(s, species));
    for p in host.players().server_players() {
        super::tools::send(host, p.uuid(), OVERRIDES, &data);
    }
}

pub fn logged_in(host: &mut dyn ServerHost, player: u128) {
    let edits = with(|s| {
        s.sizes.keys().chain(s.eyes.keys().filter(|k| !s.sizes.contains_key(*k)))
            .map(|k| snapshot(s, k)).collect::<Vec<_>>()
    });
    for data in edits {
        super::tools::send(host, player, OVERRIDES, &data);
    }
}

pub fn disconnect() {
    with(|s| {
        s.walk.clear();
        s.sizes.clear();
        s.eyes.clear();
        s.parts.clear();
    });
}

type Dimensions = (String, Option<[f32; 3]>, [Option<f32>; 3]);
type PartEdit = (String, String, String, [f32; 3]);

fn apply_packet(bytes: &[u8]) {
    if let Ok((species, size, eyes)) = serde_json::from_slice::<Dimensions>(bytes) {
        with(|s| {
            if let Some([scale, width, height]) = size {
                s.sizes.insert(species.clone(), Size { scale, width, height });
            }
            s.eyes.insert(species, eyes);
        });
    } else if let Ok((species, part, kind, values)) = serde_json::from_slice::<PartEdit>(bytes) {
        if matches!(kind.as_str(), "position" | "rotation" | "scale") {
            transform_part(&species, &part, &kind, values);
        }
    }
}

pub struct OverridesHandler;

impl IPayloadHandler for OverridesHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        apply_packet(&payload.0);
        Ok(())
    }
}

#[test]
fn visual_edits_round_trip_to_viewers() {
    let species = "dev_packet_test";
    let size = Size { scale: 0.25, width: 1.2, height: 2.5 };
    let mut server = State::default();
    server.sizes.insert(species.into(), size);
    server.eyes.insert(species.into(), [None, Some(0.5), Some(0.2)]);
    let packet = snapshot(&server, species).to_string();
    for _ in 0..2 {
        apply_packet(packet.as_bytes());
    }
    assert_eq!(self::size(species), Some(size));
    assert_eq!(eye_height(species, 0), None);
    assert_eq!(eye_height(species, 1), Some(0.5));
    assert_eq!(eye_height(species, 2), Some(0.2));
    apply_packet(br#"["dev_packet_test","head","bogus",[1,2,3]]"#);
    assert!(part_transforms(species).is_empty());
    apply_packet(br#"["dev_packet_test","head","position",[1,2,3]]"#);
    assert_eq!(part_transforms(species)[0].1.position, [1.0, 2.0, 3.0]);
}

pub fn set_size(species: &str, size: Size) {
    with(|s| s.sizes.insert(species.into(), size));
}

/// Species.baseScale and hitbox set by /changescaleandsize.
pub fn size(species: &str) -> Option<Size> {
    with(|s| s.sizes.get(species).copied())
}

pub fn set_walk_speed(species: &str, speed: f64) {
    with(|s| s.walk.insert(species.into(), speed));
}

pub fn walk_speed(species: &str) -> Option<f64> {
    with(|s| s.walk.get(species).copied())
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
    assert_eq!(walk_speed("devtest"), None);
    set_walk_speed("devtest", 0.8);
    assert_eq!(walk_speed("devtest"), Some(0.8));
    set_walk_speed("devtest", 0.6);
    assert_eq!(walk_speed("devtest"), Some(0.6));
    transform_part("devtest", "head", "rotation", [1.0, 0.0, 0.0]);
    transform_part("devtest", "head", "scale", [2.0, 2.0, 2.0]);
    let t = part_transforms("devtest");
    assert_eq!((t.len(), t[0].1.rotation[0], t[0].1.scale[1], t[0].1.position[0]), (1, 1.0, 2.0, 0.0));
}
