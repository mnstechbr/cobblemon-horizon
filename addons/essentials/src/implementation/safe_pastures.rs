use cobblemon::essentials_api::{self as api, Config};
use mod_api::ServerHost;

// Defer entity mutations until the damage callback has released the entity.
// Runtime entity IDs can be recycled between the hook and the next tick.
// A replacement Pokémon must not lose its buffs due to an old event.
type PendingClean = (u32, String);
static CLEANUP: std::sync::Mutex<Vec<PendingClean>> = std::sync::Mutex::new(Vec::new());

fn protected_source(source: &str, c: &Config) -> bool {
    c.safePastures
        && (!c.pastureUseExceptions
            || !c
                .pastureAllowDamage
                .split(',')
                .map(str::trim)
                .any(|id| !id.is_empty() && id == source))
}

#[test]
fn pasture_damage_list_can_be_disabled_without_losing_entries() {
    let mut c = Config::default();
    c.pastureAllowDamage = "minecraft:lava, custom:effect".into();
    c.safePastures = false;
    assert!(!protected_source("minecraft:freeze", &c));
    c.safePastures = true;
    assert!(!protected_source("minecraft:lava", &c));
    c.pastureUseExceptions = false;
    assert!(protected_source("minecraft:lava", &c));
    assert!(protected_source("custom:effect", &c));
    c.pastureUseExceptions = true;
    assert!(!protected_source("custom:effect", &c));
}

fn enqueue_cleanup(pending: &mut Vec<PendingClean>, id: u32, tether: &str) {
    if !pending.iter().any(|(e, t)| *e == id && t == tether) {
        pending.push((id, tether.to_owned()));
    }
}

pub(super) fn protect(id: u32, tether: &str, source: &str, config: &Config) -> bool {
    if !protected_source(source, config) {
        return false;
    }
    enqueue_cleanup(&mut CLEANUP.lock().unwrap(), id, tether);
    true
}

pub(super) fn stop() {
    CLEANUP.lock().unwrap().clear();
}

pub(super) fn cleanup(host: &mut dyn ServerHost, enabled: bool) {
    let pending = std::mem::take(&mut *CLEANUP.lock().unwrap());
    if pending.is_empty() || !enabled {
        return;
    }
    for (id, tether) in pending {
        let Some(e) = api::bound_pasture_entity(host, id, &tether) else {
            continue;
        };
        // SafePastures 1.1.2 handleDamageEffects applies all four actions for
        // every rejected source, including cactus and modded damage. Only
        // clear entity effects here, never the party's battle status.
        e.clear_fire(host);
        if let Some(living) = host.living(e) {
            living.remove_all_effects(host);
        }
        if let Some(max) = e.max_air_supply(host) {
            e.set_air_supply(host, max);
        }
        e.set_ticks_frozen(host, 0);
    }
}

#[test]
fn pasture_exceptions_and_cleanup_deduplicate_all_blocked_sources() {
    let mut c = Config::default();
    c.safePastures = true;
    c.pastureAllowDamage = "minecraft:lava, custom:poison".into();
    let mut pending = Vec::new();
    for (id, source) in [
        (1, "minecraft:lava"),
        (2, "custom:poison"),
        (3, "minecraft:cactus"),
        (3, "minecraft:drown"),
        (4, "custom:lava"),
        (4, "minecraft:freeze"),
    ] {
        if protected_source(source, &c) {
            enqueue_cleanup(&mut pending, id, "abc");
        }
    }
    assert_eq!(pending, [(3, "abc".to_owned()), (4, "abc".to_owned())]);
}
