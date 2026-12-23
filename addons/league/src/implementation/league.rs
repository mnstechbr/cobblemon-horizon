//! Optional league campaign. Both visitors and placed trainers use the same route.
//! Progress is part of each player's world save, independent of NPC entity IDs.
use super::api;
use mod_api::HostBlockStates;
use mod_api::{Compound, ServerHost, Tag, Text};
use serde_json::{Value, json};

pub(super) fn tr(key: &str, args: Vec<Text>) -> Text {
    Text::translate(format!("cobblemon.league.{key}"), args)
}
const KEY: &str = "cobblemon_league_route_1";
pub(super) const CARD: &str = "cobblemon_league:league_card";
pub(super) const ROAMING: &str = "cobblemon:league_wanderer";
pub(super) const ENVOY: &str = "cobblemon:league_association";
/// Operator overrides kept with the player.
pub(super) const CAP_KEY: &str = "cobblemon_league_cap";
pub(super) const LUCK_KEY: &str = "cobblemon_league_luck";
const FREEROAM_KEY: &str = "cobblemon_league_freeroam";
const FREEROAM: &str = "freeroam";
const BUILT_IN: &str = "league";

/// Level caps by player, readable while experience is being given out.
static CAPS: std::sync::RwLock<Option<std::collections::HashMap<u128, u32>>> = std::sync::RwLock::new(None);
pub(super) fn cap_of(player: u128) -> Option<u32> {
    CAPS.read().ok()?.as_ref()?.get(&player).copied()
}
/// None when the cap is off or experience may pass it.
pub(super) fn experience_cap(player: u128) -> Option<u32> {
    let c = api::settings();
    (c.leagueLevelCap && !c.leagueOverLeveling).then(|| cap_of(player)).flatten()
}
pub(super) fn refresh(player: u128, data: &Compound) {
    let c = api::settings();
    let mut caps = CAPS.write().unwrap();
    let caps = caps.get_or_insert_with(Default::default);
    if c.leagueLevelCap {
        caps.insert(player, cap(data, c.leagueInitialCap, c.leagueRelativeCap));
    } else {
        caps.remove(&player);
    }
}
pub(super) fn refresh_all(host: &dyn ServerHost) {
    for p in host.players().server_players() {
        if let Some(data) = p.persistent_data(host) {
            refresh(p.uuid(), &data);
        }
    }
}
pub(super) fn stop() {
    *CAPS.write().unwrap() = None;
}
/// The strongest Pokémon of the next league trainer, never under the initial cap.
fn cap(data: &Compound, initial: i32, relative: i32) -> u32 {
    if let Some(Tag::Int(n)) = data.get(&CAP_KEY.into()) {
        return (*n).clamp(1, 100) as u32;
    }
    match progress(data) {
        Some(next) if next < end(next) && !freeroam(data) => (level(next) as i32 + relative).max(initial).clamp(1, 100) as u32,
        _ => 100,
    }
}
pub(super) fn freeroam(data: &Compound) -> bool {
    matches!(data.get(&FREEROAM_KEY.into()), Some(Tag::Int(1)))
}
/// The league trainer this player is looking for.
pub(super) fn wanted(data: &Compound) -> Option<usize> {
    progress(data).filter(|n| *n < end(*n) && !freeroam(data))
}
/// Ready to choose a journey: none started, all done, or roaming freely.
pub(super) fn choosing(data: &Compound) -> bool {
    freeroam(data) || progress(data).is_some_and(|n| n == base(n) || n >= end(n))
}
pub(super) fn series(data: &Compound) -> String {
    if freeroam(data) {
        return FREEROAM.into();
    }
    let routes = super::local_teams::routes();
    if routes.is_empty() { BUILT_IN.into() } else { routes[selected(data, &routes)].id.clone() }
}
pub(super) fn position(data: &Compound) -> String {
    progress(data).map_or("?".into(), |n| format!("{}/{}", n - base(n), end(n) - base(n)))
}
pub(super) fn luck_of(data: &Compound) -> f64 {
    luck(data, &super::local_teams::routes())
}
pub(super) fn set_progress(data: &mut Compound, n: usize) -> bool {
    let slot = progress(data).unwrap_or(0);
    if n > end(slot) - base(slot) {
        return false;
    }
    data.insert(key(slot).as_str().into(), Tag::Int(n as i32));
    true
}
/// One route finished opens freeroam.
fn may_freeroam(data: &Compound, routes: &[Route]) -> bool {
    !api::settings().leagueFreeroamLock || luck(data, routes) > 0.0 && any_finished(data, routes)
}
fn any_finished(data: &Compound, routes: &[Route]) -> bool {
    read_progress(data, KEY, ROUTE.len()) == Some(ROUTE.len()) || routes.iter().any(|r| read_progress(data, &campaign_key(&r.id), r.len) == Some(r.len))
}
/// What the envoy can open for this player: id and title, without the current one.
pub(super) fn journeys(data: &Compound) -> Vec<(String, String)> {
    let routes = super::local_teams::routes();
    let current = series(data);
    let mut all: Vec<String> = if routes.is_empty() { vec![BUILT_IN.into()] } else { (0..routes.len()).filter(|&i| unlocked(data, &routes, i)).map(|i| routes[i].id.clone()).collect() };
    if may_freeroam(data, &routes) {
        all.push(FREEROAM.into());
    }
    all.retain(|id| *id != current);
    all.into_iter().map(|id| (id.clone(), format!("» {id}"))).collect()
}
pub(super) fn force_journey(host: &mut dyn ServerHost, player: u128, id: &str) -> Text {
    change_journey(host, player, id, true)
}
/// The name a league trainer's rest is stored under.
pub(super) fn rest_key(index: usize) -> String {
    format!("{}#{}", key(index), index % STRIDE)
}

struct Trainer {
    class: &'static str,
    name: &'static str,
    level: u32,
    team: &'static [&'static str],
}

