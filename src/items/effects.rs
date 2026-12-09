//! CobblemonMobEffects: cleanse_negative and cleanse_all (instantaneous, and every tick on a player while they last)
//! and mental_restoration (TIME_SINCE_REST down 31 per level each tick). The effects are declared by
//! data/cobblemon/horizon/mob_effect/*.json; their behaviour is here. The tick hook can't write, so the changes are
//! queued and done at the next server tick.
use std::sync::Mutex;

use mod_api::{EffectCategory, EffectKey, Host, OnEffectAddedEvent, ServerHost, StatType};

pub const CLEANSE_NEGATIVE: &str = "cobblemon:cleanse_negative";
pub const MENTAL_RESTORATION: &str = "cobblemon:mental_restoration";
pub const CLEANSE_ALL: &str = "cobblemon:cleanse_all";

/// Who: a player's uuid or a mob's entity id.
#[derive(Clone, Copy)]
enum Holder {
    Player(u128),
    Mob(u32),
    /// The tick hook's holder (its host has no player list).
    Living(mod_api::LivingRef),
}

static QUEUE: Mutex<Vec<(Holder, &'static str, i32)>> = Mutex::new(Vec::new());

fn ours(host: &dyn Host, key: EffectKey) -> Option<&'static str> {
    let id = key.id(host);
    [CLEANSE_NEGATIVE, MENTAL_RESTORATION, CLEANSE_ALL].into_iter().find(|e| *e == id.as_str())
}

/// Hooks::should_apply_effect_tick_this_tick: all three act every tick.
pub fn should_apply(host: &dyn Host, ev: &mut mod_api::ShouldApplyEffectTickThisTickEvent) {
    if ours(host, ev.effect).is_some() {
        ev.apply = true;
    }
}

/// Hooks::apply_effect_tick: applyEffectTick, which Cobblemon runs for server players only.
pub fn apply_tick(host: &dyn Host, ev: &mut mod_api::ApplyEffectTickEvent<'_>) {
    let Some(effect) = ours(host, ev.effect) else { return };
    if ev.entity.is_some() {
        return;
    }
    QUEUE.lock().unwrap().push((Holder::Living(ev.holder), effect, ev.amplifier));
}

/// Hooks::on_effect_added: applyInstantenousEffect of the two cleanses, on any living entity.
pub fn added(host: &mut dyn ServerHost, ev: &mut OnEffectAddedEvent) {
    let Some(effect) = ours(&*host, ev.effect).filter(|e| *e != MENTAL_RESTORATION) else { return };
    let holder = match ev.entity {
        Some(id) => Holder::Mob(id as u32),
        None => match host.players().acting_player() {
            Some(p) => Holder::Player(p.uuid()),
            None => return,
        },
    };
    QUEUE.lock().unwrap().push((holder, effect, ev.amplifier));
}

/// Server tick: the queued effect actions.
pub fn tick(host: &mut dyn ServerHost) {
    let queued = std::mem::take(&mut *QUEUE.lock().unwrap());
    for (holder, effect, amplifier) in queued {
        let living = match holder {
            Holder::Player(u) => host.player(u).and_then(|p| host.living(p.entity())),
            Holder::Mob(id) => host.entity(id).and_then(|e| host.living(e)),
            Holder::Living(l) => Some(l),
        };
        let Some(living) = living else { continue };
        match effect {
            CLEANSE_ALL => {
                living.remove_all_effects(host);
            }
            CLEANSE_NEGATIVE => {
                let harmful: Vec<EffectKey> = living
                    .effects(&*host)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| e.id.category(&*host) == Some(EffectCategory::Harmful))
                    .map(|e| e.id)
                    .collect();
                for key in harmful {
                    living.remove_effect(host, key);
                }
            }
            _ => {
                // Only players: the tick hook queues only them.
                let Some(p) = living.entity().uuid(host).and_then(|u| host.player(u)) else { continue };
                // reduce by half a minute every second per level (30 ticks removed per tick + 1 for the tick passing)
                let current = p.stat(&*host, StatType::Custom, "minecraft:time_since_rest").unwrap_or(0);
                let reduction = (31 * (amplifier + 1)).min(current);
                if reduction > 0 {
                    // shortcut: awardStat with a negative amount stands in for stats.setValue; same value.
                    p.award_stat(host, StatType::Custom, "minecraft:time_since_rest", -reduction);
                }
            }
        }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::effects::QUEUE", QUEUE.lock().map_or(0, |g| g.len())));
}
