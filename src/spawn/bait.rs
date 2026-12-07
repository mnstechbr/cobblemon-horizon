//! Spawn bait (api/fishing/SpawnBait, SpawnBaitEffects, SpawnBaitInfluence, FishingSpawnCause's effect functions,
//! BucketNormalizingInfluence) over the 79 spawn_bait_effects files, which cooking's data carries
//! (tools/convert_cooking.py: `cooking::data().baits`). One implementation for every bait user: a Poké Rod's bait
//! (fishing/mod.rs), a Poké Snack lure (cooking/snack.rs) and the Poké Bait's own cooked effects.
use crate::cooking::{self, BaitEffect, Cooked};
use crate::party::{self, rand, Pokemon, NATURES};

pub(crate) const RARITY_BUCKET: &str = "cobblemon:rarity_bucket";
pub(crate) const BITE_TIME: &str = "cobblemon:bite_time";
pub(crate) const POKEMON_CHANCE: &str = "cobblemon:pokemon_chance";
/// Stats in party::Pokemon's IV/EV order.
const STATS: [&str; 6] = ["hp", "atk", "def", "spa", "spd", "spe"];
/// FishingSpawnCause.DROPS_REROLL_ASPECT.
const DROPS_REROLL: &str = "drops_reroll";

fn path(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

fn kind(e: &BaitEffect) -> &str {
    path(&e.kind)
}

/// SpawnBaitEffects.getEffectsFromItemStack: the stack's bait_effects ids (cooked food, a Poké Bait), then every
/// spawn_bait_effects file whose item fits the item.
pub(crate) fn of_stack(fits: cooking::Fits, item: &str, cooked: Option<&Cooked>) -> Vec<BaitEffect> {
    cooking::stack_bait_effects(fits, item, cooked)
}

/// Stats.getStat for a bait subcategory ("cobblemon:spa", "special_attack"), as an index into STATS.
pub(crate) fn stat(sub: Option<&str>) -> Option<usize> {
    let s = path(sub?).to_lowercase();
    Some(match s.as_str() {
        "hp" => 0,
        "atk" | "attack" => 1,
        "def" | "defence" | "defense" => 2,
        "spa" | "special_attack" => 3,
        "spd" | "special_defence" | "special_defense" => 4,
        "spe" | "speed" => 5,
        _ => return None,
    })
}

/// The stacked lure tier: the rarity_bucket values summed.
pub(crate) fn tier(effects: &[BaitEffect]) -> i32 {
    effects.iter().filter(|e| e.kind == RARITY_BUCKET).map(|e| e.value).sum::<f64>() as i32
}

/// BucketNormalizingInfluence(tier, gradient 0.2, firstTier): each bucket weight to 1 / (first + 0.2 * (tier - 1)).
pub(crate) fn normalize(buckets: &[(&'static str, f64)], tier: i32, first: f64) -> Vec<(&'static str, f64)> {
    if tier <= 0 {
        return buckets.to_vec();
    }
    let factor = first + 0.2 * (tier - 1) as f64;
    buckets.iter().map(|(b, w)| (*b, w.powf(1.0 / factor))).collect()
}

/// SpawnBaitInfluence.affectWeight: an EV bait zeroes species without that EV yield, a typing bait multiplies the
/// weight of species of its type, an egg group bait that of species in its group. The first effect of each kind
/// decides, as in Cobblemon (it reads the unmerged list).
pub(crate) fn weight(effects: &[BaitEffect], species: &str) -> f64 {
    let has = |k: &str| effects.iter().any(|e| kind(e) == k);
    if !has("ev") && !has("typing") && !has("egg_group") {
        return 1.0;
    }
    let data = crate::fishing::species_data(species);
    let mut w = 1.0;
    if let Some(e) = effects.iter().find(|e| kind(e) == "ev") {
        if let Some(i) = stat(e.sub.as_deref()) {
            if data.and_then(|d| d[1][i].as_u64()).unwrap_or(0) == 0 {
                w = 0.0;
            }
        }
    }
    if w > 0.0 {
        if let Some(e) = effects.iter().find(|e| kind(e) == "typing") {
            if let Some(t) = e.sub.as_deref().map(path) {
                if party::species(species).is_some_and(|s| s.types.iter().any(|x| x.eq_ignore_ascii_case(t))) {
                    w *= e.value;
                }
            }
        }
    }
    if w > 0.0 {
        let groups = data.and_then(|d| d[2].as_array()).map(Vec::as_slice).unwrap_or_default();
        let matching = effects.iter().filter(|e| kind(e) == "egg_group").find(|e| {
            e.sub.as_deref().map(path).is_some_and(|g| groups.iter().any(|x| x.as_str().is_some_and(|x| x.eq_ignore_ascii_case(g))))
        });
        if let Some(e) = matching {
            w *= e.value;
        }
    }
    w
}

/// SpawnBaitInfluence.affectSpawn: the merged effects (SpawnBaitUtils.mergeEffects), each applied when its chance
/// rolls. Returns how many rolled (markUsed).
pub(crate) fn apply(mon: &mut Pokemon, effects: &[BaitEffect], roll: &mut dyn FnMut() -> f64) -> usize {
    let mut used = 0;
    for e in cooking::merge_bait(effects) {
        if roll() > e.chance {
            continue;
        }
        used += 1;
        let sub = e.sub.as_deref();
        match kind(&e) {
            // alterNatureAttempt: a nature raising the bait's stat, unless the Pokémon already has one.
            "nature" => {
                // NATURES is ordered 5 * raised + lowered over atk, def, spe, spa, spd.
                let Some(k) = stat(sub).and_then(|i| [usize::MAX, 0, 1, 3, 4, 2].get(i).copied()).filter(|k| *k < 5) else { continue };
                let raising: Vec<&str> = (0..25).filter(|i| i / 5 == k && i % 5 != k).map(|i| NATURES[i]).collect();
                if !raising.contains(&mon.nature.as_str()) {
                    mon.nature = raising[rand(raising.len() as u32) as usize].into();
                }
            }
            "iv" => {
                if let Some(i) = stat(sub) {
                    mon.ivs[i] = (mon.ivs[i] + e.value as u32).min(31);
                }
            }
            "gender_chance" => {
                if party::species(&mon.species).is_some_and(|s| s.male_ratio > 0.0 && s.male_ratio < 1.0) {
                    match sub.map(path) {
                        Some("male") => mon.gender = "M".into(),
                        Some("female") => mon.gender = "F".into(),
                        _ => {}
                    }
                }
            }
            "level_raise" => {
                mon.level = (mon.level + e.value as u32).min(100);
                mon.exp = party::exp_for(mon.exp_group(), mon.level);
            }
            // shinyReroll: shiny when 0..=shinyRate rolls at most the value.
            "shiny_reroll" => {
                if !mon.shiny && rand(crate::aspects::SHINY_RATE() + 1) <= e.value as u32 {
                    mon.shiny = true;
                }
            }
            "ha_chance" => super::influence::hidden_ability(mon),
            // alterAlphaAttempt: isAlpha, then initializeMovesetFromDefault. The brain is built from the Pokémon
            // when its entity spawns, after this, so remakeBrain has nothing to redo.
            "alpha_chance" => super::influence::set_alpha(mon),
            // alterSize: scaleModifier += value / 1000.
            "size" => super::alpha::set_scale(mon, super::alpha::scale(mon) + (e.value as f32 / 1000.0) as f64),
            // alterMarksAttempt.
            "mark_chance" => party::marks::bait_marks(mon, e.value),
            "friendship" => mon.friendship = (mon.friendship + e.value as u32).min(255),
            "drops_reroll" => {
                if !mon.aspects.iter().any(|a| a == DROPS_REROLL) {
                    mon.aspects.push(DROPS_REROLL.into());
                }
            }
            // bite_time, rarity_bucket, pokemon_chance, ev, typing and egg_group have no spawn function in Cobblemon.
            _ => {}
        }
    }
    mon.hp = mon.max_hp();
    used
}

/// PokeRodFishingBobberEntity.getPokemonSpawnChance: one random pokemon_chance effect's chance as a percentage,
/// else `default`.
pub(crate) fn pokemon_chance(effects: &[BaitEffect], default: u32) -> u32 {
    let list: Vec<&BaitEffect> = effects.iter().filter(|e| e.kind == POKEMON_CHANCE).collect();
    if list.is_empty() {
        return default;
    }
    let e = list[rand(list.len() as u32) as usize];
    if (0.0..=100.0).contains(&e.chance) { (e.chance * 100.0) as u32 } else { default }
}

/// The bite_time multiplier: one random bite_time effect, when its chance rolls, shortens the wait by its value.
pub(crate) fn bite_time(effects: &[BaitEffect]) -> f64 {
    let bite: Vec<&BaitEffect> = effects.iter().filter(|e| e.kind == BITE_TIME).collect();
    match bite.get(rand(bite.len().max(1) as u32) as usize) {
        Some(e) if rand(1 << 24) as f64 / (1u32 << 24) as f64 <= e.chance => 1.0 - e.value,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(kind: &str, sub: Option<&str>, value: f64) -> BaitEffect {
        BaitEffect { kind: kind.into(), sub: sub.map(Into::into), chance: 1.0, value }
    }

    #[test]
    fn every_bait_file_is_known() {
        // The 79 spawn_bait_effects files, every effect type with a known meaning.
        let baits = &cooking::data().baits;
        assert_eq!(baits.len(), 79);
        let known = ["alpha_chance", "bite_time", "drops_reroll", "egg_group", "ev", "friendship", "gender_chance", "ha_chance", "iv",
            "level_raise", "mark_chance", "nature", "rarity_bucket", "shiny_reroll", "size", "typing", "pokemon_chance"];
        for b in baits {
            for e in &b.effects {
                assert!(known.contains(&kind(e)), "{} {}", b.id, e.kind);
            }
        }
    }

    #[test]
    fn effects() {
        assert_eq!(stat(Some("cobblemon:special_defence")), Some(4));
        assert_eq!(tier(&[effect(RARITY_BUCKET, None, 1.0), effect(RARITY_BUCKET, None, 1.0)]), 2);
        let w = normalize(&[("common", 83.25)], 1, 1.2);
        assert!((w[0].1 - 83.25f64.powf(1.0 / 1.2)).abs() < 1e-9);
        assert_eq!(normalize(&[("common", 83.25)], 0, 1.29), vec![("common", 83.25)]);
        let mut p = party::parse_properties("bulbasaur level=5").unwrap();
        let mut one = || 0.0;
        apply(&mut p, &[effect("cobblemon:nature", Some("cobblemon:spe"), 0.0), effect("cobblemon:iv", Some("cobblemon:hp"), 40.0),
            effect("cobblemon:level_raise", None, 3.0), effect("cobblemon:friendship", None, 300.0)], &mut one);
        assert!(["timid", "hasty", "jolly", "naive"].contains(&p.nature.as_str()), "{}", p.nature);
        assert_eq!((p.ivs[0], p.level, p.friendship), (31, 8, 255));
        // size: +value/1000 on the scale.
        super::super::alpha::set_scale(&mut p, 1.0);
        apply(&mut p, &[effect("cobblemon:size", None, 50.0)], &mut one);
        assert!((super::super::alpha::scale(&p) - 1.05).abs() < 1e-6);
        // A typing bait multiplies only its type.
        let fire = [effect("cobblemon:typing", Some("fire"), 10.0)];
        assert_eq!(weight(&fire, "charmander"), 10.0);
        assert_eq!(weight(&fire, "bulbasaur"), 1.0);
        assert_eq!(weight(&[], "bulbasaur"), 1.0);
    }
}
