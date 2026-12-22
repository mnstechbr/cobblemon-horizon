//! Cosmetic items (CobblemonCosmeticItems, CosmeticItemAssignment, COSMETIC_SLOT_ASPECT): a Pokémon that some
//! assignment lists can wear an item it names, which gives it that definition's aspects (the resolvers' variations
//! then draw the worn item: Pikachu's malasada, Conkeldurr's concrete). The interact wheel's cosmetic button swaps
//! the hand's item with the worn one (items::offer). worn.rs draws held items at the model's locators
//! (HeldItemRenderer). Data from tools/convert_cosmetics.py.
mod data;
pub mod worn;

use std::sync::OnceLock;

use crate::party::Pokemon;

pub struct Def {
    /// PokemonProperties strings (`electrode hisuian=false`).
    pokemon: Vec<&'static str>,
    /// An item id or `#tag`.
    item: &'static str,
    pub aspects: Vec<&'static str>,
}

fn defs() -> &'static [Def] {
    static D: OnceLock<Vec<Def>> = OnceLock::new();
    D.get_or_init(|| {
        data::COSMETICS
            .lines()
            .filter_map(|l| {
                let f: Vec<&'static str> = l.split('|').collect();
                Some(Def {
                    pokemon: f.get(1)?.split(';').filter(|s| !s.is_empty()).collect(),
                    item: f.get(2)?,
                    aspects: f.get(3)?.split(',').filter(|s| !s.is_empty()).collect(),
                })
            })
            .collect()
    })
}

fn full_aspects(p: &Pokemon) -> Vec<String> {
    p.all_aspects()
}

/// findValidCosmeticForPokemonAndItem: the first definition, among the assignments listing `p`, whose item `item`
/// fits. `fits(item, r)`: whether item id `item` is `r`, an id or a `#tag` (crate::cooking::host_fits).
pub fn find(fits: &dyn Fn(&str, &str) -> bool, p: &Pokemon, item: &str) -> Option<&'static Def> {
    if item.is_empty() || item == "minecraft:air" {
        return None;
    }
    defs()
        .iter()
        .filter(|d| d.pokemon.iter().any(|props| crate::properties::Properties::parse(props).matches(p)))
        .find(|d| fits(item, d.item))
}

/// InteractPokemonUIPacket.canGiveCosmetic: something to take back with an empty hand, or a valid item to give.
pub fn can_give(fits: &dyn Fn(&str, &str) -> bool, p: &Pokemon, hand: &str) -> bool {
    let empty = hand.is_empty() || hand == "minecraft:air";
    (!p.cosmetic_item.is_empty() && empty) || find(fits, p, hand).is_some()
}

/// Sets the worn item and its COSMETIC_SLOT_ASPECT aspects.
/// shortcut: the cosmetic aspects are stored with the species-feature aspects instead of being computed each time,
/// so an aspect that is both (a colour feature and a dye) goes with the item; compute them in aspects::full if a
/// species ever needs both.
pub fn wear(fits: &dyn Fn(&str, &str) -> bool, p: &mut Pokemon, item: String) {
    let old_item = std::mem::take(&mut p.cosmetic_item);
    if let Some(old) = find(fits, p, &old_item) {
        p.aspects.retain(|a| !old.aspects.contains(&a.as_str()));
    }
    p.cosmetic_item = item;
    if let Some(new) = find(fits, p, &p.cosmetic_item) {
        for a in &new.aspects {
            if !p.aspects.iter().any(|x| x == a) {
                p.aspects.push((*a).to_string());
            }
        }
    }
}

// ---- shoulder-mountable species (FormData.shoulderMountable) ----

/// Whether this Pokémon's form can sit on a shoulder and it isn't an alpha (PokemonEntity.canSitOnShoulder).
pub fn shoulder_mountable(p: &Pokemon) -> bool {
    let aspects = full_aspects(p);
    !p.is_alpha && data::SHOULDER.lines().filter_map(|l| l.split_once('|')).any(|(s, form)| {
        s == p.species && (form.is_empty() || form.split('+').all(|a| aspects.iter().any(|x| x == a)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments() {
        let mut p = Pokemon::new("pikachu", 5).unwrap();
        let ids = |i: &str, r: &str| i == r;
        assert!(find(&ids, &p, "cobblemon:big_malasada").is_some());
        assert!(find(&ids, &p, "minecraft:stick").is_none());
        assert!(can_give(&ids, &p, "cobblemon:big_malasada") && !can_give(&ids, &p, ""));
        wear(&ids, &mut p, "cobblemon:big_malasada".into());
        assert!(p.aspects.iter().any(|a| a == "cosmetic_item-big_malasada"));
        assert!(can_give(&ids, &p, ""));
        wear(&ids, &mut p, String::new());
        assert!(!p.aspects.iter().any(|a| a == "cosmetic_item-big_malasada"));
        let props = crate::properties::Properties::parse("electrode hisuian=false");
        assert!(props.matches(&Pokemon::new("electrode", 5).unwrap()));
        assert!(!props.matches(&crate::properties::Properties::parse("electrode hisuian").create().unwrap()));
        assert!(shoulder_mountable(&p));
        assert!(!shoulder_mountable(&Pokemon::new("onix", 5).unwrap()));
    }
}
