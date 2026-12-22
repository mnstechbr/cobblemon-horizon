//! BrewingStandRecipe (recipe/brewing_stand/*.json, tools/gen_brewing.py): the brewing stand takes Cobblemon's
//! ingredients and bottles (IngredientSlotMixin, PotionSlotMixin), and its brew turns every filled bottle into the
//! matching recipe's result (BrewingStandBlockEntityMixin.doBrew).
//! data/cobblemon/recipe/brewing supplies the engine's starter pairs. Keep the all-bottles
//! check for Kotlin's shared result and ingredient remainder.
//! The published loop in src/loops/brewing_guard.rs checks automated batches before the
//! initial fuel charge. The completion check still catches changes made during brewing.
use mod_api::{Host, Identifier, ItemStack, MenuContainer, MenuPart, MenuSlotRulesEvent, PotionBrewPreEvent, RegistryEntry, ServerHost, SoundSource};

use super::brewing_data::RECIPES;

fn fits(host: &dyn Host, cond: &str, item: &str) -> bool {
    match cond.strip_prefix('#') {
        Some(tag) => {
            let (Ok(reg), Ok(id)) = (Identifier::parse("minecraft:item"), Identifier::parse(item)) else { return false };
            host.registry_entry_in_tag(&RegistryEntry::new(reg, id), tag).unwrap_or(false)
        }
        None => cond == item,
    }
}

/// RecipeManager.getRecipeFor: the first recipe whose input takes the ingredient and whose bottle takes every
/// filled bottle (there must be one).
fn resolve(ingredient: &str, bottles: &[String], matches: impl Fn(&str, &str) -> bool) -> (Option<&'static str>, bool) {
    if ingredient.is_empty() || bottles.iter().all(String::is_empty) {
        return (None, false);
    }
    let mut partial = false;
    for &(input, bottle, result) in RECIPES {
        if !matches(input, ingredient) { continue; }
        let mut all = true;
        for id in bottles.iter().filter(|x| !x.is_empty()) {
            let hit = matches(bottle, id);
            partial |= hit;
            all &= hit;
        }
        if all { return (Some(result), false); }
    }
    (None, partial)
}

// Check the proposed contents before the engine starts a timer on just one pair.
// Empty slots are allowed. Unrelated vanilla recipes retain their normal slot rules.
fn mixed_after_insert(mut slots: [String; 4], slot: usize, id: String, matches: impl Fn(&str, &str) -> bool) -> bool {
    slots[slot] = id;
    resolve(&slots[3], &slots[..3], matches).1
}

#[test]
fn mixed_batches_are_refused_in_either_order() {
    let glass = "minecraft:glass_bottle";
    let potion = "minecraft:potion";
    let berry = "cobblemon:pecha_berry";
    let mixed = |slots: [&str; 4], slot, id: &str| mixed_after_insert(slots.map(String::from), slot, id.into(), |a, b| a == b);
    assert!(mixed([glass, potion, "", ""], 3, berry));
    assert!(mixed([glass, "", "", berry], 1, potion));
    assert!(mixed(["", potion, "", berry], 0, glass));
    assert!(!mixed([glass, "", "", berry], 2, glass));
    assert!(!mixed([glass, potion, "", ""], 3, "minecraft:nether_wart"));
    assert!(!mixed(["minecraft:splash_potion", "", "", ""], 3, "minecraft:dragon_breath"));
    assert!(mixed(["minecraft:splash_potion", "cobblemon:medicinal_brew", "", ""], 3, "minecraft:dragon_breath"));
    assert!(!mixed(["minecraft:splash_potion", potion, "", ""], 3, "minecraft:dragon_breath"));
    assert!(!mixed(["cobblemon:medicinal_brew", "", "cobblemon:medicinal_brew", ""], 3, "minecraft:dragon_breath"));
}

