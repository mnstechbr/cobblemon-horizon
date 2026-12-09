//! Ride boosts: Pokemon.rideBoosts (getBaseRideStat, getMaxRideBoost, canApplyRideBoost, addRideBoosts), the
//! cooked AprijuiceItem with a RideBoostsComponent used on a Pokémon (PokemonSelectingItem: click one's own sent-out
//! Pokémon, or use it in the air and pick in PartySelectGUI), and RidingStatBoostCriterion.
//! The boosts are party::Pokemon::ride_boosts (DataKeys.POKEMON_RIDE_BOOSTS, RidingStat name -> points).
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{
    EntityInteractEvent, Flow, Hand, HostSide, InteractionResult, ItemStack, PayloadBytes, PayloadId, PlayerRef,
    RightClickItemEvent, ServerHost,
};
use serde_json::{json, Value};

use super::props::{Props, Style};
use crate::party::{self, sendout, Pokemon};

/// RidingStat.entries, in order.
pub const STATS: [&str; 5] = ["ACCELERATION", "SKILL", "SPEED", "STAMINA", "JUMP"];

/// Pokemon.getRideBoosts.
pub fn boosts(p: &Pokemon) -> HashMap<String, f32> {
    p.ride_boosts.clone()
}

/// Pokemon.getBaseRideStat: the highest range start over the form's behaviours.
pub fn base_stat(props: &Props, stat: &str) -> f32 {
    props.styles.values().map(|s| s.stats.get(stat).map_or(0.0, |r| r[0] as f32)).fold(0.0, f32::max)
}

/// Pokemon.getMaxRideBoost: the widest range (end - start) over the form's behaviours, 0 without.
pub fn max_boost(props: &Props, stat: &str) -> f32 {
    props.styles.values().map(|s| s.stats.get(stat).map_or(0.0, |r| (r[1] - r[0]) as f32)).fold(0.0, f32::max)
}

/// Pokemon.canApplyRideBoost: below the maximum to raise it, above 0 to lower it.
pub fn can_apply(props: &Props, stat: &str, decreases: bool) -> bool {
    let current = props.boosts.get(stat).copied().unwrap_or(0.0);
    if decreases { current > 0.0 } else { current < max_boost(props, stat) }
}

/// Pokemon.addRideBoosts: each boost that can apply, the total kept in 0..=max. True when one changed.
pub fn add_boosts(props: &mut Props, adds: &[(String, i32)]) -> bool {
    let mut changed = false;
    for (stat, amount) in adds {
        let stat = stat.to_ascii_uppercase();
        if !can_apply(props, &stat, *amount < 0) {
            continue;
        }
        let max = max_boost(props, &stat);
        let v = props.boosts.get(&stat).copied().unwrap_or(0.0) + *amount as f32;
        props.boosts.insert(stat, v.max(0.0).min(max));
        changed = true;
    }
    changed
}

/// RidingStatBoostCriterion.matches for a player who just started riding (`owner`: they own the Pokémon).
pub fn criterion(c: &Value, props: &Props, owner: bool) -> bool {
    if c["requires_owner"].as_bool().unwrap_or(true) && !owner {
        return false;
    }
    let want = c["ride_stat"].as_str().unwrap_or("any");
    let value = c["stat_value"].as_f64().unwrap_or(0.0);
    for style in Style::ALL {
        for stat in STATS {
            if !(stat.eq_ignore_ascii_case(want) || want == "any" || want == "all") {
                continue;
            }
            let (min, max) = (base_stat(props, stat) as f64, max_boost(props, stat) as f64);
            let v = props.ride_stat(stat, style, min, max);
            let sufficient = (v >= value && value > 0.0) || !can_apply(props, stat, false);
            if sufficient && want == "any" {
                return true;
            } else if !sufficient && want == "all" {
                return false;
            }
        }
    }
    want == "all"
}

// ---- AprijuiceItem ------------------------------------------------------------------------------------------------

/// The RideBoostsComponent of a cooked aprijuice in hand, when it has boosts (AprijuiceItem.hasRideBoosts).
fn juice(id: &str, stack: &ItemStack) -> Option<Vec<(String, i32)>> {
    if !id.starts_with("cobblemon:aprijuice_") {
        return None;
    }
    Some(crate::cooking::Cooked::of(stack)?.ride).filter(|r| !r.is_empty())
}

