//! PlayerPartyStore.onSecondPassed's healing part, once a second for each player out of battle: fainted Pokémon wake
//! after Cobblemon's defaultFaintTimer with faintAwakenHealthPercent of their HP, hurt ones heal healPercent every
//! healTimer seconds, and persistent statuses run out (poison and bad poison hurt on the way) unless the player
//! sleeps. Cobblemon config defaults; friendship and evolution parts live in evolution/mod.rs.
use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{ServerHost, Text};

use super::{load, rand, save, store, Pokemon};

/// CobblemonConfig.defaultFaintTimer, faintAwakenHealthPercent, healPercent, healTimer.
const FAINT_TIMER: i32 = 300;
const FAINT_AWAKEN_HEALTH: f64 = 0.2;
const HEAL_PERCENT: f64 = 0.05;
const HEAL_TIMER: i32 = 60;
/// PersistentStatus defaultDuration for every 1.8.4 status (config passiveStatuses).
const STATUS_SECONDS: (u32, u32) = (180, 300);

/// The HP each party Pokémon had at the last second, to see the changes Pokemon.currentHealth's setter reacts to.
static LAST_HP: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
static TICKS: Mutex<u32> = Mutex::new(0);
/// Pokemon.metabolismCycle (not saved, as in Cobblemon) by Pokémon uuid.
static METABOLISM: Mutex<Option<HashMap<String, i32>>> = Mutex::new(None);

/// Pokemon.resetMetabolismCycle (Pokemon::feed on the first berry).
pub fn reset_metabolism(uuid: &str) {
    METABOLISM.lock().unwrap().get_or_insert_default().remove(uuid);
}

/// The rest of onSecondPassed's per-Pokémon pass: metabolism while it has fullness (tickMetabolism(20)),
/// interaction cooldowns (tickInteractionCooldown(20)), and ride stamina back by a tenth while nobody rides it.
/// `cycle` is its metabolismCycle.
pub fn second_upkeep(p: &mut Pokemon, cycle: &mut i32, ridden: bool) {
    upkeep(p, cycle, 20);
    if !ridden {
        p.ride_stamina = (p.ride_stamina + 0.1).clamp(0.0, 1.0);
    }
}

/// Pokemon.tickMetabolism(ticks) while it has fullness, and tickInteractionCooldown(ticks) while it has cooldowns.
fn upkeep(p: &mut Pokemon, cycle: &mut i32, ticks: i32) {
    if p.fullness > 0 {
        *cycle += ticks.max(1);
        if *cycle >= p.metabolism_rate() {
            p.set_fullness(p.fullness as i64 - 1);
            *cycle = 0;
        }
    }
    if !p.interaction_cooldowns.is_empty() {
        p.tick_interaction_cooldowns(ticks);
    }
}

/// PokemonPastureBlockEntity's TICKER for a tethered Pokémon (tickMetabolism(1), tickInteractionCooldown(1) each
/// tick), `ticks` ticks at once.
pub fn pasture_upkeep(p: &mut Pokemon, ticks: i32) {
    let mut m = METABOLISM.lock().unwrap();
    upkeep(p, m.get_or_insert_default().entry(p.uuid.clone()).or_insert(0), ticks);
}

/// Every server tick: ServerTickHandler's once-a-second party pass, and the partner mark check.
pub fn tick(host: &mut dyn ServerHost) {
    super::run_actions(host);
    super::marks::partner_tick(host);
    crate::spawn::callbacks::player_tick(host);
    {
        let mut t = TICKS.lock().unwrap();
        *t += 1;
        if *t < 20 {
            return;
        }
        *t = 0;
    }
    for player in host.players().server_players() {
        let uuid = player.uuid();
        if crate::battle::wild::in_battle(uuid) || crate::battle::pvp::in_battle(uuid) || crate::npc::battle::in_battle(uuid) {
            continue;
        }
        let sleeping = host.living(player.entity()).and_then(|l| l.is_sleeping(&*host)).unwrap_or(false);
        let mut party = load(host, uuid);
        let before = party.clone();
        let mut lines = vec![];
        {
            let mut g = LAST_HP.lock().unwrap();
            let last = g.get_or_insert_default();
            let mut m = METABOLISM.lock().unwrap();
            let cycles = m.get_or_insert_default();
            for p in &mut party {
                lines.extend(second(p, sleeping, last.get(&p.uuid).copied(), &mut |n| rand(n)));
                last.insert(p.uuid.clone(), p.hp);
                let ridden = super::sendout::entity_of(uuid, &p.uuid).is_some_and(crate::riding::ridden);
                let cycle = cycles.entry(p.uuid.clone()).or_insert(0);
                second_upkeep(p, cycle, ridden);
            }
        }
        if party != before {
            // Cooldowns counting down alone are written without a sync.
            let quiet = party.iter().zip(&before).all(|(a, b)| a.uuid == b.uuid && {
                let mut a = a.clone();
                a.interaction_cooldowns = b.interaction_cooldowns.clone();
                a == *b
            });
            if quiet { store(host, uuid, &party) } else { save(host, uuid, &party) }
        }
        for l in lines {
            let _ = player.tell(host, l);
        }
    }
}

