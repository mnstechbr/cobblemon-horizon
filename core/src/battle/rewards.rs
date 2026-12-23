//! What a battle leaves on the party (PokemonBattle.end): StandardExperienceCalculator with the Lucky Egg, the x1.2
//! evolution and affection bonuses and the non-OT bonus; Exp. Share's half share for Pokémon that sat the fight out;
//! Generation8EvCalculator's EV yield with the Power items' +8; and the friendship a Pokémon loses each time it
//! faints (Pokemon.currentHealth's setter). Multipliers and award rules come from the Cobblemon config (config.rs).
use std::collections::HashMap;
use std::sync::OnceLock;

use mod_api::Host;

use super::ev_data;
use crate::party::{self, Pokemon};

/// StandardExperienceCalculator's affection threshold.
const AFFECTION: u32 = 220;
/// Generation8EvCalculator.powerItems, in stat order (hp, atk, def, spa, spd, spe).
const POWER_ITEMS: [&str; 6] = [
    "cobblemon:power_weight", "cobblemon:power_bracer", "cobblemon:power_belt", "cobblemon:power_lens", "cobblemon:power_band",
    "cobblemon:power_anklet",
];

/// form.evYield, hp..spe, by [party::form_key].
pub fn ev_yield(species: &str) -> [u32; 6] {
    static T: OnceLock<HashMap<&'static str, [u32; 6]>> = OnceLock::new();
    let t = T.get_or_init(|| {
        ev_data::EV_YIELD
            .lines()
            .filter_map(|l| {
                let (name, evs) = l.split_once('|')?;
                let mut out = [0; 6];
                for (o, v) in out.iter_mut().zip(evs.split(',')) {
                    *o = v.parse().ok()?;
                }
                Some((name, out))
            })
            .collect()
    });
    t.get(species).copied().unwrap_or_default()
}

/// Generation8EvCalculator.calculate(battlePokemon, opponentPokemon): the opponent's yield, +8 in the stat of the
/// Power item `mine` holds.
pub fn evs(mine: &Pokemon, opponent: &Pokemon) -> [u32; 6] {
    let mut out = ev_yield(&opponent.form_key());
    for (i, item) in POWER_ITEMS.iter().enumerate() {
        if mine.held_item == *item {
            out[i] += 8;
        }
    }
    out
}

/// StandardExperienceCalculator.calculate. `party` is the owner's party (for evolution requirements that look at
/// it) and `host` the world they are in (None skips world-dependent requirements, which then fail).
pub fn experience(host: Option<&dyn Host>, player: u128, party: &[Pokemon], mine: &Pokemon, opponent: &Pokemon, participation: f64) -> u32 {
    experience_raw(host, player, party, mine, opponent, participation, &crate::config::get(), false).round() as u32
}

#[allow(clippy::too_many_arguments)]
pub fn experience_raw(host: Option<&dyn Host>, player: u128, party: &[Pokemon], mine: &Pokemon, opponent: &Pokemon,
    participation: f64, c: &crate::config::Config, field_capture: bool) -> f64 {
    let base = opponent.data().map_or(50, |s| s.base_exp) as f64;
    let (opp, lv) = (opponent.level as f64, mine.level as f64);
    let term1 = base * opp / 5.0;
    let term2 = participation;
    let term3 = ((2.0 * opp + 10.0) / (opp + lv + 10.0)).powf(2.5);
    // OriginalTrainerType.PLAYER and the battling player: 1.0, anything else (traded, no OT) 1.5.
    let non_ot = if mine.ot == party::uuid_string(player) { 1.0 } else { 1.5 };
    let lucky_egg = if mine.held_item == "cobblemon:lucky_egg" { c.luckyEggMultiplier } else { 1.0 };
    let evolution = if crate::evolution::could_level_evolve(host, player, party, mine) { 1.2 } else { 1.0 };
    let affection = if mine.friendship >= AFFECTION { 1.2 } else { 1.0 };
    let term4 = term1 * term2 * term3 + 1.0;
    // CaptureOutOfBattleHandler stores the global multiplier as a JVM
    // float (offset 963), then widens it to double before multiplication.
    let global = if field_capture { f64::from(c.experienceMultiplier as f32) } else { c.experienceMultiplier };
    term4 * non_ot * lucky_egg * evolution * affection * global
}

