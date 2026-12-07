//! BrewingStandRecipe (recipe/brewing_stand/*.json, tools/gen_brewing.py): the brewing stand takes Cobblemon's
//! ingredients and bottles (IngredientSlotMixin, PotionSlotMixin), and its brew turns every filled bottle into the
//! matching recipe's result (BrewingStandBlockEntityMixin.doBrew).
//! shortcut: engine-blocked: the stand only starts brewing (isBrewable) when vanilla already accepts the ingredient and bottles; the
//! SDK has no isBrewable hook, so recipes on Cobblemon-only ingredients or bottles (berries, medicinal brew) don't start
//! on their own. Upgrade with a brewable hook; the slot rules and the brew override below already work then.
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
fn recipe(host: &dyn Host, ingredient: &str, bottles: &[String]) -> Option<&'static str> {
    if ingredient.is_empty() || bottles.iter().all(String::is_empty) {
        return None;
    }
    RECIPES
        .iter()
        .find(|(i, b, _)| fits(host, i, ingredient) && bottles.iter().filter(|x| !x.is_empty()).all(|x| fits(host, b, x)))
        .map(|r| r.2)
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
    }
}

/// Hooks::potion_brew_pre: a matching Cobblemon recipe brews instead of vanilla's.
pub fn brew(host: &mut dyn ServerHost, ev: &mut PotionBrewPreEvent<'_>) -> mod_api::Flow {
    let ids: Vec<String> = ev.stacks.iter().map(|s| s.as_ref().map(|s| s.item().id(&*host)).unwrap_or_default()).collect();
    let Some(result) = recipe(&*host, &ids[3], &ids[0..3]) else { return mod_api::Flow::Continue };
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