#[test]
fn stand_requires_all_nonempty_bottles_to_match() {
    let make = |b: &[&str]| b.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let berry = "cobblemon:pecha_berry";
    let glass = "minecraft:glass_bottle";
    let eq = |a: &str, b: &str| a == b;
    assert_eq!(resolve(berry, &make(&[glass, "", glass]), eq), (Some("cobblemon:antidote"), false));
    assert_eq!(resolve(berry, &make(&[glass, "", "minecraft:potion"]), eq), (None, true));
    assert_eq!(resolve(berry, &make(&["", "", ""]), eq), (None, false));
    assert_eq!(resolve("minecraft:nether_wart", &make(&["minecraft:potion"]), eq), (None, false));
    for &(reagent, bottle, result) in RECIPES {
        assert_eq!(resolve(reagent, &make(&[bottle]), eq).0, Some(result));
    }
}

pub(crate) fn register(r: &mut dyn mod_api::Registrar) {
    r.menu_part("minecraft:brewing_stand", Slots);
}

struct Slots;

#[mod_api::horizon_part]
impl MenuPart for Slots {
    /// IngredientsSlot.mayPlace (slot 3) and PotionSlot.mayPlace (0..3): recipe inputs and bottles go in.
    fn menu_slot_rules(&self, host: &dyn Host, ev: &mut MenuSlotRulesEvent<'_>) {
        if !matches!(ev.container, MenuContainer::Main) {
            return;
        }
        let id = ev.stack.item().id(host);
        match ev.slot {
            3 if RECIPES.iter().any(|(i, _, _)| fits(host, i, &id)) => ev.may_place = true,
            // canPlaceItem: a bottle only into an empty bottle slot.
            0..=2 if RECIPES.iter().any(|(_, b, _)| fits(host, b, &id)) => {
                ev.may_place = ev.context.slot(MenuContainer::Main, ev.slot).is_none();
                ev.max_stack = 1;
            }
            _ => {}
        }
        if ev.may_place && ev.slot <= 3 {
            let slots = std::array::from_fn(|i| ev.context.slot(MenuContainer::Main, i)
                .map(|s| s.item().id(host)).unwrap_or_default());
            if mixed_after_insert(slots, ev.slot, id, |cond, actual| fits(host, cond, actual)) {
                ev.may_place = false;
            }
        }
    }
}

/// Hooks::potion_brew_pre: a matching Cobblemon recipe brews instead of vanilla's.
pub fn brew(host: &mut dyn ServerHost, ev: &mut PotionBrewPreEvent<'_>) -> mod_api::Flow {
    let ids: Vec<String> = ev.stacks.iter().map(|s| s.as_ref().map(|s| s.item().id(&*host)).unwrap_or_default()).collect();
    let (result, partial) = resolve(&ids[3], &ids[..3], |cond, actual| fits(host, cond, actual));
    let Some(result) = result else {
        // Native brewing resolves each bottle separately, including the mod's recipes.
        // A splash potion must not let a mixed batch produce an ability capsule.
        if partial {
            ev.cancelled = true;
        }
        return mod_api::Flow::Continue;
    };
    let Some(key) = Identifier::parse(result).ok().and_then(|i| host.item_key(&i)) else { return mod_api::Flow::Continue };
    for i in 0..3 {
        if ev.stacks[i].is_some() {
            ev.stacks[i] = Some(ItemStack::of(key));
        }
    }
    let pos = ev.pos;
    let level = host.levels().list_levels().into_iter().find(|l| {
        l.block_state(&*host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("minecraft:brewing_stand"))
    });
    // itemStack.shrink(1), and its crafting remainder in its place or dropped.
    if let Some(ingredient) = ev.stacks[3].take() {
        let remainder = host.item_crafting_remainder(&ingredient);
        let left = ingredient.shrink(1);
        ev.stacks[3] = match (left, remainder) {
            (None, r) => r,
            (Some(l), Some(r)) => {
                if let Some(level) = level {
                    let _ = level.spawn_item_with_motion(host, pos[0] as f64, pos[1] as f64, pos[2] as f64, r, [0.0; 3], 10);
                }
                Some(l)
            }
            (l, None) => l,
        };
    }
    // LevelEvent.SOUND_BREWING_STAND_BREW.
    if let Some(level) = level {
        level.play_sound(host, "minecraft:block.brewing_stand.brew", [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5], SoundSource::Blocks, 1.0, 1.0);
    }
    ev.cancelled = true;
    mod_api::Flow::Continue
}