/// AprijuiceItem.canUseOnPokemon: some boost applies, and PokemonSelectingItem's POKE_FOOD check (not full).
fn can_use(p: &Pokemon, adds: &[(String, i32)]) -> bool {
    let Some(props) = super::props_of(p) else { return false };
    !adds.is_empty() && adds.iter().any(|(s, v)| can_apply(&props, &s.to_ascii_uppercase(), *v < 0)) && !p.is_full()
}

fn hand_stack(host: &dyn ServerHost, player: PlayerRef, hand: Hand) -> Option<ItemStack> {
    host.living(player.entity())?.hand_item(host, hand)
}

/// AprijuiceItem.applyToPokemon on party slot `slot`. True when it was used.
fn apply(host: &mut dyn ServerHost, player: PlayerRef, hand: Hand, slot: usize) -> bool {
    let Some(stack) = hand_stack(host, player, hand) else { return false };
    let id = stack.item().id(&*host);
    let Some(adds) = juice(&id, &stack) else { return false };
    let mut team = party::load(host, player.uuid());
    let Some(p) = team.get_mut(slot) else { return false };
    if !can_use(p, &adds) {
        return false;
    }
    let Some(mut props) = super::props_of(p) else { return false };
    let entity = sendout::entity_of(player.uuid(), &p.uuid);
    party::feed(host, entity, p, 1);
    let changed = add_boosts(&mut props, &adds);
    p.ride_boosts = props.boosts.clone();
    let (uuid, b) = (p.uuid.clone(), props.boosts.clone());
    party::save(host, player.uuid(), &team);
    if changed {
        // the ridden entity reads its boosts (PokemonEntity.RIDE_BOOSTS) from now on
        super::refresh_boosts(&uuid, b);
    }
    // stack.consume(1, player)
    if player.has_infinite_materials(&*host) != Some(true) {
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, hand, stack.shrink(1));
        }
    }
    true
}

/// Open PartySelectGUIs for an aprijuice: player -> (hand, item id).
static PENDING: Mutex<Option<HashMap<u128, (Hand, String)>>> = Mutex::new(None);

/// Hooks::entity_interact: one's own sent-out Pokémon clicked (not crouching) with a boosted aprijuice
/// (PokemonSelectingItem.use with the looked-at entity); someone else's does nothing.
pub fn entity_interact(side: HostSide, ev: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
    if ev.hand != Hand::Main || !ev.kind.starts_with("cobblemon:") {
        return None;
    }
    match side {
        HostSide::Client(host) => {
            let player = host.local_player()?;
            let stack = ev.stack?;
            let id = stack.item().id(&*host);
            (player.is_secondary_use_active(&*host) != Some(true) && juice(&id, stack).is_some()).then_some(InteractionResult::Success)
        }
        HostSide::Server(host) => {
            let player = host.players().acting_player()?;
            let stack = ev.stack?;
            let id = stack.item().id(&*host);
            let adds = juice(&id, stack)?;
            if player.is_secondary_use_active(&*host) == Some(true) {
                return None;
            }
            // In a battle: AprijuiceItem has no bag item, so it fails.
            if crate::battle::wild::team(player.uuid()).is_some() {
                return Some(InteractionResult::Fail);
            }
            let entity = u32::try_from(ev.entity).ok()?;
            let Some(uuid) = sendout::owner_of(player.uuid(), entity) else { return Some(InteractionResult::Fail) };
            let team = party::load(host, player.uuid());
            let slot = team.iter().position(|p| p.uuid == uuid)?;
            let species = team[slot].species.clone();
            if !can_use(&team[slot], &adds) {
                return Some(InteractionResult::Fail);
            }
            if apply(host, player, Hand::Main, slot) {
                crate::advancements::on_interact(host, player.uuid(), &species, &id);
            }
            Some(InteractionResult::Success)
        }
    }
}