// Order is a persisted contract. Append future stages instead of sorting this list.
const ROUTE: &[Trainer] = &[
    Trainer {
        class: "cobblemon:league_iris",
        name: "Iris",
        level: 10,
        team: &["pidgey", "oddish"],
    },
    Trainer {
        class: "cobblemon:league_bento",
        name: "Bento",
        level: 18,
        team: &["geodude", "poliwag", "pikachu"],
    },
    Trainer {
        class: "cobblemon:league_sol",
        name: "Sol",
        level: 26,
        team: &["fearow", "gloom", "wartortle", "arcanine"],
    },
    Trainer {
        class: "cobblemon:league_olivia",
        name: "Olivia",
        level: 32,
        team: &["vivillon", "parasect", "scyther", "heracross"],
    },
    Trainer {
        class: "cobblemon:league_caio",
        name: "Caio",
        level: 38,
        team: &["magneton", "electrode", "jolteon", "raichu"],
    },
    Trainer {
        class: "cobblemon:league_lua",
        name: "Lua",
        level: 44,
        team: &["slowbro", "hypno", "kadabra", "espeon", "starmie"],
    },
    Trainer {
        class: "cobblemon:league_nilo",
        name: "Nilo",
        level: 50,
        team: &["pelipper", "ludicolo", "lapras", "vaporeon", "gyarados"],
    },
    Trainer {
        class: "cobblemon:league_terra",
        name: "Terra",
        level: 56,
        team: &["sandslash", "dugtrio", "rhydon", "golem", "nidoking"],
    },
    Trainer {
        class: "cobblemon:league_luz",
        name: "Luz",
        level: 62,
        team: &[
            "ninetales",
            "venusaur",
            "rapidash",
            "exeggutor",
            "flareon",
            "charizard",
        ],
    },
    Trainer {
        class: "cobblemon:league_neve",
        name: "Neve",
        level: 68,
        team: &[
            "abomasnow",
            "glaceon",
            "cloyster",
            "dewgong",
            "mamoswine",
            "lapras",
        ],
    },
    Trainer {
        class: "cobblemon:league_vento",
        name: "Vento",
        level: 74,
        team: &[
            "crobat",
            "aerodactyl",
            "flygon",
            "altaria",
            "dragonite",
            "salamence",
        ],
    },
    Trainer {
        class: "cobblemon:league_aurora",
        name: "Aurora",
        level: 80,
        team: &[
            "gengar",
            "snorlax",
            "arcanine",
            "blastoise",
            "scizor",
            "garchomp",
        ],
    },
];

pub(super) fn stage(class: &str) -> Option<usize> {
    ROUTE.iter().position(|t| t.class == class)
}

