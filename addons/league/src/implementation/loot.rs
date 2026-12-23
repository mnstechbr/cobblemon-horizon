//! Prizes: up to three items per win, better with the trainer's level and the player's luck.
use super::{api, roaming::KINDS};
use mod_api::{ServerHost, Text};

/// Name, weight without luck and weight added at luck 1.
const RARITIES: [(&str, f64, f64); 5] = [("common", 500., 0.), ("uncommon", 150., 350.), ("rare", 40., 220.), ("epic", 20., 60.), ("legendary", 2., 72.)];

pub(super) fn chance(level: u32) -> f64 {
    0.15 + 0.30 * f64::from(level.min(100)) / 100.0
}
fn rarity(luck: f64, roll: f64) -> &'static str {
    let weight = |r: &(&str, f64, f64)| r.1 + r.2 * luck.clamp(0.0, 1.0);
    let mut at = roll * RARITIES.iter().map(weight).sum::<f64>();
    for r in &RARITIES {
        at -= weight(r);
        if at < 0.0 {
            return r.0;
        }
    }
    "common"
}
fn unit() -> f64 {
    f64::from(api::rand(1_000_000)) / 1_000_000.0
}

pub(super) fn give(host: &mut dyn ServerHost, player: u128, kind: usize, level: u32, luck: f64, own: Option<&str>) -> Vec<Text> {
    let mut tables: Vec<String> = own.map(str::to_string).into_iter().collect();
    if own.is_none() {
        for category in KINDS[kind].loot {
            if unit() < chance(level) {
                tables.push(format!("cobblemon_league:trainer/{category}/{}", rarity(luck, unit())));
            }
        }
    }
    let mut got = vec![];
    let Some(p) = host.player(player) else { return got };
    let (Some(at), Some(world)) = (p.entity().position(&*host), p.level(&*host)) else { return got };
    for table in tables {
        let Ok(Some(stacks)) = world.roll_loot(host, &table, at, None, None) else {
            eprintln!("[cobblemon] League loot table missing: {table}");
            continue;
        };
        for stack in stacks {
            let label = super::league::tr("reward", vec![Text::literal(stack.count().to_string()), api::item_name(&*host, &stack.item().id(&*host))]);
            if p.give_stack(host, stack).is_ok() {
                got.push(label);
            }
        }
    }
    got
}

#[test]
fn luck_moves_weight_to_better_prizes() {
    assert_eq!(rarity(0.0, 0.0), "common");
    assert_eq!(rarity(1.0, 0.9999), "legendary");
    let share = |luck: f64| (0..10_000).filter(|i| rarity(luck, *i as f64 / 10_000.0) == "common").count();
    assert!(share(0.0) > 6900 && share(1.0) < 3700);
    assert!((chance(0) - 0.15).abs() < 1e-9 && (chance(100) - 0.45).abs() < 1e-9);
}
