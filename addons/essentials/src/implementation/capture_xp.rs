#[cfg(test)]
use cobblemon::essentials_api::experience;
use cobblemon::essentials_api::{self as api, Config, Pokemon, evs, experience_raw};
use mod_api::Host;

/// Apply one capture reward. Field captures use the first eligible team member
/// when Exp. All is off. A battle instead uses the participants recorded by the engine.
pub(super) fn capture_xp(
    host: Option<&dyn Host>,
    player: u128,
    team: &mut [Pokemon],
    foe: &Pokemon,
    faced: Option<&[String]>,
    c: &Config,
) -> bool {
    let (percent, all, grant_evs) = if faced.is_some() {
        (
            c.captureBattlePercent,
            c.captureBattleAll,
            c.captureBattleEvs,
        )
    } else {
        (c.captureFieldPercent, c.captureFieldAll, c.captureFieldEvs)
    };
    if percent == 0.0 && !grant_evs {
        return false;
    }
    let original: Vec<_> = team
        .iter()
        .filter(|m| m.uuid != foe.uuid)
        .cloned()
        .collect();
    let allow_fainted = match if faced.is_some() {
        c.captureBattleFainted
    } else {
        c.captureFieldFainted
    } {
        1 => false,
        2 => true,
        _ => c.awardExperienceToFaintedPokemon,
    };
    let eligible = |m: &Pokemon| m.hp > 0 || allow_fainted;
    let lead = original.iter().find(|m| eligible(m));
    let mut changed = false;
    for mine in team
        .iter_mut()
        .filter(|m| m.uuid != foe.uuid && eligible(m))
    {
        let participant = match faced {
            Some(ids) => ids.contains(&mine.uuid),
            None => lead.is_some_and(|m| m.uuid == mine.uuid),
        };
        if !participant && !all && mine.held_item != "cobblemon:exp_share" {
            continue;
        }
        // Exp. All changes eligibility, not the share of a nonparticipant.
        let share = if participant {
            1.0
        } else {
            c.experienceShareMultiplier
        };
        if percent > 0.0 && mine.level < api::max_level() {
            // The Java battle handler passes the multiplier to the calculator.
            // The field handler applies it at the end, before the single rounding.
            let multiplier = percent / 100.0;
            let (participation, final_factor) = if faced.is_some() {
                (share * multiplier, 1.0)
            } else {
                (share, multiplier)
            };
            let raw = experience_raw(
                host,
                player,
                &original,
                mine,
                foe,
                participation,
                c,
                faced.is_none(),
            );
            let xp = capture_round(raw, final_factor).min(u32::MAX - mine.exp);
            let xp = cobblemon::league_api::limited_xp(player, mine, xp);
            if xp > 0 {
                mine.add_exp(xp);
                changed = true;
            }
        }
        if grant_evs {
            for (stat, gain) in evs(mine, foe).into_iter().enumerate() {
                changed |= api::add_ev(&mut mine.evs, stat, gain as i32) > 0;
            }
        }
    }
    changed
}

#[test]
fn field_capture_rewards_survive_party_storage_with_exact_evs_and_xp() {
    let mut c = Config::default();
    c.experienceMultiplier = 1.;
    c.captureFieldPercent = 50.;
    c.captureFieldEvs = true;
    let foe = Pokemon::new("pidgey", 5).unwrap();
    let mut team = [
        Pokemon::new("squirtle", 5).unwrap(),
        Pokemon::new("bulbasaur", 5).unwrap(),
        Pokemon::new("charmander", 5).unwrap(),
        foe.clone(),
    ];
    team[0].hp = 0;
    team[1].held_item = "cobblemon:power_bracer".into();
    team[2].held_item = "cobblemon:exp_share".into();
    for mine in &mut team[..3] {
        mine.ot = api::uuid_string(42);
        mine.friendship = 50;
        mine.evs = [0; 6];
    }
    let before = team.clone();
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    // Equal level 5, original trainer, no bonuses. The base term simplifies
    // to the species yield. A field percentage scales the +1 as well.
    let base = foe.data().unwrap().base_exp as f64;
    let expected = [
        0,
        ((base + 1.) * 0.5).round() as u32,
        ((base * 0.5 + 1.) * 0.5).round() as u32,
        0,
    ];
    let evs = [[0; 6], [0, 8, 0, 0, 0, 1], [0, 0, 0, 0, 0, 1], foe.evs];
    for (i, mon) in team.iter().enumerate() {
        let saved = api::storage_roundtrip(mon).unwrap();
        assert_eq!(saved.exp, before[i].exp + expected[i]);
        assert_eq!(saved.evs, evs[i]);
    }
}