use super::local_teams::{Route, STRIDE};
const SELECTION: &str = "cobblemon_league_selected_campaign";
fn base(index: usize) -> usize {
    index - index % STRIDE
}
fn end(index: usize) -> usize {
    super::local_teams::campaign(index).map_or(ROUTE.len(), |(_, n)| base(index) + n)
}
fn campaign_key(id: &str) -> String {
    format!("cobblemon_league_campaign_{id}")
}
fn key(index: usize) -> String {
    super::local_teams::campaign(index).map_or_else(|| KEY.to_string(), |(id, _)| campaign_key(&id))
}
fn unlocked(data: &Compound, routes: &[Route], slot: usize) -> bool {
    routes[slot].requires.iter().all(|&i|{
        let route=&routes[i];
        matches!(data.get(&campaign_key(&route.id).as_str().into()),Some(Tag::Int(n)) if *n==route.len as i32)
    })
}
fn selected(data: &Compound, routes: &[Route]) -> usize {
    if routes.len() <= 1 {
        return 0;
    }
    let Some(Tag::String(s)) = data.get(&SELECTION.into()) else {
        return 0;
    };
    routes
        .iter()
        .position(|r| r.id == s.to_string_lossy())
        .filter(|&i| unlocked(data, routes, i))
        .unwrap_or(0)
}
fn choose(data: &mut Compound, routes: &[Route], id: &str) -> Result<(), Text> {
    let slot = routes
        .iter()
        .position(|r| r.id == id)
        .ok_or_else(|| tr("unknown", vec![]))?;
    if !unlocked(data, routes, slot) {
        let needed = routes[slot]
            .requires
            .iter()
            .map(|&i| routes[i].id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(tr("required", vec![Text::literal(needed)]));
    }
    data.insert(SELECTION.into(), Tag::String(id.into()));
    Ok(())
}
pub(super) fn select_journey(host: &mut dyn ServerHost, player: u128, id: &str) -> Text {
    change_journey(host, player, id, false)
}
fn change_journey(host: &mut dyn ServerHost, player: u128, id: &str, force: bool) -> Text {
    if !api::enabled() {
        return tr("disabled", vec![]);
    }
    let Some(p) = host.player(player) else {
        return tr("save_error", vec![]);
    };
    let Some(mut data) = p.persistent_data(host) else {
        return tr("save_error", vec![]);
    };
    let routes = super::local_teams::routes();
    if id.is_empty() {
        let roaming = freeroam(&data);
        let active = if roaming { usize::MAX } else { selected(&data, &routes) };
        let mut list = Text::literal("/cobbleleague journey <id>");
        if routes.is_empty() {
            list = list.append(Text::literal(format!(" · {}{BUILT_IN} {}", if roaming { "" } else { "▶ " }, position(&data))));
        }
        for (i, r) in routes.iter().enumerate() {
            let done = read_progress(&data, &campaign_key(&r.id), r.len)
                .map_or("?".to_string(), |n| n.to_string());
            list = list.append(Text::literal(" · "));
            if i == active {
                list = list.append(Text::literal("▶ "));
            } else if !unlocked(&data, &routes, i) {
                list = list
                    .append(tr("journey_locked", vec![]))
                    .append(Text::literal(" "));
            }
            list = list.append(Text::literal(format!("{} {done}/{}", r.id, r.len)));
        }
        list = list.append(Text::literal(if roaming { " · ▶ " } else { " · " }));
        if !may_freeroam(&data, &routes) {
            list = list.append(tr("journey_locked", vec![])).append(Text::literal(" "));
        }
        return list.append(Text::literal(FREEROAM));
    }
    if api::in_battle(player) || api::player_in_dialogue(player) {
        return tr("interaction", vec![]);
    }
    if id == FREEROAM {
        if !force && !may_freeroam(&data, &routes) {
            return tr("freeroam_locked", vec![]);
        }
        data.insert(FREEROAM_KEY.into(), Tag::Int(1));
    } else {
        if routes.is_empty() {
            if id != BUILT_IN {
                return tr("unknown", vec![]);
            }
        } else if force {
            if !routes.iter().any(|r| r.id == id) {
                return tr("unknown", vec![]);
            }
            data.insert(SELECTION.into(), Tag::String(id.into()));
        } else if let Err(message) = choose(&mut data, &routes, id) {
            return message;
        }
        data.remove(&FREEROAM_KEY.into());
    }
    if p.set_persistent_data(host, data.clone()).is_err() {
        return tr("save_error", vec![]);
    }
    refresh(player, &data);
    if id == FREEROAM {
        super::prizes::grant(host, player, "freeroam");
        return tr("freeroam", vec![]);
    }
    status(host, player)
}
pub(super) fn name(index: usize) -> String {
    super::local_teams::get(index)
        .and_then(|t| t.name)
        .unwrap_or_else(|| ROUTE[index % ROUTE.len()].name.to_string())
}
pub(super) fn index_of(class: &str, interaction: Option<&Value>) -> Option<usize> {
    let base = stage(class)?;
    let marker = interaction.unwrap_or(&Value::Null);
    if let Some(id) = marker["campaign"].as_str() {
        let local = usize::try_from(marker["stage"].as_u64()?).ok()?;
        if local % ROUTE.len() != base {
            return None;
        }
        super::local_teams::resolve(id, local)
    } else {
        (marker["campaign"].is_null() && super::local_teams::campaign(0).is_none()).then_some(base)
    }
}
pub(super) fn level(index: usize) -> u32 {
    super::local_teams::get(index)
        .map_or_else(|| ROUTE[index % ROUTE.len()].level, |team| team.level)
}

pub(super) fn register(classes: &mut std::collections::HashMap<String, Value>) {
    // The wanderer's marker names its team; the envoy never battles.
    let looks = classes.get("cobblemon:standard").map(|c| c["variations"].clone()).unwrap_or(Value::Null);
    for (class, name, kind) in [(ROAMING, "Trainer", "league"), (ENVOY, "cobblemon.league.envoy", "league_association")] {
        let mut c = json!({
            "resourceIdentifier": "cobblemon:standard", "names": [name], "interaction": {"type":kind}, "skill": 3,
            "canDespawn":false, "autoHealParty":true, "hideName":false, "hitbox":{"width":0.6, "height":1.8, "eyeHeight":1.62}, "modelScale":0.9375
        });
        if class == ROAMING {
            c["party"] = json!({"type":"simple", "pokemon":["pidgey"]});
        }
        if !looks.is_null() {
            c["variations"] = looks.clone();
        }
        classes.insert(class.into(), c);
    }
    // Keep saved trainer identities readable even when the world option is later disabled.
    for (index, trainer) in ROUTE.iter().enumerate() {
        classes.insert(
            trainer.class.into(),
            json!({
                "resourceIdentifier": "cobblemon:standard",
                "names": [trainer.name],
                "party": {"type":"simple", "pokemon":trainer.team},
                "interaction": {"type":"league"},
                "skill": (index + 1).min(5),
                "canDespawn":false,
                "autoHealParty":true,
                "hideName":false,
                "hitbox":{"width":0.6, "height":1.8, "eyeHeight":1.62},
                "modelScale":0.9375
            }),
        );
    }
}

fn progress(data: &Compound) -> Option<usize> {
    let routes = super::local_teams::routes();
    if routes.is_empty() {
        return read_progress(data, KEY, ROUTE.len());
    }
    let slot = selected(data, &routes);
    let route = &routes[slot];
    read_progress(data, &campaign_key(&route.id), route.len).map(|n| slot * STRIDE + n)
}
fn read_progress(data: &Compound, key: &str, len: usize) -> Option<usize> {
    match data.get(&key.into()) {
        None => Some(0),
        Some(Tag::Int(n)) if (0..=len as i32).contains(n) => Some(*n as usize),
        _ => None, // Don't overwrite unknown versions or damaged saves.
    }
}

fn format_for(index: usize) -> &'static str {
    if let Some(team) = super::local_teams::get(index) {
        return team.format;
    }
    match ROUTE[index % ROUTE.len()].class {
        "cobblemon:league_nilo" | "cobblemon:league_luz" | "cobblemon:league_neve" => "doubles",
        _ => "singles",
    }
}

fn report(next: usize) -> Text {
    if next >= end(next) {
        return tr("finished", vec![]);
    }
    let count = super::local_teams::get(next)
        .map_or_else(|| ROUTE[next % ROUTE.len()].team.len(), |t| t.members.len());
    tr(
        "progress",
        vec![
            Text::literal((next % STRIDE).to_string()),
            Text::literal((end(next) - base(next)).to_string()),
            Text::literal(name(next)),
            Text::literal(level(next).to_string()),
            tr(format_for(next), vec![]),
            Text::literal(count.to_string()),
        ],
    )
}

