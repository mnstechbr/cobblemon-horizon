//! Composting Cobblemon items (ComposterBlock.COMPOSTABLES, filled by CobblemonItems.compostableItem /
//! compostableBlockItem; NeoForge ships them as the `neoforge:compostables` data map). Horizon refuses data under
//! the neoforge namespace, so each item gets the `minecraft:compostable` component instead and the engine composts
//! it by hand, hopper and dispenser (with its BLOCK_CHANGE game event and level 7 -> 8 tick).

#[path = "compost_data.rs"]
mod data;
use data::COMPOSTABLES;

const COMPOSTER: &str = "minecraft:composter";

/// ComposterBlock.COMPOSTABLES.getFloat.
pub fn chance(item: &str) -> Option<f32> {
    COMPOSTABLES.binary_search_by(|(k, _)| (*k).cmp(item)).ok().map(|i| COMPOSTABLES[i].1)
}

/// The `minecraft:compostable` component for `chance`, as vanilla's `compostable/*` providers write it: an empty
/// composter always rises, otherwise one layer with `chance` (in hundredths, exact for every Cobblemon chance).
pub fn component(chance: f32) -> mod_api::serde_json::Value {
    let w = (chance * 100.0).round() as i32;
    if w >= 100 {
        return mod_api::serde_json::json!({ "layers": 1 }); // compostable/always_add_one
    }
    mod_api::serde_json::json!({ "layers": {
        "type": "minecraft:number_dispatcher",
        "cases": [{ "condition": { "type": "minecraft:match_block", "blocks": COMPOSTER, "state": { "level": "0" } }, "value": 1 }],
        "default": { "type": "minecraft:weighted_list", "distribution": [{ "data": 1, "weight": w }, { "data": 0, "weight": 100 - w }] }
    }})
}

#[cfg(test)]
#[test]
fn compostables() {
    assert_eq!(chance("cobblemon:vivichoke"), Some(0.8));
    assert_eq!(chance("cobblemon:hearty_grain_bale"), Some(0.85));
    assert_eq!(chance("minecraft:dirt"), None);
    assert!(COMPOSTABLES.windows(2).all(|w| w[0].0 < w[1].0));
}
