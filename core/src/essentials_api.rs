//! Public hooks consumed by the optional Essentials package.
//! No registration means vanilla capture, pasture and label behavior.
use mod_api::{ClientHost, Host, RenderTypeRef, ServerHost, Text};
use serde_json::{Map, Value};
use std::sync::OnceLock;

pub use crate::ball::BALLS;
pub use crate::battle::rewards::{evs, experience, experience_raw};
pub use crate::config::Config;
pub use crate::party::{PARTY_SIZE, Pokemon, uuid_string};
pub use crate::pokedex::{form_knowledge, rank, species_knowledge};
pub use crate::toast::show as show_toast;

/// Registration only publishes immutable callbacks, never a held lock. Hooks
/// may run on the render and server threads at the same time.
pub struct Callbacks {
    pub capture_xp:
        fn(Option<&dyn Host>, u128, &mut [Pokemon], &Pokemon, Option<&[String]>, &Config) -> bool,
    pub protect: fn(u32, &str, &str, &Config) -> bool,
    pub cleanup: fn(&mut dyn ServerHost, bool),
    pub stop: fn(),
    pub badge: fn(u8, &[String], f32, Text, bool, &Config) -> Option<(Text, Option<Text>)>,
    pub sync: fn(&mut Map<String, Value>, &Map<String, Value>, bool, bool) -> Vec<(String, String)>,
    pub notify: fn(&str, &str),
    pub style: fn(i32) -> &'static str,
    pub icon_path: fn(i32, &str, &[Value]) -> String,
    pub icon: fn(&mut dyn ClientHost, &str) -> Option<RenderTypeRef>,
}

pub const LABEL_ELEMENTS: [&str; 6] = ["ball", "shiny", "alpha", "gender", "size", "name"];

/// Always retain each element once, even for an incomplete user-specified order.
pub fn label_order(raw: &str) -> [usize; 6] {
    let mut order = [usize::MAX; 6];
    let mut count = 0;
    for key in raw.split(',').chain(LABEL_ELEMENTS) {
        if let Some(index) = LABEL_ELEMENTS.iter().position(|k| key.trim().eq_ignore_ascii_case(k)) {
            if !order.contains(&index) {
                order[count] = index;
                count += 1;
                if count == order.len() { break; }
            }
        }
    }
    order
}

static HOOKS: OnceLock<Callbacks> = OnceLock::new();

pub fn register(callbacks: Callbacks) {
    // A launcher can rebuild the registry on resource reload.
    let _ = HOOKS.set(callbacks);
}

pub(crate) fn hooks() -> Option<&'static Callbacks> {
    HOOKS.get()
}

pub fn max_level() -> u32 {
    crate::party::MAX_LEVEL()
}
pub fn add_ev(evs: &mut [u32; 6], stat: usize, amount: i32) -> i32 {
    crate::items::add_ev(evs, stat, amount)
}
pub fn size_category(size: f64) -> &'static str {
    crate::spawn::alpha::size_category(size)
}
pub fn ball_tex(mon: &Value) -> String {
    crate::party::client::ball_tex(mon)
}

/// Revalidate the original tether before the deferred operation. The entity
/// id may have been recycled by the time the tick handler runs.
pub fn bound_pasture_entity(
    host: &dyn ServerHost,
    id: u32,
    tether: &str,
) -> Option<mod_api::EntityRef> {
    crate::pasture::validated_entity(host, id, tether)
}

/// Check the same persistence format used by the PC and the party.
pub fn storage_roundtrip(mon: &Pokemon) -> Option<Pokemon> {
    Pokemon::from_json(&mon.to_json())
}
