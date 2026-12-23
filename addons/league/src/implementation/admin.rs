//! /cobbleleagueadmin <action> <player> [value]
use super::{api, association, league, roaming, world};
use league::tr;
use mod_api::{ServerHost, Tag, Text};
use roaming::Record;

pub(super) fn run(host: &mut dyn ServerHost, _by: Option<u128>, action: &str, player: u128, value: &str) -> Text {
    let Some(p) = host.player(player) else { return tr("save_error", vec![]) };
    let Some(mut data) = p.persistent_data(&*host) else { return tr("save_error", vec![]) };
    let words: Vec<&str> = value.split_whitespace().collect();
    let number = |i: usize| words.get(i).and_then(|w| w.parse::<u32>().ok());
    let bad = || tr("admin_usage", vec![]);
    match action {
        "get" => return report(&data, player),
        "summon" | "spawn" => {
            let (Some(level), Some(at)) = (p.level(&*host), p.entity().position(&*host)) else { return tr("save_error", vec![]) };
            if words.first() == Some(&"association") {
                return if association::put(host, level, at, action == "spawn").is_some() { tr("admin_done", vec![]) } else { bad() };
            }
            let key = match words.first() {
                Some(k) if k.parse::<usize>().is_ok() || k.starts_with("x:") => k.to_string(),
                Some(k) => format!("x:{k}"),
                None => return bad(),
            };
            // "summon" stays for good, "spawn" leaves like any other visitor.
            let Some(r) = roaming::get(&key) else { return tr("unknown_trainer", vec![]) };
            return match world::put_roamer(host, level, at, &r, action == "spawn", None) {
                Some(_) => Text::literal(format!("{} · {}", r.name, r.level)),
                None => bad(),
            };
        }
        "clear" => {
            let ids: Vec<u32> = world::wanderers(&*host).into_iter().filter(|w| w.visitor && !api::npc_in_battle(w.id)).map(|w| w.id).collect();
            for id in &ids {
                if let Some(e) = host.entity(*id) {
                    e.discard(host);
                }
                api::remove_visitor(*id);
            }
            return Text::literal(ids.len().to_string());
        }
        "journey" => return league::force_journey(host, player, words.first().copied().unwrap_or("")),
        "progress" => match number(0) {
            Some(n) if league::set_progress(&mut data, n as usize) => (),
            _ => return bad(),
        },
        "cap" => match (words.first(), number(0)) {
            (Some(&"auto"), _) => drop(data.remove(&league::CAP_KEY.into())),
            (_, Some(n @ 1..=100)) => drop(data.insert(league::CAP_KEY.into(), Tag::Int(n as i32))),
            _ => return bad(),
        },
        "luck" => match number(0) {
            Some(n @ 0..=1000) => drop(data.insert(league::LUCK_KEY.into(), Tag::Int(n as i32))),
            _ => return bad(),
        },
        "defeats" => {
            let mut record = Record::read(&data);
            match (words.first(), number(1)) {
                (Some(&"clear"), _) => record.clear(),
                (Some(key), Some(n)) if roaming::get(key).is_some() => record.set(key, n),
                _ => return bad(),
            }
            record.write(&mut data);
        }
        _ => return bad(),
    }
    if p.set_persistent_data(host, data.clone()).is_err() {
        return tr("save_error", vec![]);
    }
    league::refresh(player, &data);
    report(&data, player)
}

fn report(data: &mod_api::Compound, player: u128) -> Text {
    let record = Record::read(data);
    let kinds = roaming::KINDS.iter().enumerate().map(|(i, k)| (k.id, record.of_kind(i))).filter(|x| x.1 > 0).map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(" · ");
    let keys = record.keys();
    let some = keys.iter().take(20).map(|(k, n)| format!("{k}×{n}")).collect::<Vec<_>>().join(" ");
    tr(
        "admin_report",
        vec![
            Text::literal(league::series(data)),
            Text::literal(league::position(data)),
            Text::literal(league::cap_of(player).map_or("—".into(), |n| n.to_string())),
            Text::literal(format!("{:.3}", league::luck_of(data))),
            Text::literal(record.total().to_string()),
            Text::literal(format!("{kinds}\n{some}")),
        ],
    )
}