pub(super) fn status(host: &dyn ServerHost, player: u128) -> Text {
    if !api::enabled() {
        return tr("disabled", vec![]);
    }
    let next = host
        .player(player)
        .and_then(|p| p.persistent_data(host))
        .and_then(|c| progress(&c));
    let Some(next) = next else {
        return tr("save_error", vec![]);
    };
    let mut info = report(next);
    if let Some(cap) = cap_of(player) {
        info = info.append(Text::literal(" ")).append(tr("level_cap", vec![Text::literal(cap.to_string())]));
    }
    if let Some((dim, pos)) = location(host, player) {
        if let Some((_, _, _, target, _)) = trainers(host)
            .into_iter()
            .filter(|(_, i, d, at, _)| *i == next && *d == dim && distance(pos, *at) <= 64.0)
            .min_by(|a, b| distance(pos, a.3).total_cmp(&distance(pos, b.3)))
        {
            let [x, y, z] = target.map(|p| p.floor() as i32);
            info = info.append(Text::literal(format!(" XYZ {x} {y} {z}.")));
        }
    }
    info
}

#[derive(Debug, PartialEq)]
enum Match {
    Locked,
    First,
    Practice,
}

fn mode(next: usize, opponent: usize) -> Match {
    match opponent.cmp(&next) {
        std::cmp::Ordering::Greater => Match::Locked,
        std::cmp::Ordering::Equal => Match::First,
        std::cmp::Ordering::Less => Match::Practice,
    }
}

/// Why this party can't battle now, as the trainer's own line.
fn unfit(host: &mut dyn ServerHost, player: u128) -> Option<&'static str> {
    let team = api::load(host, player);
    if !team.iter().any(|m| m.hp > 0) {
        return Some("missing_pokemon");
    }
    let cap = cap_of(player)?;
    team.iter().any(|m| m.level > cap).then_some("over_level_cap")
}

pub(super) fn challenge(host: &mut dyn ServerHost, player: u128, npc: u32) {
    use super::{speech::say, world};
    let Some(p) = host.player(player) else { return };
    if !api::enabled() {
        let _ = p.tell(host, tr("disabled", vec![]));
        return;
    }
    if api::npc_in_battle(npc) {
        say(host, npc, player, "trainer_busy");
        return;
    }
    if api::in_battle(player) {
        say(host, npc, player, "player_busy");
        return;
    }
    let Some(data) = p.persistent_data(&*host).filter(|d| progress(d).is_some()) else {
        let _ = p.tell(host, tr("save_error", vec![]));
        return;
    };
    refresh(player, &data);
    let who = api::identity(host, npc);
    if let Some(r) = who.as_ref().and_then(|(_, m)| super::roaming::get(m.as_ref()?["roaming"].as_str()?)) {
        let record = super::roaming::Record::read(&data);
        if !r.required.iter().all(|any| any.iter().any(|k| record.defeats(k) > 0)) {
            say(host, npc, player, "missing_required");
            return;
        }
        if world::resting(player, &r.key) {
            say(host, npc, player, "on_cooldown");
            return;
        }
        if let Some(why) = unfit(host, player) {
            say(host, npc, player, why);
            return;
        }
        let practice = !record.allows(&r);
        if practice {
            let _ = p.tell(host, tr("practice", vec![]));
        }
        say(host, npc, player, "start");
        api::start(host, player, npc, r.format, practice);
        return;
    }
    let Some(index) = who.and_then(|(class, marker)| index_of(&class, marker.as_ref())) else {
        let _ = p.tell(host, tr("other", vec![]));
        return;
    };
    let next = progress(&data).unwrap_or(0);
    if base(next) != base(index) {
        let _ = p.tell(host, tr("select_first", vec![]));
        return;
    }
    let practice = match mode(next, index) {
        // Freeroam leaves the journey where it stopped.
        _ if freeroam(&data) => true,
        Match::Locked => {
            say(host, npc, player, "missing_required");
            let _ = p.tell(host, report(next));
            return;
        }
        Match::First => false,
        Match::Practice => true,
    };
    if world::resting(player, &rest_key(index)) {
        say(host, npc, player, "on_cooldown");
        return;
    }
    if let Some(why) = unfit(host, player) {
        say(host, npc, player, why);
        return;
    }
    if let Some(cap) = super::local_teams::get(index).and_then(|t| t.max_level) {
        if api::load(host, player).iter().any(|m| m.level > cap) {
            let _ = p.tell(host, tr("cap", vec![Text::literal(cap.to_string())]));
            return;
        }
    }
    if practice {
        let _ = p.tell(host, tr("practice", vec![]));
    }
    say(host, npc, player, "start");
    api::start(host, player, npc, format_for(index), practice);
}

fn advance(data: &mut Compound, opponent: usize) -> bool {
    if opponent >= end(opponent) || progress(data) != Some(opponent) {
        return false;
    }
    data.insert(
        key(opponent).as_str().into(),
        Tag::Int((opponent % STRIDE + 1) as i32),
    );
    true
}

// RCT TrainerPlayerData.calculateLuck, LUCK_DELTA = 8. The original weights
// completed series by difficulty. A local route has only one completion flag.
fn luck(data: &Compound, routes: &[Route]) -> f64 {
    let mut points = usize::from(read_progress(data, KEY, ROUTE.len()) == Some(ROUTE.len()));
    if let Some(Tag::Int(extra @ 1..)) = data.get(&LUCK_KEY.into()) {
        points += *extra as usize;
    }
    for r in routes {
        if read_progress(data, &campaign_key(&r.id), r.len) == Some(r.len) {
            points += match r.id.as_str() {
                "bdsp" => 5,
                "radicalred" => 9,
                "unbound" => 8,
                _ => 1,
            };
        }
    }
    (1..=points).fold(0.0, |l, i| l + (1.0 - l) / (8 * i) as f64)
}

fn bonus_ball(chance: f64, final_win: bool, roll: u32) -> Option<&'static str> {
    if (roll as f64) < chance * 1_000_000.0 {
        Some("cobblemon:ultra_ball")
    } else if final_win {
        Some("cobblemon:great_ball")
    } else {
        None
    }
}

