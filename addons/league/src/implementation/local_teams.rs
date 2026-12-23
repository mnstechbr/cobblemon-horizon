//! Server-only roster overrides (v1) and independent ordered campaigns (v2).
use super::{Value, api, league};
use api::{Pokemon, npc_pokemon};
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

type Teams = HashMap<usize, Team>;
// Internal indices combine route and local stage. Persist only route IDs and local
// stages. A multiple of 12 keeps the NPC class stable after reordering campaigns.
pub(super) const STRIDE: usize = 3072;
#[derive(Clone)]
pub(super) struct Route {
    pub id: String,
    pub len: usize,
    pub requires: Vec<usize>,
}
struct Roster {
    teams: Teams,
    routes: Vec<Route>,
}
pub(super) fn routes() -> Vec<Route> {
    TEAMS
        .read()
        .unwrap()
        .as_ref()
        .map(|r| r.routes.clone())
        .unwrap_or_default()
}
pub(super) fn campaign(index: usize) -> Option<(String, usize)> {
    let lock = TEAMS.read().ok()?;
    let route = lock.as_ref()?.routes.get(index / STRIDE)?;
    Some((route.id.clone(), route.len))
}
pub(super) fn resolve(id: &str, stage: usize) -> Option<usize> {
    let lock = TEAMS.read().ok()?;
    resolve_in(&lock.as_ref()?.routes, id, stage)
}
fn resolve_in(routes: &[Route], id: &str, stage: usize) -> Option<usize> {
    routes
        .iter()
        .position(|r| r.id == id && stage < r.len)
        .map(|i| i * STRIDE + stage)
}
static TEAMS: RwLock<Option<Roster>> = RwLock::new(None);
const FILE: &str = "cobblemon/league.json";

#[derive(Clone)]
pub(super) struct Team {
    pub format: &'static str,
    pub level: u32,
    pub members: Vec<String>,
    pub name: Option<String>,
    pub skill: Option<i64>,
    pub max_items: Option<u32>,
    pub bag: Option<(String, u32)>,
    pub max_level: Option<u32>,
    pub reward: Option<(String, u32)>,
}

impl Team {
    pub fn build(&self) -> Option<Vec<Pokemon>> {
        self.members
            .iter()
            .map(|s| {
                let mon = npc_pokemon(s, self.level)?;
                (mon.hp > 0 && !mon.moves.is_empty()).then_some(mon)
            })
            .collect()
    }
}

pub(super) fn get(index: usize) -> Option<Team> {
    TEAMS.read().ok()?.as_ref()?.teams.get(&index).cloned()
}

pub(crate) fn load_league(files: &dyn mod_api::ConfigFiles) {
    let Ok(path) = mod_api::ConfigPath::new(FILE) else {
        return;
    };
    let teams = files
        .read(&path)
        .ok()
        .and_then(|bytes| match parse(&bytes) {
            Ok(teams) => Some(teams),
            Err(reason) => {
                eprintln!("[cobblemon] Invalid {FILE}: {reason}. Using built-in teams.");
                None
            }
        });
    *TEAMS.write().unwrap() = teams;
}