/// PokemonBattle.end for one player's actor: each opposing Pokémon in `fainted` rewards the standing members of
/// `team` (the battle copies) that faced it (`faced(mine, foe)`), or that hold an Exp. Share at half share.
/// Experience only when `wiped` (the fainted Pokémon's whole team fell: awardExperienceOnBattleLoss is off) and
/// `exp` (allowExperienceFromPvP and the like); EVs always. `party` is the stored party, changed in place.
#[allow(clippy::too_many_arguments)]
pub fn award(
    host: Option<&dyn Host>,
    player: u128,
    party: &mut [Pokemon],
    team: &[Pokemon],
    fainted: &[&Pokemon],
    faced: &dyn Fn(&str, &str) -> bool,
    wiped: bool,
    exp: bool,
) {
    let c = crate::config::get();
    // awardExperienceOnBattleLoss gives experience even when the team didn't fall.
    let wiped = wiped || c.awardExperienceOnBattleLoss;
    for foe in fainted {
        // Only the ones still standing, unless awardExperienceToFaintedPokemon.
        for mine in team.iter().filter(|m| m.hp > 0 || c.awardExperienceToFaintedPokemon) {
            let Some(i) = party.iter().position(|p| p.uuid == mine.uuid) else { continue };
            let faced_foe = faced(&mine.uuid, &foe.uuid);
            let share = match () {
                _ if !faced_foe && party[i].held_item == "cobblemon:exp_share" => c.experienceShareMultiplier,
                _ if faced_foe => 1.0,
                _ => continue,
            };
            let snapshot = party.to_vec();
            let xp = experience(host, player, &snapshot, &snapshot[i], foe, share);
            if xp > 0 && wiped && exp {
                let xp = crate::league_api::limited_xp(player, &party[i], xp);
                party[i].add_exp(xp);
            }
            let gain = evs(&party[i], foe);
            for (stat, amount) in gain.iter().enumerate() {
                crate::items::add_ev(&mut party[i].evs, stat, *amount as i32);
            }
        }
    }
}

/// The optional capture handler is separate from normal knockout rewards.
pub(crate) fn capture_xp(host: Option<&dyn Host>, player: u128, team: &mut [Pokemon], foe: &Pokemon,
    faced: Option<&[String]>, c: &crate::config::Config) -> bool {
    c.captureTeamXp && crate::essentials_api::hooks()
        .is_some_and(|api| (api.capture_xp)(host, player, team, foe, faced, c))
}

#[test]
fn capture_xp_without_extension_does_not_mutate_the_team() {
    let mut cfg = crate::config::Config::default();
    cfg.captureTeamXp = true;
    let mut team = [Pokemon::new("squirtle", 5).unwrap()];
    let before = team.clone();
    let foe = Pokemon::new("pidgey", 5).unwrap();
    assert!(!capture_xp(None, 1, &mut team, &foe, None, &cfg));
    assert_eq!(team, before);
}

/// Pokemon.currentHealth's setter: fainting costs 1 friendship.
pub fn on_faint(p: &mut Pokemon) {
    p.friendship = p.friendship.saturating_sub(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ev_yield_and_power_items() {
        assert_eq!(ev_yield("bulbasaur"), [0, 0, 0, 1, 0, 0]);
        assert_eq!(ev_yield("pikachu"), [0, 0, 0, 0, 0, 2]);
        let foe = Pokemon::new("pikachu", 5).unwrap();
        let mut mine = Pokemon::new("bulbasaur", 5).unwrap();
        mine.held_item = "cobblemon:power_bracer".into();
        assert_eq!(evs(&mine, &foe), [0, 8, 0, 0, 0, 2]);
    }

    #[test]
    fn experience_multipliers() {
        let foe = Pokemon::new("caterpie", 5).unwrap();
        let mut mine = Pokemon::new("caterpie", 5).unwrap();
        mine.ot = party::uuid_string(7);
        mine.friendship = 0;
        // base 39 (caterpie): 39*5/5 = 39, term3 = (20/20)^2.5 = 1, (39+1) * 2 = 80; Caterpie evolves at 7, not yet.
        let plain = experience(None, 7, &[], &mine, &foe, 1.0);
        assert_eq!(plain, 80);
        assert_eq!(experience(None, 7, &[], &mine, &foe, 0.5), 41); // (19.5+1)*2
        mine.held_item = "cobblemon:lucky_egg".into();
        assert_eq!(experience(None, 7, &[], &mine, &foe, 1.0), 120);
        mine.held_item.clear();
        mine.friendship = 220;
        assert_eq!(experience(None, 7, &[], &mine, &foe, 1.0), 96);
        assert_eq!(experience(None, 8, &[], &mine, &foe, 1.0), 144, "not its OT");
        // At 7 it could evolve (level requirement met): x1.2, term3 = (20/22)^2.5.
        mine.level = 7;
        mine.friendship = 0;
        let t3 = (20.0f64 / 22.0).powf(2.5);
        assert_eq!(experience(None, 7, &[], &mine, &foe, 1.0), ((39.0 * t3 + 1.0) * 1.2 * 2.0).round() as u32);
    }
}