pub(super) fn association(host: &mut dyn ServerHost, player: u128, action: &str) -> Text {
    if !api::enabled() {
        return tr("disabled", vec![]);
    }
    let Some(p) = host.player(player) else {
        return tr("save_error", vec![]);
    };
    let Some(data) = p.persistent_data(host) else {
        return tr("save_error", vec![]);
    };
    if action != "buy" {
        let percent = format!("{:.2}%", 100.0 * luck(&data, &super::local_teams::routes()));
        return tr("association", vec![Text::literal(percent)])
            .append(Text::literal("\n"))
            .append(select_journey(host, player, ""));
    }
    if api::in_battle(player) || api::player_in_dialogue(player) {
        return tr("interaction", vec![]);
    }
    // Exchange one slot atomically. Never take payment before delivery, even
    // with a full inventory. Avoid consuming named or otherwise custom stacks.
    let stack = |id: &str| {
        mod_api::Identifier::parse(id)
            .ok()
            .and_then(|i| host.item_key(&i))
            .and_then(|k| mod_api::ItemStack::new(k, 1))
    };
    let (Some(price), Some(card)) = (
        stack("minecraft:emerald"),
        stack("cobblemon_league:league_card"),
    ) else {
        return tr("reward_error", vec![]);
    };
    let slot = p
        .inventory_slots(host)
        .unwrap_or_default()
        .into_iter()
        .find(|(_, s)| s.count() == 1 && s.is_stackable_with(&price));
    let Some((i, _)) = slot else {
        return tr("price", vec![]);
    };
    if p.set_inventory_slot(host, i, Some(card)).is_err() {
        return tr("reward_error", vec![]);
    }
    tr(
        "reward",
        vec![
            Text::literal("1"),
            api::item_name(host, "cobblemon_league:league_card"),
        ],
    )
}

#[test]
fn association_luck_uses_completed_series_once_and_excludes_corrupt_saves() {
    let routes = [Route {
        id: "bdsp".into(),
        len: 2,
        requires: vec![],
    }];
    let mut data = Compound::new();
    for value in [-1, 0, 1, 3] {
        data.insert(campaign_key("bdsp").as_str().into(), Tag::Int(value));
        assert_eq!(luck(&data, &routes), 0.0);
    }
    data.insert(KEY.into(), Tag::Int(ROUTE.len() as i32));
    assert_eq!(luck(&data, &routes), 0.125);
    data.insert(campaign_key("bdsp").as_str().into(), Tag::Int(2));
    assert!((luck(&data, &routes) - 0.27294230461120605).abs() < 1e-10);
    assert_eq!(luck(&Compound::new(), &routes), 0.0);
}

#[test]
fn association_loot_roll_preserves_completion_prize() {
    assert_eq!(bonus_ball(0.0, false, 0), None);
    assert_eq!(
        bonus_ball(0.125, false, 124999),
        Some("cobblemon:ultra_ball")
    );
    assert_eq!(bonus_ball(0.125, false, 125000), None);
    assert_eq!(
        bonus_ball(0.125, true, 125000),
        Some("cobblemon:great_ball")
    );
}

fn record_win(
    mut data: Compound,
    index: usize,
    save: impl FnOnce(Compound) -> bool,
) -> Option<f64> {
    if !advance(&mut data, index) {
        return None;
    }
    let chance = luck(&data, &super::local_teams::routes());
    save(data).then_some(chance)
}

#[test]
fn no_league_loot_on_failed_save_or_repeated_victory() {
    let mut saved = Compound::new();
    assert_eq!(record_win(saved.clone(), 0, |_| false), None);
    assert_eq!(
        record_win(saved.clone(), 0, |updated| {
            saved = updated;
            true
        }),
        Some(0.0)
    );
    assert_eq!(record_win(saved, 0, |_| panic!("duplicate save")), None);
}

#[test]
fn doubles_share_medicine_stock_and_skip_fainted_targets() {
    let mut a = api::npc_pokemon("oddish level=18", 18).unwrap();
    let mut b = api::npc_pokemon("pidgey level=18", 18).unwrap();
    a.hp = 1;
    b.hp = 1;
    let active = vec![a.uuid.clone(), b.uuid.clone()];
    let mut team = vec![a, b];
    let mut stock = Some(("cobblemon:potion".to_string(), 2));
    let turn = "move 1, move 2";
    let first = use_medicine(&mut stock, &active, &team, turn.into());
    assert!(first.starts_with("useitem ") && first.ends_with(", move 2"));
    assert_eq!(stock.as_ref().unwrap().1, 1);
    team[0].hp = 0;
    assert!(use_medicine(&mut stock, &active, &team, turn.into()).starts_with("move 1, useitem "));
    assert_eq!(stock.unwrap().1, 0);
}

/// Called only after a decisive win, never on an abort, draw, defeat or practice match.
pub(super) fn victory(host: &mut dyn ServerHost, player: u128, npc: u32) {
    let who = api::identity(host, npc);
    if let Some(r) = who.as_ref().and_then(|(_, m)| super::roaming::get(m.as_ref()?["roaming"].as_str()?)) {
        return super::prizes::roamer_beaten(host, player, npc, &r);
    }
    let Some(index) = who.and_then(|(class, marker)| index_of(&class, marker.as_ref())) else {
        return;
    };
    super::speech::say(host, npc, player, "beaten");
    super::world::rest(player, rest_key(index), 240);
    let Some(p) = host.player(player) else { return };
    let saved = p.persistent_data(host).and_then(|data| {
        record_win(data, index, |updated| {
            p.set_persistent_data(host, updated).is_ok()
        })
    });
    let msg = if let Some(chance) = saved {
        if let Some(data) = p.persistent_data(host) {
            refresh(player, &data);
        }
        super::prizes::stage_beaten(host, player, index - base(index) + 1, end(index) - base(index));
        let mut message = report(index + 1);
        for line in super::loot::give(host, player, index % super::roaming::KINDS.len(), level(index), chance, None) {
            message = message.append(Text::literal(" ")).append(line);
        }
        let bonus = bonus_ball(chance, index + 1 == end(index), api::rand(1_000_000))
            .map(|id| (id.to_string(), 1));
        let reward = super::local_teams::get(index).and_then(|team| team.reward);
        for (item, count) in reward.into_iter().chain(bonus) {
            let stack = mod_api::Identifier::parse(&item)
                .ok()
                .and_then(|id| host.item_key(&id))
                .and_then(|id| mod_api::ItemStack::new(id, count));
            if stack.is_some_and(|stack| p.give_stack(host, stack).is_ok()) {
                message = message.append(Text::literal(" ")).append(tr(
                    "reward",
                    vec![
                        Text::literal(count.to_string()),
                        api::item_name(host, &item),
                    ],
                ));
            } else {
                eprintln!(
                    "[cobblemon] Undelivered league reward {} {player:032x} stage {index}: {count} {item}",
                    key(index)
                );
                message = message
                    .append(Text::literal(" "))
                    .append(tr("reward_error", vec![]));
            }
        }
        message
    } else {
        tr("save_error", vec![])
    };
    let _ = p.tell(host, msg);
}