fn parse(bytes: &[u8]) -> Result<Roster, &'static str> {
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("file too large");
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "invalid JSON")?;
    if value["version"] == 3 {
        let entries = value["campaigns"]
            .as_array()
            .filter(|v| (1..=32).contains(&v.len()))
            .ok_or("expected 1 to 32 campaigns")?;
        let mut roster = Roster {
            teams: Teams::new(),
            routes: vec![],
        };
        for (slot, entry) in entries.iter().enumerate() {
            let row = serde_json::json!({"version":2,"campaign":entry["campaign"],"stages":entry["stages"]});
            let mut part = parse(&serde_json::to_vec(&row).map_err(|_| "invalid campaign")?)?;
            let mut route = part.routes.pop().ok_or("missing campaign")?;
            if roster.routes.iter().any(|r| r.id == route.id) {
                return Err("duplicate campaign");
            }
            if let Some(reqs) = entry.get("requiredSeries") {
                for req in reqs.as_array().ok_or("expected requiredSeries list")? {
                    let id = req.as_str().ok_or("expected campaign id")?;
                    let previous = roster
                        .routes
                        .iter()
                        .position(|r| r.id == id)
                        .ok_or("prerequisites must refer to preceding campaigns")?;
                    if route.requires.contains(&previous) {
                        return Err("duplicate prerequisite");
                    }
                    route.requires.push(previous);
                }
            }
            roster
                .teams
                .extend(part.teams.into_iter().map(|(k, v)| (slot * STRIDE + k, v)));
            roster.routes.push(route);
        }
        return Ok(roster);
    }
    let mut teams = Teams::new();
    let mut rows = Vec::new();
    let campaign = if value["version"] == 2 {
        let id = value["campaign"]
            .as_str()
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 48
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            })
            .ok_or("invalid campaign id")?;
        let stages = value["stages"]
            .as_array()
            .filter(|v| (1..=2048).contains(&v.len()))
            .ok_or("expected 1 to 2048 stages")?;
        rows.extend(stages.iter().enumerate());
        Some(id.to_string())
    } else if value["version"] == 1 {
        for (class, row) in value["teams"].as_object().ok_or("expected teams object")? {
            rows.push((
                league::stage(&api::res(class)).ok_or("unknown league trainer")?,
                row,
            ));
        }
        None
    } else {
        return Err("expected version 1, 2 or 3");
    };
    for (index, row) in rows {
        let name = if campaign.is_some() {
            Some(
                row["name"]
                    .as_str()
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control)
                    })
                    .ok_or("invalid name")?
                    .to_string(),
            )
        } else {
            None
        };
        let skill = row
            .get("skill")
            .map(|v| {
                v.as_i64()
                    .filter(|n| (0..=5).contains(n))
                    .ok_or("invalid skill")
            })
            .transpose()?;
        let max_items = row
            .get("maxItemUses")
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n <= 64)
                    .map(|n| n as u32)
                    .ok_or("invalid item limit")
            })
            .transpose()?;
        let max_level = row
            .get("maxLevel")
            .map(|v| {
                v.as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .map(|n| n as u32)
                    .ok_or("invalid level cap")
            })
            .transpose()?;
        let bag = if let Some(bag) = row.get("bag") {
            let item = bag["item"].as_str().ok_or("missing medicine")?;
            if !matches!(
                item,
                "cobblemon:potion"
                    | "cobblemon:super_potion"
                    | "cobblemon:hyper_potion"
                    | "cobblemon:remedy"
                    | "cobblemon:fine_remedy"
                    | "cobblemon:superb_remedy"
                    | "cobblemon:full_restore"
            ) {
                return Err("invalid medicine");
            }
            Some((
                item.to_string(),
                bag["quantity"]
                    .as_u64()
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("invalid medicine quantity")? as u32,
            ))
        } else {
            None
        };
        let reward = if let Some(r) = row.get("reward") {
            let item = r["item"]
                .as_str()
                .filter(|s| {
                    s.len() <= 128 && s.contains(':') && mod_api::Identifier::parse(s).is_ok()
                })
                .ok_or("invalid item id")?;
            let count = r["count"]
                .as_u64()
                .filter(|n| (1..=64).contains(n))
                .ok_or("invalid reward quantity")?;
            Some((item.to_string(), count as u32))
        } else {
            None
        };
        let format = match row["format"].as_str() {
            Some("singles") => "singles",
            Some("doubles") => "doubles",
            _ => return Err("invalid battle format"),
        };
        let members = row["members"].as_array().ok_or("missing team")?;
        if !(1..=6).contains(&members.len()) || format == "doubles" && members.len() < 2 {
            return Err("wrong party size");
        }
        let mut team = Team {
            format,
            name,
            skill,
            reward,
            max_items,
            max_level,
            bag,
            level: 1,
            members: Vec::new(),
        };
        for member in members {
            let props = member.as_str().ok_or("expected a member string")?;
            team.level = team
                .level
                .max(member_level(props).ok_or("invalid member properties")?);
            team.members.push(props.to_owned());
        }
        if teams.insert(index, team).is_some() {
            return Err("duplicate trainer");
        }
    }
    let routes = campaign
        .into_iter()
        .map(|id| Route {
            id,
            len: teams.len(),
            requires: vec![],
        })
        .collect();
    Ok(Roster { teams, routes })
}

