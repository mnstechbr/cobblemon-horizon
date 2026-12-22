//! Cobblemon's battle molang callbacks that belong to wild Pokémon and forms:
//! battle_fainted/pokemon_alpha_drops.molang (alpha.rs does the drops) and battle_ended/burmy_cloak_change.molang.
//! The battle modules call these with one line each. Also the wallpaper_unlocks callbacks
//! (player_tick_pre and pokemon_captured).
use mod_api::ServerHost;

use crate::party::{self, Pokemon};
use crate::properties::Properties;

/// battle_fainted/pokemon_alpha_drops.molang for a wild Pokémon that fainted in battle as `entity`.
pub fn wild_fainted(host: &mut dyn ServerHost, entity: u32, mon: &Pokemon) {
    super::alpha::on_wild_fainted(host, entity, mon);
}

/// The cloak a biome's tags give (sandy, then trash, then plant), "" for none.
fn cloak(tag: &dyn Fn(&str) -> bool) -> &'static str {
    if tag("cobblemon:form_change/bagworm_cloak/sandy_cloak") {
        "sandy"
    } else if tag("cobblemon:form_change/bagworm_cloak/trash_cloak") {
        "trash"
    } else if tag("cobblemon:form_change/bagworm_cloak/plant_cloak") {
        "plant"
    } else {
        ""
    }
}

/// burmy_cloak_change.molang on one player's Pokémon: each Burmy that faced an opponent takes the cloak of the
/// player's biome unless it already wears it. True when one changed.
fn change_cloaks(party: &mut [Pokemon], faced: &dyn Fn(&str) -> bool, cloak: &str) -> bool {
    if cloak.is_empty() {
        return false;
    }
    let (burmy, wearing, apply) = (Properties::parse("burmy"), Properties::parse(&format!("burmy bagworm_cloak={cloak}")), Properties::parse(&format!("bagworm_cloak={cloak}")));
    let mut changed = false;
    for p in party.iter_mut().filter(|p| faced(&p.uuid)) {
        if burmy.matches(p) && !wearing.matches(p) {
            apply.apply(p);
            changed = true;
        }
    }
    changed
}

/// battle_ended/burmy_cloak_change.molang for one player actor: `faced` holds the uuids of their Pokémon that faced
/// an opponent (BattlePokemon.facedOpponents). The party is read, changed and saved here.
pub fn battle_ended(host: &mut dyn ServerHost, player: u128, faced: &[String]) {
    let Some(p) = host.player(player) else { return };
    let e = p.entity();
    let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { return };
    let b = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let biome = level.biome_at(&*host, b).unwrap_or_default();
    let c = {
        let h: &dyn mod_api::Host = &*host;
        cloak(&|t| level.biome_in_tag(h, &biome, t).unwrap_or(false))
    };
    let mut mons = party::load(host, player);
    if change_cloaks(&mut mons, &|u| faced.iter().any(|f| f == u), c) {
        party::save(host, player, &mons);
        party::sync(host, player, &mons);
    }
}

/// player_tick_pre/wallpaper_unlocks.molang's biome wallpapers, in its order: (wallpaper, biome tag).
const BIOME_WALLPAPERS: &[(&str, &str)] = &[
    ("cobblemon:biome_cave", "cobblemon:is_cave"),
    ("cobblemon:biome_forest", "cobblemon:is_forest"),
    ("cobblemon:biome_ocean", "cobblemon:is_ocean"),
    ("cobblemon:biome_nether", "minecraft:is_nether"),
    ("cobblemon:biome_the_end", "cobblemon:is_end"),
];

/// player_tick_pre/wallpaper_unlocks.molang for every player: once a second (world game_time % 20), each biome
/// wallpaper not yet unlocked unlocks (with toast) while the player stands in a biome of its tag.
pub fn player_tick(host: &mut dyn ServerHost) {
    for player in host.players().server_players() {
        let e = player.entity();
        let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { continue };
        if level.game_time(&*host).unwrap_or(1) % 20 != 0 {
            continue;
        }
        let uuid = player.uuid();
        let biome = level.biome_at(&*host, [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32]).unwrap_or_default();
        for (id, tag) in BIOME_WALLPAPERS {
            if !crate::pc::has_unlocked_wallpaper(&*host, uuid, id) && level.biome_in_tag(&*host, &biome, tag).unwrap_or(false) {
                crate::pc::unlock_wallpaper(host, uuid, id, true);
            }
        }
    }
}

/// pokemon_captured/wallpaper_unlocks.molang: catching an alpha unlocks the alpha wallpaper.
pub fn captured(host: &mut dyn ServerHost, player: u128, mon: &Pokemon) {
    if mon.is_alpha {
        crate::pc::unlock_wallpaper(host, player, "cobblemon:pokemon_alpha", true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burmy_cloaks() {
        assert_eq!(cloak(&|t| t.ends_with("trash_cloak") || t.ends_with("plant_cloak")), "trash");
        assert_eq!(cloak(&|_| false), "");
        let mut team = vec![
            party::parse_properties("burmy level=5 bagworm_cloak=plant").unwrap(),
            party::parse_properties("burmy level=5 bagworm_cloak=plant").unwrap(),
            party::parse_properties("bulbasaur level=5").unwrap(),
        ];
        let first = team[0].uuid.clone();
        let bulba = team[2].uuid.clone();
        let faced = |u: &str| u == first || u == bulba;
        assert!(change_cloaks(&mut team, &faced, "sandy"));
        assert!(team[0].aspects.iter().any(|a| a == "sandy-cloak"));
        assert!(team[1].aspects.iter().any(|a| a == "plant-cloak"), "did not face an opponent");
        assert!(!change_cloaks(&mut team, &faced, "sandy"), "already sandy");
        assert!(!change_cloaks(&mut team, &faced, ""));
    }
}