/// Called when the player's whole team fell, in practice too.
pub(super) fn defeat(host: &mut dyn ServerHost, player: u128, npc: u32) {
    let who = api::identity(host, npc);
    let roamer = who.as_ref().and_then(|(_, m)| super::roaming::get(m.as_ref()?["roaming"].as_str()?));
    let index = who.and_then(|(class, marker)| index_of(&class, marker.as_ref()));
    if roamer.is_none() && index.is_none() {
        return;
    }
    super::speech::say(host, npc, player, "won");
    if let Some(r) = roamer {
        super::world::rest(player, r.key.clone(), r.cooldown);
        let Some(p) = host.player(player) else { return };
        let Some(mut data) = p.persistent_data(&*host) else { return };
        let mut record = super::roaming::Record::read(&data);
        // Practice against someone already beaten doesn't count.
        if record.allows(&r) {
            record.add(&r.key, false);
            record.write(&mut data);
            if p.set_persistent_data(host, data).is_err() {
                let _ = p.tell(host, tr("save_error", vec![]));
            }
        }
    } else if let Some(i) = index {
        super::world::rest(player, rest_key(i), 240);
    }
}

pub(super) type Position = [f64; 3];
pub(super) type Encounter = (u32, usize, String, Position, bool);

pub(super) fn distance(a: Position, b: Position) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

pub(super) fn location(host: &dyn ServerHost, player: u128) -> Option<(String, Position)> {
    let p = host.player(player)?;
    Some((
        p.level(host)?.dimension().id(host)?.to_string(),
        p.entity().position(host)?,
    ))
}

// Read the NPC cache without calling the engine while holding its lock. The interaction
// marker persists across chunk reloads. Operator-placed trainers have no marker.
pub(super) fn trainers(host: &dyn ServerHost) -> Vec<Encounter> {
    api::identities()
        .into_iter()
        .filter_map(|(id, class, marker)| {
            let index =
                index_of(&class, marker.as_ref()).or_else(|| stage(&class).map(|_| usize::MAX))?;
            Some((id, index, marker.is_some_and(|v| v["visitor"] == true)))
        })
        .filter_map(|(id, i, visitor)| {
            if !api::is_npc(host, id) {
                return None;
            }
            let e = host.entity(id)?;
            Some((
                id,
                i,
                e.level(host)?.dimension().id(host)?.to_string(),
                e.position(host)?,
                visitor,
            ))
        })
        .collect()
}

/// Places a league trainer and tells the player where.
pub(super) fn put(host: &mut dyn ServerHost, player: u128, level: mod_api::LevelRef, dim: &str, at: Position, index: usize) -> Option<Encounter> {
    let trainer = &ROUTE[index % ROUTE.len()];
    let e = level.spawn_mob(host, api::KIND, at, mod_api::SpawnReason::MobSummoned)?;
    let mut marker = json!({"type":"league","visitor":true});
    if let Some((campaign, _)) = super::local_teams::campaign(index) {
        marker["stage"] = json!(index % STRIDE);
        marker["campaign"] = json!(campaign);
    }
    let label = super::local_teams::campaign(index).map(|_| name(index));
    api::initialize(host, e.id(), trainer.class, self::level(index), marker, label);
    if let Some(p) = host.player(player) {
        let place = at.map(|v| (v.floor() as i32).to_string()).join(" ");
        let _ = p.tell(host, tr("spawn", vec![Text::literal(name(index)), Text::literal(self::level(index).to_string()), Text::literal(place)]));
    }
    Some((e.id(), index, dim.to_string(), at, true))
}