#[test]
fn battle_capture_evs_obey_both_caps_when_participant_is_repeated() {
    let mut c = Config::default();
    c.captureBattlePercent = 0.;
    c.captureBattleEvs = true;
    let foe = Pokemon::new("pidgey", 5).unwrap();
    let mut team = [
        Pokemon::new("squirtle", 5).unwrap(),
        Pokemon::new("bulbasaur", 5).unwrap(),
    ];
    team[0].evs = [0, 251, 0, 0, 0, 0];
    team[1].evs = [252, 5, 252, 0, 0, 0];
    for m in &mut team {
        m.held_item = "cobblemon:power_bracer".into();
    }
    let faced = [
        team[0].uuid.clone(),
        team[1].uuid.clone(),
        team[0].uuid.clone(),
    ];
    assert!(capture_xp(None, 42, &mut team, &foe, Some(&faced), &c));
    assert_eq!(team[0].evs, [0, 252, 0, 0, 0, 1]);
    assert_eq!(team[1].evs, [252, 6, 252, 0, 0, 0]);
    assert!(!capture_xp(
        None,
        42,
        &mut team[1..],
        &foe,
        Some(&faced),
        &c
    ));
}

#[test]
fn capture_uses_one_config_snapshot_and_widens_field_multiplier() {
    let mut c = Config::default();
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team = [Pokemon::new("squirtle", 7).unwrap()];
    team[0].held_item = "cobblemon:lucky_egg".into();
    c.luckyEggMultiplier = 0.;
    assert!(!capture_xp(None, 42, &mut team, &foe, None, &c));
    c.luckyEggMultiplier = 2.;
    c.experienceMultiplier = 1.;
    let raw = experience_raw(None, 42, &team, &team[0], &foe, 1., &c, true);
    assert!(raw > 0.);
    c.experienceMultiplier = 1.00000001;
    assert_eq!(
        experience_raw(None, 42, &team, &team[0], &foe, 1., &c, true),
        raw
    );
    assert!(experience_raw(None, 42, &team, &team[0], &foe, 1., &c, false) > raw);
}

#[test]
fn capture_empty_battle_has_no_lead_bonus_and_field_rounds_once() {
    let mut c = Config::default();
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team = [Pokemon::new("squirtle", 7).unwrap()];
    let before = team[0].exp;
    assert!(!capture_xp(None, 42, &mut team, &foe, Some(&[]), &c));
    assert_eq!(before, team[0].exp);
    // The field handler multiplies before roundToInt. A raw 2.51 XP
    // must pay 3. Test an exact half as well via the dedicated helper.
    let raw = experience_raw(None, 42, &team, &team[0], &foe, 1., &c, true);
    c.captureFieldPercent = 251. / raw;
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    assert_eq!(team[0].exp, before + 3);
    assert_eq!(capture_round(5., 0.5), 3);
    assert_eq!(capture_round(4.99, 0.5), 2);
    assert_eq!(capture_round(2.51, 0.9), 2);
}

fn capture_round(raw: f64, final_factor: f64) -> u32 {
    // Kotlin roundToInt saturates at Int.MAX_VALUE. Negative XP is disabled.
    ((raw * final_factor).round() as i32).max(0) as u32
}