/// Persistent status messages by Showdown name: the removeMessage key.
fn cure_key(status: &str) -> Option<&'static str> {
    Some(match status {
        "psn" | "tox" => "cobblemon.status.poison.cure",
        "par" => "cobblemon.status.paralysis.cure",
        "slp" => "cobblemon.status.sleep.cure",
        "frz" => "cobblemon.status.frozen.cure",
        "brn" => "cobblemon.status.burn.cure",
        _ => return None,
    })
}

/// Sets HP as Pokemon.currentHealth's setter does: clamped, a faint clears the status and arms the faint timer, and
/// any change restarts the heal timer.
fn set_hp(p: &mut Pokemon, hp: i64) {
    let new = hp.clamp(0, p.max_hp() as i64) as u32;
    if new == p.hp {
        return;
    }
    p.hp = new;
    if new == 0 {
        p.status.clear();
        p.status_timer = None;
        p.faint_timer = Some(FAINT_TIMER);
    }
    p.heal_timer = HEAL_TIMER;
}

/// One second for one party Pokémon; `last_hp` is its HP a second ago (None: first seen). The chat lines to send.
pub fn second(p: &mut Pokemon, sleeping: bool, last_hp: Option<u32>, rand: &mut dyn FnMut(u32) -> u32) -> Vec<Text> {
    let mut out = vec![];
    let max = p.max_hp();
    // Changes made elsewhere (battles, items, commands) reach the setter's side effects here.
    if last_hp.is_some_and(|l| l != p.hp) {
        p.heal_timer = HEAL_TIMER;
    }
    if p.hp == 0 && p.faint_timer.is_none() {
        p.status.clear();
        p.status_timer = None;
        p.faint_timer = Some(FAINT_TIMER);
    }
    if p.hp == 0 {
        // Awake from fainted.
        let t = p.faint_timer.unwrap_or(FAINT_TIMER) - 1;
        p.faint_timer = Some(t);
        if t <= -1 {
            set_hp(p, (max as f64 * FAINT_AWAKEN_HEALTH).ceil() as i64);
            p.faint_timer = None;
            out.push(Text::translate("cobblemon.party.faintRecover", vec![p.name()]));
        }
    } else if p.hp < max {
        // Passive healing while below full health.
        p.heal_timer -= 1;
        if p.heal_timer <= -1 {
            p.heal_timer = HEAL_TIMER;
            let amount = (max as f64 * HEAL_PERCENT).max(1.0).round() as i64;
            set_hp(p, p.hp as i64 + amount);
        }
    }

    // Statuses.
    if !p.status.is_empty() && !sleeping {
        let left = *p.status_timer.get_or_insert_with(|| STATUS_SECONDS.0 + rand(STATUS_SECONDS.1 - STATUS_SECONDS.0 + 1));
        if left == 0 {
            if let Some(k) = cure_key(&p.status) {
                out.push(Text::translate(k, vec![p.name()]));
            }
            p.status.clear();
            p.status_timer = None;
        } else {
            // PoisonStatus / PoisonBadlyStatus: 1 in 15 each second, 5% (10% badly) of max HP, Poison Heal heals instead.
            let share = match p.status.as_str() {
                "psn" => Some(0.05),
                "tox" => Some(0.1),
                _ => None,
            };
            if let Some(share) = share.filter(|_| p.hp > 0 && rand(15) == 0) {
                let dmg = ((max as f64 * share).round() as i64).max(1);
                let sign = if p.ability == "poisonheal" { -1 } else { 1 };
                set_hp(p, p.hp as i64 - dmg * sign);
                if p.hp == max {
                    p.status.clear();
                    p.status_timer = None;
                }
            }
            if let Some(t) = p.status_timer.as_mut() {
                *t = t.saturating_sub(1);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> Pokemon {
        Pokemon::new("bulbasaur", 50).unwrap()
    }

    #[test]
    fn upkeep_metabolism_cooldowns_stamina() {
        let mut p = mon();
        p.fullness = 2;
        p.ride_stamina = 0.35;
        p.interaction_cooldowns.insert("cobblemon:shears".into(), 30);
        let rate = p.metabolism_rate();
        let mut cycle = 0;
        second_upkeep(&mut p, &mut cycle, true);
        assert_eq!((cycle, p.ride_stamina), (20, 0.35));
        assert_eq!(p.interaction_cooldowns["cobblemon:shears"], 10);
        second_upkeep(&mut p, &mut cycle, false);
        assert!(p.interaction_cooldowns.is_empty() && (p.ride_stamina - 0.45).abs() < 1e-6);
        while p.fullness == 2 {
            second_upkeep(&mut p, &mut cycle, false);
        }
        assert_eq!((p.fullness, cycle), (1, 0));
        assert!(rate > 0 && rate % 20 == 0 && p.ride_stamina == 1.0);
    }

    #[test]
    fn faint_recovery_after_the_timer() {
        let mut p = mon();
        let max = p.max_hp();
        p.hp = 0;
        p.status = "par".into();
        let mut r = |_| 1;
        for s in 0..=300 {
            let h = p.hp;
            let lines = second(&mut p, false, Some(h), &mut r);
            assert_eq!(lines.is_empty(), s < 300, "second {s}");
        }
        assert_eq!(p.hp, (max as f64 * 0.2).ceil() as u32);
        assert!(p.status.is_empty() && p.faint_timer.is_none() && p.heal_timer == HEAL_TIMER);
    }

    #[test]
    fn passive_heal_every_61_seconds() {
        let mut p = mon();
        let max = p.max_hp();
        p.hp = max / 2;
        let mut r = |_| 1;
        // First sight of a changed HP starts the timer (the setter's healTimer = 60).
        second(&mut p, false, Some(max), &mut r);
        let mut healed_at = None;
        for s in 1..=70 {
            let before = p.hp;
            let h = p.hp;
            second(&mut p, false, Some(h), &mut r);
            if p.hp > before {
                healed_at = Some(s);
                assert_eq!(p.hp - before, (max as f64 * 0.05).round() as u32);
                break;
            }
        }
        assert_eq!(healed_at, Some(60));
    }

    #[test]
    fn status_expires_with_its_message() {
        let mut p = mon();
        p.status = "brn".into();
        let mut r = |n: u32| if n == 15 { 1 } else { 0 }; // shortest period, 180 s
        let mut msg = 0;
        for _ in 0..181 {
            let h = p.hp;
            msg += second(&mut p, false, Some(h), &mut r).len();
        }
        assert!(p.status.is_empty() && p.status_timer.is_none() && msg == 1);
        // Sleeping players' Pokémon keep it.
        p.status = "slp".into();
        for _ in 0..400 {
            let h = p.hp;
            second(&mut p, true, Some(h), &mut r);
        }
        assert_eq!(p.status, "slp");
    }

    #[test]
    fn poison_hurts_and_poison_heal_heals() {
        let mut p = mon();
        let max = p.max_hp();
        p.status = "tox".into();
        let h = p.hp;
        second(&mut p, false, Some(h), &mut |_| 0);
        assert_eq!(p.hp, max - (max as f64 * 0.1).round() as u32);
        p.ability = "poisonheal".into();
        p.status = "psn".into();
        let h = p.hp;
        second(&mut p, false, Some(h), &mut |_| 0);
        assert!(p.hp > max - (max as f64 * 0.1).round() as u32);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("party::heal::LAST_HP", LAST_HP.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("party::heal::METABOLISM", METABOLISM.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
