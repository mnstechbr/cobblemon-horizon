//! Legacy solidity for the Kotlin overrides and simple block families when
//! only collision geometry is available. Never infer another mod's conventions.
pub(super) fn override_for(id: &str) -> Option<bool> {
    match id {
        "minecraft:air" | "minecraft:void_air" | "minecraft:cave_air" => Some(false),
        // CobblemonBlocks.forceSolidOn
        "cobblemon:apricorn_fence_gate" | "cobblemon:saccharine_fence_gate"
        | "cobblemon:poke_cake" | "cobblemon:poke_snack" => Some(true),
        _ => {
            let name = id.strip_prefix("minecraft:")?;
            if name.ends_with("_sign") || name.ends_with("_fence_gate") || name.ends_with("_banner") {
                Some(true)
            } else if matches!(name, "snow" | "powder_snow") {
                Some(false)
            } else {
                None
            }
        }
    }
}

#[test]
fn fallback_solidity_limits_family_rules_to_vanilla() {
    assert_eq!(override_for("minecraft:oak_fence_gate"), Some(true));
    assert_eq!(override_for("minecraft:oak_wall_sign"), Some(true));
    assert_eq!(override_for("minecraft:snow"), Some(false));
    assert_eq!(override_for("minecraft:snow_block"), None);
    assert_eq!(override_for("minecraft:stone_slab"), None);
    assert_eq!(override_for("other:oak_sign"), None);
    assert_eq!(override_for("cobblemon:poke_cake"), Some(true));
}

use mod_api::BlockState;
use std::cell::Cell;

type Probe = Option<(BlockState, Option<bool>)>;

thread_local! {
    static PROBE: Cell<Probe> = const { Cell::new(None) };
}

struct Restore(Probe);

impl Drop for Restore {
    fn drop(&mut self) {
        PROBE.set(self.0.take());
    }
}

#[doc(hidden)]
pub fn capture_state_solidity(read: &dyn Fn() -> Option<(BlockState, bool)>) {
    if let Some((expected, None)) = PROBE.get() {
        if let Some((state, solid)) = read() {
            if state == expected {
                PROBE.set(Some((state, Some(solid))));
            }
        }
    }
}

/// A single probe per distinct state in a spawn zone, or per wall check.
/// The game's own Behaviours::is_solid includes dynamic shapes and loaded mods.
pub(crate) fn state_solidity(
    id: &str,
    state: BlockState,
    read: impl FnOnce() -> Option<String>,
    collision: impl FnOnce() -> Option<Vec<[f64; 6]>>,
) -> Option<bool> {
    if id.starts_with("cobblemon:") || matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") {
        if let Some(value) = override_for(id) {
            return Some(value);
        }
    }
    let live = {
        let _restore = Restore(PROBE.replace(Some((state, None))));
        let _ = read();
        PROBE.get().and_then(|(_, value)| value)
    };
    live.or_else(|| super::block_solidity(id, collision))
}

#[test]
fn unrelated_state_reads_do_not_query_behaviours() {
    capture_state_solidity(&|| panic!("unexpected probe"));
}