#[test]
fn capture_modes_select_participants_and_independent_rewards() {
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team = vec![
        Pokemon::new("bulbasaur", 5).unwrap(),
        Pokemon::new("squirtle", 7).unwrap(),
        foe.clone(),
    ];
    let before = team.clone();
    let mut c = Config::default();
    assert!(!c.captureBattleAll);
    c.captureBattleEvs = true;
    c.captureBattlePercent = 0.0;
    let faced = [team[1].uuid.clone()];
    assert!(capture_xp(None, 42, &mut team, &foe, Some(&faced), &c));
    assert_eq!(team[0].evs, before[0].evs);
    assert_eq!(team[1].evs, evs(&before[1], &foe));
    assert_eq!(team[1].exp, before[1].exp);
    assert_eq!(team[2].evs, foe.evs);
    assert!(!c.captureFieldAll);
    c.captureFieldPercent = 50.0;
    let base = experience_raw(None, 42, &team[..2], &team[0], &foe, 1.0, &c, true);
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    assert_eq!(team[0].exp, before[0].exp + (base * 0.5).round() as u32);
    assert_eq!(team[1].exp, before[1].exp);
    assert_eq!(team[0].evs, before[0].evs);
}

#[test]
fn capture_pays_each_existing_member_once_without_evs() {
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team = vec![
        Pokemon::new("bulbasaur", 5).unwrap(),
        Pokemon::new("squirtle", 7).unwrap(),
        foe.clone(),
    ];
    let before = team.clone();
    let mut c = Config::default();
    c.captureFieldAll = true;
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    for i in 0..2 {
        let share = if i == 0 {
            1.0
        } else {
            c.experienceShareMultiplier
        };
        let xp = experience(None, 42, &before[..2], &before[i], &foe, share);
        assert_eq!(team[i].exp, before[i].exp + xp);
        assert_eq!(team[i].evs, before[i].evs);
    }
    assert_eq!(team[2].exp, foe.exp);
    assert!(!capture_xp(None, 42, &mut team[2..], &foe, None, &c));
}

#[test]
fn battle_capture_share_and_percent_precede_calculator_rounding() {
    let mut c = Config::default();
    c.captureBattleAll = true;
    c.captureBattlePercent = 75.625;
    c.experienceShareMultiplier = 0.25;
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team = [
        Pokemon::new("squirtle", 7).unwrap(),
        Pokemon::new("bulbasaur", 5).unwrap(),
    ];
    let before = team.clone();
    let faced = [team[1].uuid.clone()];
    assert!(capture_xp(None, 42, &mut team, &foe, Some(&faced), &c));
    for (i, share) in [0.25, 1.0].into_iter().enumerate() {
        let xp = experience(None, 42, &before, &before[i], &foe, 0.75625 * share);
        assert_eq!(team[i].exp, before[i].exp + xp);
    }
}

#[test]
fn fainted_capture_policy_is_independent_per_mode() {
    let mut c = Config::default();
    let foe = Pokemon::new("pidgey", 10).unwrap();
    let mut team = [Pokemon::new("squirtle", 7).unwrap()];
    team[0].hp = 0;
    c.awardExperienceToFaintedPokemon = true;
    assert_eq!((c.captureBattleFainted, c.captureFieldFainted), (1, 1));
    assert!(!capture_xp(None, 42, &mut team, &foe, None, &c));
    c.captureFieldFainted = 0;
    assert!(!capture_xp(None, 42, &mut team, &foe, Some(&[]), &c));
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    c.awardExperienceToFaintedPokemon = false;
    c.captureBattleFainted = 0;
    team[0].hp = 0;
    assert!(!capture_xp(None, 42, &mut team, &foe, Some(&[]), &c));
    assert!(!capture_xp(None, 42, &mut team, &foe, None, &c));
    c.captureFieldFainted = 2;
    team[0].hp = 0;
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    assert_eq!(team[0].hp, 0);
}

#[test]
fn capture_sent_to_pc_skips_capped_members() {
    let foe = Pokemon::new("pidgey", 8).unwrap();
    let mut team: Vec<_> = (0..api::PARTY_SIZE)
        .map(|_| Pokemon::new("squirtle", 7).unwrap())
        .collect();
    team[0].level = api::max_level();
    let before = team.clone();
    let mut c = Config::default();
    c.captureFieldAll = true;
    assert!(capture_xp(None, 42, &mut team, &foe, None, &c));
    assert_eq!(team[0].exp, before[0].exp);
    assert!(team.iter().zip(&before).skip(1).all(|(a, b)| a.exp > b.exp));
}
