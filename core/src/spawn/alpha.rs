//! Alpha Pokémon and intrinsic size: thin helpers over Pokemon.isAlpha / scaleModifier (party::Pokemon's fields and
//! setters), PokemonSizeCategory.fromScale, and the battle_fainted callback pokemon_alpha_drops.molang (alpha reward
//! loot tables by level, plus each type's reward table half the time).
use mod_api::{LevelRef, ServerHost};

use crate::party::{rand, Pokemon};

/// Pokemon.isAlpha.
pub(crate) fn is_alpha(mon: &Pokemon) -> bool {
    mon.is_alpha
}

/// Pokemon.isAlpha's setter (Pokemon::set_alpha).
pub(crate) fn set_alpha(mon: &mut Pokemon, value: bool) {
    mon.set_alpha(value);
}

/// Pokemon.scaleModifier.
pub(crate) fn scale(mon: &Pokemon) -> f64 {
    mon.scale_modifier as f64
}

/// Pokemon.scaleModifier's setter, floored at 0.05.
pub(crate) fn set_scale(mon: &mut Pokemon, value: f64) {
    mon.set_scale_modifier(value as f32);
}

/// PokemonSizeCategory.fromScale over the config's intrinsic size bounds (ServerSettings mirrors them).
pub(crate) fn size_category(scale: f64) -> &'static str {
    const CATEGORIES: [&str; 5] = ["XS", "S", "M", "L", "XL"];
    let c = crate::config::settings();
    let (min, max) = (c.pokemonIntrinsicSizeMin as f32, c.pokemonIntrinsicSizeMax as f32);
    category(scale as f32, min, max, &CATEGORIES)
}

fn category(scale: f32, min: f32, max: f32, cats: &[&'static str; 5]) -> &'static str {
    let range = (max - min).max(0.0001);
    let segment = range / cats.len() as f32;
    let adjusted = (scale - min).clamp(0.0, range);
    cats[((adjusted / segment) as usize).min(cats.len() - 1)]
}

// ---- callbacks/battle_fainted/pokemon_alpha_drops.molang --------------------------------------------------------

/// The level tier's reward table and the type tier.
fn reward_tables(level: u32) -> (&'static str, u32) {
    let table = match level {
        66.. => "cobblemon:alpha/alpha_rewards_tier4",
        51.. => "cobblemon:alpha/alpha_rewards_tier3",
        31.. => "cobblemon:alpha/alpha_rewards_tier2",
        _ => "cobblemon:alpha/alpha_rewards_tier1",
    };
    (table, if level >= 51 { 2 } else { 1 })
}

/// A wild alpha fainted in battle: its level tier's reward table at the entity, then, each with a 1 in 2 chance,
/// its first and its second type's reward table (the first type twice for a single-typed Pokémon).
pub(crate) fn on_wild_fainted(host: &mut dyn ServerHost, entity: u32, mon: &Pokemon) {
    if !is_alpha(mon) {
        return;
    }
    let Some(e) = host.entity(entity) else { return };
    let (Some(pos), Some(level)) = (e.position(&*host), e.level(&*host)) else { return };
    let (table, tier) = reward_tables(mon.level);
    spawn_loot(host, level, table, pos);
    let types: Vec<String> = mon.data().map(|s| s.types.clone()).unwrap_or_default();
    let Some(first) = types.first().map(|t| t.to_lowercase()) else { return };
    let second = types.get(1).map(|t| t.to_lowercase()).unwrap_or_else(|| first.clone());
    for t in [first, second] {
        // math.random_integer(1, 2) == 1
        if rand(2) == 0 {
            spawn_loot(host, level, &format!("cobblemon:alpha/types/{t}_rewards_tier{tier}"), pos);
        }
    }
}

/// WorldMoLangFunctions.spawn_loot_table_items: one roll of the table with ORIGIN at `pos`, each stack an item
/// entity there with the default pickup delay.
fn spawn_loot(host: &mut dyn ServerHost, level: LevelRef, table: &str, pos: [f64; 3]) {
    match level.roll_loot(host, table, pos, None, None) {
        Ok(Some(stacks)) => {
            for s in stacks {
                let _ = level.spawn_item(host, pos[0], pos[1], pos[2], s, 10);
            }
        }
        _ => eprintln!("[cobblemon] spawn_loot_table_items: no loot table {table}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::party::{self, ALPHA_ASPECT as ALPHA, ALPHA_MARK};

    #[test]
    fn alpha_and_size() {
        let mut p = party::parse_properties("bulbasaur level=5").unwrap();
        set_alpha(&mut p, true);
        assert!(is_alpha(&p) && p.marks.iter().any(|m| m == ALPHA_MARK) && p.active_mark == ALPHA_MARK);
        // The Alpha Mark's aspect (alpha_eyes) follows the active mark.
        assert!(p.aspects.iter().any(|a| a == "alpha_eyes") && p.aspects.iter().filter(|a| *a == ALPHA).count() == 1);
        set_scale(&mut p, 1.04);
        set_alpha(&mut p, false);
        assert!(!is_alpha(&p) && p.marks.is_empty() && p.active_mark.is_empty() && scale(&p) == 1.0);
        assert!(!p.aspects.iter().any(|a| a == "alpha_eyes" || a == ALPHA));
        set_scale(&mut p, -3.0);
        assert!((scale(&p) - 0.05).abs() < 1e-6);
        // Five equal segments of 0.95..1.05.
        let c = ["XS", "S", "M", "L", "XL"];
        assert_eq!(category(0.95, 0.95, 1.05, &c), "XS");
        assert_eq!(category(0.969, 0.95, 1.05, &c), "XS");
        assert_eq!(category(1.0, 0.95, 1.05, &c), "M");
        assert_eq!(category(1.05, 0.95, 1.05, &c), "XL");
        assert_eq!(category(3.0, 0.95, 1.05, &c), "XL");
        assert_eq!(reward_tables(30), ("cobblemon:alpha/alpha_rewards_tier1", 1));
        assert_eq!(reward_tables(51), ("cobblemon:alpha/alpha_rewards_tier3", 2));
        assert_eq!(reward_tables(66).0, "cobblemon:alpha/alpha_rewards_tier4");
        // properties' alpha=true runs the setter, and initializeScale gives an alpha 1.
        let q = party::parse_properties("bulbasaur level=5 alpha=true").unwrap();
        assert!(is_alpha(&q) && q.active_mark == ALPHA_MARK && scale(&q) == 1.0 && q.extra.get("alpha").is_none());
        assert!(q.aspects.iter().any(|a| a == "alpha_eyes"));
    }
}