fn follow_target(
    candidates: &[(String, Position, usize)],
    dim: &str,
    at: Position,
    index: usize,
) -> Option<Position> {
    let (_, target, _) = candidates
        .iter()
        .filter(|(d, pos, i)| *i == index && d == dim && distance(*pos, at) <= 12.)
        .min_by(|a, b| distance(a.1, at).total_cmp(&distance(b.1, at)))?;
    (distance(*target, at) > 2.5).then_some(*target)
}
pub(super) fn approach(host: &mut dyn ServerHost) {
    let targets = host
        .players()
        .server_players()
        .into_iter()
        .filter_map(|p| {
            if p.is_spectator(host)? || !p.entity().is_alive(host)? || api::in_battle(p.uuid()) {
                return None;
            }
            let hand = host
                .living(p.entity())?
                .hand_item(host, mod_api::Hand::Main)?;
            if hand.item().id(host) != "cobblemon_league:league_card" {
                return None;
            }
            let (dim, pos) = location(host, p.uuid())?;
            Some((dim, pos, progress(&p.persistent_data(host)?)?))
        })
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return;
    }
    for (id, index, dim, pos, visitor) in trainers(host) {
        if !visitor || index >= end(index) || api::npc_in_battle(id) || api::npc_in_dialogue(id) {
            continue;
        }
        let Some(to) = follow_target(&targets, &dim, pos, index) else {
            continue;
        };
        let Some(m) = host.entity(id).and_then(|e| host.mob(e)) else {
            continue;
        };
        let d = distance(pos, to);
        let step = (d - 2.).min(3.) / d;
        let _ = m.move_to(
            host,
            [
                pos[0] + (to[0] - pos[0]) * step,
                to[1],
                pos[2] + (to[2] - pos[2]) * step,
            ],
            0.35,
        );
    }
}
#[test]
fn league_card_tempts_only_the_next_nearby_visitor() {
    let candidates = vec![("a".into(), [8., 0., 0.], 2), ("a".into(), [4., 0., 0.], 2)];
    assert_eq!(
        follow_target(&candidates, "a", [0.; 3], 2),
        Some([4., 0., 0.])
    );
    for (dim, x, index) in [("a", 0., 1), ("b", 0., 2), ("a", 22., 2), ("a", 4., 2)] {
        assert!(follow_target(&candidates, dim, [x, 0., 0.], index).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn league_route_is_ordered_and_idempotent() {
        let mut data = Compound::new();
        assert_eq!(progress(&data), Some(0));
        assert_eq!(mode(0, 1), Match::Locked);
        assert!(!advance(&mut data, 1));
        for index in 0..ROUTE.len() {
            assert_eq!(mode(progress(&data).unwrap(), index), Match::First);
            assert!(advance(&mut data, index));
            assert_eq!(mode(progress(&data).unwrap(), index), Match::Practice);
            assert!(!advance(&mut data, index));
        }
        assert_eq!(progress(&data), Some(ROUTE.len()));
        assert!(!advance(&mut data, ROUTE.len()));
        assert_eq!(progress(&Compound::new()), Some(0));
        data.insert(KEY.into(), Tag::Int(-1));
        assert!(!advance(&mut data, 0));
        assert_eq!(progress(&data), None);
    }

    #[test]
    fn level_cap_follows_the_next_trainer_and_freeroam() {
        let mut data = Compound::new();
        assert_eq!(cap(&data, 15, 0), 15);
        data.insert(KEY.into(), Tag::Int(3));
        assert_eq!((cap(&data, 15, 0), cap(&data, 15, 5), cap(&data, 60, 0)), (32, 37, 60));
        assert_eq!(wanted(&data), Some(3));
        assert!(!choosing(&data) && !any_finished(&data, &[]));
        data.insert(FREEROAM_KEY.into(), Tag::Int(1));
        assert_eq!((cap(&data, 15, 0), wanted(&data), series(&data)), (100, None, "freeroam".into()));
        assert_eq!(journeys(&data)[0].0, "league");
        data.insert(CAP_KEY.into(), Tag::Int(44));
        assert_eq!(cap(&data, 15, 0), 44);
        data.remove(&CAP_KEY.into());
        data.remove(&FREEROAM_KEY.into());
        assert!(set_progress(&mut data, ROUTE.len()) && !set_progress(&mut data, ROUTE.len() + 1));
        assert_eq!((cap(&data, 15, 0), wanted(&data)), (100, None));
        assert!(choosing(&data) && any_finished(&data, &[]));
        assert_eq!(journeys(&data), vec![("freeroam".to_string(), "» freeroam".to_string())]);
    }

    #[test]
    fn league_old_save_unlocked_next_stage_and_doubles_require_two_members() {
        let mut data = Compound::new();
        data.insert(KEY.into(), Tag::Int(3));
        assert_eq!(progress(&data), stage("cobblemon:league_olivia"));
        assert_eq!(format_for(6), "doubles");
        assert_eq!(format_for(0), "singles");
        for (i, t) in ROUTE.iter().enumerate() {
            assert!((2..=6).contains(&t.team.len()));
            if i > 0 {
                assert!(t.level > ROUTE[i - 1].level);
            }
        }
    }

    #[test]
    fn league_parties_are_battle_ready() {
        assert_eq!(stage("cobblemon:standard"), None);
        let mut classes = std::collections::HashMap::new();
        register(&mut classes);
        for (i, t) in ROUTE.iter().enumerate() {
            assert_eq!(stage(t.class), Some(i));
            let class = &classes[t.class];
            let party = api::provide_party(&class["party"], t.level, &mut api::KRandom::Default);
            assert_eq!(party.len(), t.team.len());
            for (p, species) in party.iter().zip(t.team) {
                assert_eq!(p.species, *species);
                assert!(p.level == t.level && p.hp > 0 && !p.moves.is_empty());
            }
        }
    }
}

/// Spend one move action on an injured active member. Never replace a switch or a pass.
pub(super) fn use_medicine(
    stock: &mut Option<(String, u32)>,
    active: &[String],
    party: &[api::Pokemon],
    choice: String,
) -> String {
    let Some((id, count)) = stock else {
        return choice;
    };
    if *count == 0 {
        return choice;
    }
    let mut actions = choice.split(", ").map(str::to_string).collect::<Vec<_>>();
    for (action, uuid) in actions.iter_mut().zip(active) {
        if !action.starts_with("move ") {
            continue;
        }
        let Some(mon) = party
            .iter()
            .find(|m| m.uuid == *uuid && m.hp > 0 && m.hp * 3 <= m.max_hp())
        else {
            continue;
        };
        let Some(input) = api::battle_input(id, mon, None) else {
            continue;
        };
        *action = format!("useitem {uuid} item.{} {input}", id.replace(':', "."));
        *count -= 1;
        return actions.join(", ");
    }
    choice
}

#[test]
fn medicine_spends_only_move_actions_and_respects_stock() {
    let mut mon = api::npc_pokemon("oddish level=18", 18).unwrap();
    mon.hp = 1;
    let active = vec![String::new(), mon.uuid.clone()];
    let team = vec![mon];
    let mut stock = Some(("cobblemon:potion".to_string(), 1));
    assert_eq!(
        use_medicine(&mut stock, &active, &team, "pass, switch 3".into()),
        "pass, switch 3"
    );
    assert!(
        use_medicine(&mut stock, &active, &team, "move 2 +1, move 3 +1".into())
            .starts_with("move 2 +1, useitem ")
    );
    assert_eq!(
        use_medicine(&mut stock, &active, &team, "pass, move 3".into()),
        "pass, move 3"
    );
}

pub(super) fn open_card(host: &mut dyn ServerHost, player: u128) -> Option<Text> {
    if !api::enabled() {
        return Some(tr("disabled", vec![]));
    }
    if api::player_in_dialogue(player) || api::in_battle(player) {
        return Some(tr("interaction", vec![]));
    }
    let Some(p) = host.player(player) else {
        return Some(tr("save_error", vec![]));
    };
    let Some(next) = p.persistent_data(host).and_then(|d| progress(&d)) else {
        return Some(tr("save_error", vec![]));
    };
    let total = end(next);
    let mut card = json!({"leagueCard":true,"id":"league_card","init":true,
 "title":super::local_teams::campaign(next).map(|(id,_)|id),
 "done":next%STRIDE,"total":total-base(next)});
    let data = p.persistent_data(host).unwrap_or_default();
    let record = super::roaming::Record::read(&data);
    card["journey"] = json!(series(&data));
    card["builtIn"] = json!(super::roaming::extras().is_none_or(|e| e.built_in));
    card["levelCap"] = json!(cap_of(player));
    card["luck"] = json!(luck_of(&data));
    card["beaten"] = record.keys().into_iter().map(|(k, n)| match k.parse::<usize>() {
        Ok(i) => json!([i, n]),
        Err(_) => super::roaming::get(k).map_or(Value::Null, |r| json!([r.name, n, r.level, r.kind])),
    }).filter(|v| !v.is_null()).collect();
    // A window of the journey around the next trainer; those ahead stay unnamed.
    let local = next - base(next);
    let first = local.saturating_sub(48);
    card["pathStart"] = json!(first);
    card["path"] = (first..(first + 96).min(total - base(next))).map(|i| {
        let index = base(next) + i;
        json!([if i < local { name(index) } else { String::new() }, level(index)])
    }).collect();
    if next > base(next) {
        card["last"] = json!(name(next - 1));
    }
    if next < total {
        let stage = &ROUTE[next % ROUTE.len()];
        let team = super::local_teams::get(next);
        let members = team.as_ref().map_or_else(
            || stage.team.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            |t| {
                t.members
                    .iter()
                    .filter_map(|s| s.split_ascii_whitespace().next().map(str::to_string))
                    .collect()
            },
        );
        card["members"] = json!(members);
        card["opponent"] = json!(name(next));
        card["format"] = json!(format_for(next));
        card["level"] = json!(level(next));
        if let Some(t) = team {
            card["cap"] = json!(t.max_level);
            card["items"] = json!(t.max_items);
            card["reward"] = json!(t.reward);
        }
    }
    if freeroam(&data) {
        card.as_object_mut().map(|c| c.remove("opponent"));
    }
    // Share only nearby loaded trainers from this campaign and dimension.
    if let Some((dim, pos)) = location(host, player) {
        let mut nearby = trainers(host)
            .into_iter()
            .filter(|(_, i, d, at, _)| {
                base(*i) == base(next) && *i < total && *d == dim && distance(pos, *at) <= 64.
            })
            .collect::<Vec<_>>();
        nearby.sort_by(|a, b| distance(pos, a.3).total_cmp(&distance(pos, b.3)));
        if let Some((_, _, _, at, _)) = nearby.iter().find(|(_, i, _, _, _)| *i == next) {
            let [x, y, z] = at.map(|n| n.floor() as i32);
            card["xyz"] = json!(format!("XYZ  {x}   {y}   {z}"));
        }
        card["markers"]=Value::Array(nearby.into_iter().take(64).map(|(_,i,_,at,_)|
            json!({"stage":i%STRIDE,"label":name(i),"dx":at[0]-pos[0],"dz":at[2]-pos[2],"xyz":at.map(|v|v.floor() as i32)})).chain(super::world::markers(host, &dim, pos, &record).into_iter().take(64)).collect());
    }
    if p.send_payload(
        host,
        &mod_api::PayloadId(api::OPENED.into()),
        mod_api::PayloadBytes(card.to_string().into_bytes()),
    )
    .is_err()
    {
        return Some(status(host, player));
    }
    None
}

#[test]
fn individual_routes_and_requirements_are_isolated() {
    let routes = vec![
        Route {
            id: "one".into(),
            len: 2,
            requires: vec![],
        },
        Route {
            id: "two".into(),
            len: 4,
            requires: vec![0],
        },
        Route {
            id: "free".into(),
            len: 1,
            requires: vec![],
        },
    ];
    let mut alice = Compound::new();
    let mut bob = Compound::new();
    assert!(choose(&mut alice, &routes, "two").is_err());
    alice.insert(campaign_key("one").as_str().into(), Tag::Int(2));
    assert!(choose(&mut alice, &routes, "two").is_ok());
    assert!(choose(&mut bob, &routes, "free").is_ok());
    assert_eq!(selected(&alice, &routes), 1);
    assert_eq!(selected(&bob, &routes), 2);
    assert!(choose(&mut bob, &routes, "two").is_err());
    assert_eq!(selected(&bob, &routes), 2);
    assert_eq!(read_progress(&alice, &campaign_key("two"), 4), Some(0));
    assert_eq!(read_progress(&alice, &campaign_key("one"), 2), Some(2));
    assert_eq!(read_progress(&bob, &campaign_key("one"), 2), Some(0));
    alice.insert(campaign_key("one").as_str().into(), Tag::Int(-1));
    assert_eq!(selected(&alice, &routes), 0);
    assert_eq!(selected(&bob, &routes[..2]), 0);
}
