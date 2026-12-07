//! Cooked foods and drinks when they are finished (finishUsingItem): PonigiriItem adds its cooked FOOD,
//! SinisterTeaItem applies its MOB_EFFECTS, a plain AprijuiceItem feeds 4 / 1.2. The items are edible through their
//! content files (tools/convert_cooking.py); the regional foods need nothing more.
use mod_api::{ActiveEffect, HostSide, LivingEntityUseItemFinishEvent, ServerHost};

use super::Cooked;

/// Hooks::living_entity_use_item_finish, server side.
pub fn use_item_finish(host: HostSide<'_>, ev: &mut LivingEntityUseItemFinishEvent<'_>) {
    let HostSide::Server(host) = host else { return };
    let Some(entity) = ev.entity.and_then(|id| host.entity(id as u32)) else { return };
    let id = ev.stack.item().id(&*host);
    let cooked = Cooked::of(ev.stack).unwrap_or_default();
    let player = entity.uuid(&mut *host).and_then(|u| host.player(u));
    match id.as_str() {
        "cobblemon:ponigiri" => {
            // foodData.add(hunger, saturation); PlayerRef::feed takes a saturation modifier (saturation / 2n).
            if let (Some(p), Some((hunger, sat))) = (player, cooked.food) {
                p.feed(host, hunger, if hunger > 0 { sat / (2.0 * hunger as f32) } else { 0.0 });
            }
        }
        "cobblemon:sinister_tea" => apply_effects(host, entity, &cooked),
        // An aprijuice with ride boosts is fed to a Pokémon instead (riding/boost.rs); only a plain one is drunk.
        s if s.starts_with("cobblemon:aprijuice_") && cooked.ride.is_empty() => {
            if let Some(p) = player {
                p.feed(host, 4, 1.2);
            }
        }
        _ => {}
    }
}

/// MobEffectInstance for each cooked effect, added to the drinker.
/// shortcut: instantaneous effects are added like the others (Cobblemon calls applyInstantenousEffect for those with
/// a duration of 1 or less); upgrade if a seasoning gives one.
fn apply_effects(host: &mut dyn ServerHost, entity: mod_api::EntityRef, cooked: &Cooked) {
    let Some(living) = host.living(entity) else { return };
    for e in &cooked.effects {
        let Some(key) = host.effect_key(&e.id) else { continue };
        let _ = living.add_effect(host, &ActiveEffect::new(key, e.duration, e.amplifier, e.ambient, e.visible, e.icon));
    }
}