// Accept only the limited property vocabulary emitted by the offline converter.
pub(super) fn member_level(line: &str) -> Option<u32> {
    if line.len() > 1024 {
        return None;
    }
    let mut words = line.split_ascii_whitespace();
    let species = words.next()?;
    if !api::implemented(species) {
        return None;
    }
    let mut level = None;
    let mut seen = HashSet::new();
    let mut evs = 0;
    for pair in words {
        let (key, val) = pair.split_once('=')?;
        if val.is_empty()
            || !(key == "held_item" && val == "minecraft:gold_nugget")
                && !val.bytes().all(|c| {
                    c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || b"_-".contains(&c)
                        || (key == "moves" && c == b',')
                })
        {
            return None;
        }
        if key != "aspect" && !seen.insert(key) {
            return None;
        }
        match key {
            "level" => level = Some(val.parse::<u32>().ok().filter(|n| (1..=100).contains(n))?),
            "moves" => {
                if val.split(',').count() > 4
                    || val.split(',').any(|id| api::move_data(id).is_none())
                {
                    return None;
                }
            }
            "gender" if matches!(val, "male" | "female" | "genderless") => (),
            "nature" if api::nature(val) => (),
            "held_item" | "ability" | "aspect" => (),
            _ => {
                let (stat, kind) = key.rsplit_once('_')?;
                if !matches!(
                    stat,
                    "hp" | "attack" | "defence" | "special_attack" | "special_defence" | "speed"
                ) {
                    return None;
                }
                let n = val.parse::<u32>().ok()?;
                match kind {
                    "iv" if n <= 31 => (),
                    "ev" if n <= 252 => evs += n,
                    _ => return None,
                }
            }
        }
    }
    if evs > 510 {
        return None;
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_roster_reaches_the_npc_party_builder() {
        let file = json!({"version":1,"teams":{"league_iris":{"format":"doubles","members":[
            "pidgey level=8 gender=female special_defence_iv=31 speed_ev=252 nature=jolly ability=keeneye moves=tackle",
            "oddish level=11"
        ]}}});
        let teams = parse(&serde_json::to_vec(&file).unwrap()).unwrap();
        assert_eq!(teams.teams.len(), 1);
        let t = &teams.teams[&0];
        assert_eq!((t.level, t.format), (11, "doubles"));
        let party = t.build().unwrap();
        assert_eq!(party.len(), 2);
        assert_eq!(party[0].level, 8);
        assert_eq!(party[0].moves[0].id, "tackle");
        assert_eq!(party[0].ivs[4], 31);
        assert_eq!(party[0].evs[5], 252);
        assert_eq!(party[0].gender, "F");
        assert_eq!(party[1].species, "oddish");
    }

    #[test]
    fn simulator_abilities_and_vanilla_rewards_keep_their_identifiers() {
        for id in ["grimneigh", "soulheart"] {
            let spec = format!("pidgey level=8 ability={id} held_item=minecraft:gold_nugget");
            assert_eq!(member_level(&spec), Some(8));
            let mon = npc_pokemon(&spec, 8).unwrap();
            assert_eq!(mon.ability, id);
            assert_eq!(mon.held_item, "minecraft:gold_nugget");
        }
        assert_eq!(member_level("pidgey level=8 held_item=other:missing"), None);
    }
    #[test]
    fn invalid_rosters_never_apply_partially() {
        for member in [
            "pidgey level=101",
            "missing level=1",
            "pidgey level=5 level=6",
            "pidgey level=6 speed_iv=32",
            "pidgey level=5 moves=missing",
            "pidgey level=5 hp_ev=252 speed_ev=252 attack_ev=7",
            "pidgey level=5 custom_script=x",
        ] {
            assert_eq!(member_level(member), None);
        }
        for (id, format) in [
            ("league_iris", "doubles"),
            ("league_iris", "bad"),
            ("standard", "singles"),
        ] {
            let file =
                json!({"version":1,"teams":{(id):{"format":format,"members":["oddish level=9"]}}});
            assert!(parse(&serde_json::to_vec(&file).unwrap()).is_err());
        }
        assert!(parse(br#"{"version":2,"teams":{}}"#).is_err());
    }

    #[test]
    fn custom_campaign_accepts_long_routes_and_checks_prizes() {
        let entry = json!({"name":"Test","members":["oddish level=8"],"format":"singles","skill":4,"maxItemUses":2,"maxLevel":16,"bag":{"item":"cobblemon:potion","quantity":1},"reward":{"item":"minecraft:emerald","count":3}});
        let mut doc = json!({"version":2,"campaign":"local_1","stages":vec![entry;32]});
        let read = |v: &Value| parse(&serde_json::to_vec(v).unwrap());
        let result = read(&doc).unwrap();
        assert_eq!(result.routes[0].id, "local_1");
        let last = &result.teams[&31];
        assert_eq!(last.skill, Some(4));
        assert_eq!(last.max_items, Some(2));
        assert_eq!(last.max_level, Some(16));
        assert_eq!(last.bag, Some(("cobblemon:potion".into(), 1)));
        assert_eq!(last.reward, Some(("minecraft:emerald".into(), 3)));
        assert_eq!(last.build().unwrap()[0].level, 8);
        for (k, v) in [
            ("skill", json!(6)),
            ("name", json!("")),
            ("reward", json!({"item":"minecraft:emerald","count":65})),
        ] {
            let mut bad = doc.clone();
            bad["stages"][31][k] = v;
            assert!(read(&bad).is_err());
        }
        doc["campaign"] = json!("");
        assert!(read(&doc).is_err());
    }
}

#[test]
fn campaign_collections_require_unique_ids_and_acyclic_dependencies() {
    let row = serde_json::json!({"name":"A","format":"singles","members":["oddish level=8"]});
    let mut doc = serde_json::json!({"version":3,"campaigns":[
        {"campaign":"first","stages":[row]},
        {"campaign":"second","requiredSeries":["first"],"stages":[row,row]}
    ]});
    let parse_doc = |v: &Value| parse(&serde_json::to_vec(v).unwrap());
    let r = parse_doc(&doc).unwrap();
    assert_eq!(r.routes[1].requires, vec![0]);
    assert_eq!(r.teams.len(), 3);
    assert_eq!(resolve_in(&r.routes, "second", 1), Some(STRIDE + 1));
    assert_eq!(resolve_in(&r.routes, "first", 1), None);
    assert_eq!(resolve_in(&r.routes, "second", 2), None);
    doc["campaigns"][1]["campaign"] = serde_json::json!("first");
    assert!(parse_doc(&doc).is_err());
    doc["campaigns"][1]["campaign"] = serde_json::json!("second");
    for id in ["second", "missing"] {
        doc["campaigns"][1]["requiredSeries"] = serde_json::json!([id]);
        assert!(parse_doc(&doc).is_err());
    }
}
