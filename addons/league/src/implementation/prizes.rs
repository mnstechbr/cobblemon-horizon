//! What a win leaves behind: the record, prizes, commands and achievements.
use super::{api, league, loot, roaming, speech, world};
use mod_api::{Identifier, ServerHost, Text};
use roaming::{KINDS, Record, Roamer};

const TOTALS: [usize; 8] = [1, 10, 50, 100, 250, 500, 1000, 1500];
const OF_KIND: usize = 10;

pub(super) fn grant(host: &mut dyn ServerHost, player: u128, id: &str) {
    if let (Some(p), Ok(key)) = (host.player(player), Identifier::parse(&format!("cobblemon_league:league/{id}"))) {
        p.award_advancement(host, &key, None);
    }
}

/// Steps of the journey: its first trainer, the half and the end.
fn stages(done: usize, total: usize) -> Vec<&'static str> {
    [(done >= 1, "journey_first"), (done * 2 >= total, "journey_half"), (done >= total, "journey_done")].into_iter().filter(|x| x.0).map(|x| x.1).collect()
}
pub(super) fn stage_beaten(host: &mut dyn ServerHost, player: u128, done: usize, total: usize) {
    for id in stages(done, total) {
        grant(host, player, id);
    }
}

/// Only a decisive first battle, never practice.
pub(super) fn roamer_beaten(host: &mut dyn ServerHost, player: u128, npc: u32, r: &Roamer) {
    speech::say(host, npc, player, "beaten");
    world::rest(player, r.key.clone(), r.cooldown);
    let Some(p) = host.player(player) else { return };
    let Some(mut data) = p.persistent_data(&*host) else { return };
    let mut record = Record::read(&data);
    record.add(&r.key, true);
    record.write(&mut data);
    let luck = league::luck_of(&data);
    if p.set_persistent_data(host, data).is_err() {
        let _ = p.tell(host, league::tr("save_error", vec![]));
        return;
    }
    let mut message = league::tr("beaten", vec![Text::literal(r.name.clone()), Text::literal(record.total().to_string())]);
    if let Some((id, count)) = &r.reward {
        let stack = Identifier::parse(id).ok().and_then(|i| host.item_key(&i)).and_then(|k| mod_api::ItemStack::new(k, *count));
        let line = if stack.is_some_and(|s| p.give_stack(host, s).is_ok()) {
            league::tr("reward", vec![Text::literal(count.to_string()), api::item_name(&*host, id)])
        } else {
            league::tr("reward_error", vec![])
        };
        message = message.append(Text::literal(" ")).append(line);
    }
    for line in loot::give(host, player, r.kind, r.level, luck, r.loot.as_deref()) {
        message = message.append(Text::literal(" ")).append(line);
    }
    let _ = p.tell(host, message);
    if let Some(name) = p.name(&*host).filter(|n| n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')) {
        for line in &r.commands {
            host.commands().run_command(&line.replace("{player}", &name));
        }
    }
    for n in TOTALS.into_iter().filter(|n| record.total() >= *n) {
        grant(host, player, &format!("total_{n}"));
    }
    if record.of_kind(r.kind) >= OF_KIND {
        grant(host, player, &format!("kind_{}", KINDS[r.kind].id));
    }
}

#[test]
fn every_achievement_and_prize_table_exists() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/data/cobblemon_league");
    let has = |path: String| assert!(std::path::Path::new(&format!("{root}/{path}.json")).is_file(), "{path}");
    for n in TOTALS {
        has(format!("advancement/league/total_{n}"));
    }
    for k in KINDS {
        has(format!("advancement/league/kind_{}", k.id));
        for category in k.loot {
            for rarity in ["common", "uncommon", "rare", "epic", "legendary"] {
                has(format!("loot_table/trainer/{category}/{rarity}"));
            }
        }
    }
    assert_eq!(stages(1, 12), ["journey_first"]);
    assert_eq!(stages(12, 12).len(), 3);
    for id in stages(12, 12).into_iter().chain(["freeroam", "root"]) {
        has(format!("advancement/league/{id}"));
    }
}