/// Hooks::right_click_item: a boosted aprijuice is not drunk (AprijuiceItem.use); used in the air it opens
/// PartySelectGUI with the Pokémon it would work on (PokemonSelectingItem.interactGeneral).
pub fn right_click_item(side: HostSide, ev: &mut RightClickItemEvent<'_>) -> Flow {
    let host = match side {
        HostSide::Client(host) => {
            let id = ev.click.stack.item().id(&*host);
            if juice(&id, ev.click.stack).is_none() {
                return Flow::Continue;
            }
            *ev.cancellation_result = InteractionResult::Success;
            return Flow::Cancel;
        }
        HostSide::Server(host) => host,
    };
    let id = ev.click.stack.item().id(&*host);
    let Some(adds) = juice(&id, ev.click.stack) else { return Flow::Continue };
    *ev.cancellation_result = InteractionResult::Pass;
    let Some(player) = host.player(ev.click.player) else { return Flow::Cancel };
    if player.is_secondary_use_active(&*host) == Some(true) {
        return Flow::Cancel;
    }
    if crate::battle::wild::team(player.uuid()).is_some() {
        *ev.cancellation_result = InteractionResult::Fail;
        return Flow::Cancel;
    }
    let mons: Vec<Value> = party::load(host, player.uuid())
        .iter()
        .map(|p| {
            let mut v = p.client_view();
            v["enabled"] = json!(can_use(p, &adds));
            v
        })
        .collect();
    if mons.is_empty() {
        return Flow::Cancel;
    }
    PENDING.lock().unwrap().get_or_insert_default().insert(player.uuid(), (ev.click.hand, id));
    let msg = json!({ "mons": mons, "pickMove": false }).to_string();
    let _ = player.send_payload(host, &PayloadId(crate::items::SELECT.into()), PayloadBytes(msg.into_bytes()));
    *ev.cancellation_result = InteractionResult::Success;
    Flow::Cancel
}

/// A PartySelectGUI pick (items' `select <slot>`), when the GUI was ours: the aprijuice still in that hand goes to
/// party slot `slot`. False when the pick is not for an aprijuice, so the items module handles it.
pub fn pick(host: &mut dyn ServerHost, player: u128, slot: Option<usize>) -> bool {
    let Some((hand, id)) = PENDING.lock().unwrap().get_or_insert_default().remove(&player) else { return false };
    let Some(p) = host.player(player) else { return true };
    // stack.isHeld: the same item still in that hand, else another GUI took over since
    let held = hand_stack(host, p, hand).map(|s| s.item().id(&*host));
    if held.as_deref() != Some(id.as_str()) {
        return false;
    }
    if let Some(slot) = slot {
        apply(host, p, hand, slot);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::props::props;
    use super::*;

    #[test]
    fn boosts_clamp_and_criterion() {
        // charizard: AIR SPEED 30-65 (35 wide), LAND SPEED 25-40 (15 wide)
        let mut p = props("charizard", "").unwrap();
        assert_eq!(base_stat(&p, "SPEED"), 30.0);
        assert_eq!(max_boost(&p, "SPEED"), 35.0);
        assert!(!can_apply(&p, "SPEED", true) && can_apply(&p, "SPEED", false));
        // a lowering boost on 0 is skipped; raising clamps at the widest range
        assert!(!add_boosts(&mut p, &[("STAMINA".into(), -2)]));
        assert!(add_boosts(&mut p, &[("SPEED".into(), 40), ("JUMP".into(), 3)]));
        assert_eq!((p.boosts["SPEED"], p.boosts["JUMP"]), (35.0, 3.0));
        assert!(!can_apply(&p, "SPEED", false));
        let all = json!({"requires_owner": true, "ride_stat": "all", "is_max": true});
        assert!(!criterion(&all, &p, true));
        assert!(criterion(&json!({}), &p, true));
        assert!(!criterion(&json!({}), &p, false));
        assert!(criterion(&json!({"requires_owner": false}), &p, false));
        // one named stat only ever answers false in Cobblemon (neither "any" nor "all" returns early); kept
        assert!(!criterion(&json!({"ride_stat": "speed"}), &p, true));
        for s in STATS {
            let m = max_boost(&p, s) as i32;
            add_boosts(&mut p, &[(s.into(), m)]);
        }
        assert!(criterion(&all, &p, true));
        // the stat a style reads: SPEED LAND tops out at its range's end (40) though the boost is 35
        assert_eq!(p.calculate("SPEED", Style::Land), 40.0);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("riding::boost::PENDING", PENDING.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
