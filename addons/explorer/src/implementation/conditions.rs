//! Spawn conditions in words. Every text is built from the spawn table's own fields.
use mod_api::Text;
use serde_json::Value;

fn tr(key: &str) -> Text {
    Text::translate(format!("cobblemon.explorer.{key}").as_str(), vec![])
}

/// "#cobblemon:is_deep_ocean" as "Deep Ocean".
pub(super) fn pretty(id: &str) -> String {
    let id = id.trim_start_matches('#');
    let path = id.rsplit([':', '/']).next().unwrap_or(id);
    let path = path.strip_prefix("is_").unwrap_or(path);
    path.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().collect::<String>() + chars.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The game's own name when it has one.
fn name(kind: &str, id: &str) -> Text {
    match id.split_once(':') {
        Some(("minecraft", path)) if matches!(kind, "biome" | "block") => {
            Text::translate(format!("{kind}.minecraft.{path}").as_str(), vec![])
        }
        Some(("cobblemon", path)) if kind == "item" => {
            Text::translate(format!("item.cobblemon.{path}").as_str(), vec![])
        }
        _ => Text::literal(pretty(id)),
    }
}

/// A label and its values, two to a line.
fn push(out: &mut Vec<Text>, label: &str, values: Vec<Text>) {
    let mut line = tr(label).append(Text::literal(": "));
    let count = values.len();
    for (i, value) in values.into_iter().enumerate() {
        line = line.append(value);
        if i + 1 < count {
            line = line.append(Text::literal(", "));
            if i % 2 == 1 {
                out.push(std::mem::replace(&mut line, Text::literal("   ")));
            }
        }
    }
    if count > 0 {
        out.push(line);
    }
}

fn range(cond: &Value, lo: &str, hi: &str) -> Vec<Text> {
    let text = match (cond[lo].as_f64(), cond[hi].as_f64()) {
        (Some(a), Some(b)) if a == b => format!("{a}"),
        (Some(a), Some(b)) => format!("{a} – {b}"),
        (Some(a), None) => format!("≥ {a}"),
        (None, Some(b)) => format!("≤ {b}"),
        _ => return vec![],
    };
    vec![Text::literal(text)]
}

fn condition(out: &mut Vec<Text>, cond: &Value) {
    let list = |key: &str, kind: &str| -> Vec<Text> {
        let ids: Vec<&str> = match &cond[key] {
            Value::String(s) => vec![s],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let mut names: Vec<_> = ids.iter().take(8).map(|id| name(kind, id)).collect();
        if ids.len() > 8 {
            names.push(Text::literal(format!("+{}", ids.len() - 8)));
        }
        names
    };
    let flag = |key: &str, yes: &str, no: &str| -> Vec<Text> {
        cond[key]
            .as_bool()
            .map(|on| tr(if on { yes } else { no }))
            .into_iter()
            .collect()
    };
    push(out, "cond.biomes", list("biomes", "biome"));
    push(out, "cond.structures", list("structures", "structure"));
    push(out, "cond.time", match cond["timeRange"].as_str() {
        Some(t @ ("day" | "night" | "dawn" | "dusk")) => vec![tr(&format!("time.{t}"))],
        Some(t) => vec![Text::literal(pretty(t))],
        None => vec![],
    });
    let mut weather = flag("isRaining", "weather.rain", "weather.clear");
    weather.extend(flag("isThundering", "weather.thunder", "weather.calm"));
    push(out, "cond.weather", weather);
    push(out, "cond.moon", cond["moonPhase"].as_array().map_or(vec![], |phases| {
        phases
            .iter()
            .filter_map(Value::as_u64)
            .filter(|p| *p < 8)
            .map(|p| tr(&format!("moon.{p}")))
            .collect()
    }));
    push(out, "cond.light", range(cond, "minLight", "maxLight"));
    push(out, "cond.skylight", range(cond, "minSkyLight", "maxSkyLight"));
    push(out, "cond.sky", flag("canSeeSky", "yes", "no"));
    push(out, "cond.height", range(cond, "minY", "maxY"));
    push(out, "cond.x", range(cond, "minX", "maxX"));
    push(out, "cond.z", range(cond, "minZ", "maxZ"));
    push(out, "cond.on", list("neededBaseBlocks", "block"));
    push(out, "cond.near", list("neededNearbyBlocks", "block"));
    push(out, "cond.fluid", list("fluid", "block"));
    push(out, "cond.slime", flag("isSlimeChunk", "yes", "no"));
    push(out, "cond.snack", flag("isPokeSnack", "yes", "no"));
    push(out, "cond.rod", list("rodType", "item"));
    push(out, "cond.bait", list("bait", "item"));
    push(out, "cond.lure", range(cond, "minLureLevel", "maxLureLevel"));
}

/// The part of a spawn detail the client may see.
pub(super) fn public(detail: &Value, hide_natural: bool) -> Value {
    let strip = |conds: &Value| -> Value {
        let mut conds = conds.clone();
        for cond in conds.as_array_mut().into_iter().flatten() {
            let Some(fields) = cond.as_object_mut() else { continue };
            if hide_natural {
                if let Some(blocks) = fields.get_mut("neededBaseBlocks").and_then(Value::as_array_mut) {
                    blocks.retain(|b| b != "#cobblemon:natural");
                    if blocks.is_empty() {
                        fields.remove("neededBaseBlocks");
                    }
                }
            }
        }
        conds
    };
    serde_json::json!({"p": detail["p"], "l": detail["l"], "w": detail["w"],
        "c": strip(&detail["c"]), "a": strip(&detail["a"])})
}

pub(super) fn lines(details: &[Value]) -> Vec<Text> {
    let mut out = vec![];
    for (i, detail) in details.iter().enumerate() {
        if i > 0 {
            out.push(Text::literal("— — —"));
        }
        let place = detail["p"].as_str().unwrap_or_default();
        push(&mut out, "cond.place", vec![match place {
            "grounded" | "seafloor" | "lavafloor" | "submerged" | "surface" | "fishing" => {
                tr(&format!("place.{place}"))
            }
            _ => Text::literal(pretty(place)),
        }]);
        if let (Some(a), Some(b)) = (detail["l"][0].as_i64(), detail["l"][1].as_i64()) {
            push(&mut out, "level", vec![Text::literal(if a == b { format!("{a}") } else { format!("{a} – {b}") })]);
        }
        if let Some(w) = detail["w"].as_f64() {
            push(&mut out, "cond.weight", vec![Text::literal(format!("{w}"))]);
        }
        for (n, cond) in detail["c"].as_array().into_iter().flatten().enumerate() {
            if n > 0 {
                out.push(tr("cond.or"));
            }
            condition(&mut out, cond);
        }
        let mut never = vec![];
        for cond in detail["a"].as_array().into_iter().flatten() {
            condition(&mut never, cond);
        }
        if !never.is_empty() {
            out.push(tr("cond.never"));
            out.append(&mut never);
        }
    }
    out
}

/// Colour of the little ground drawn under the Pokémon.
pub(super) fn ground(detail: &Value) -> &'static str {
    let lava = detail["p"] == "lavafloor"
        || detail["c"].as_array().is_some_and(|c| c.iter().any(|c| c["fluid"] == "#minecraft:lava"));
    match detail["p"].as_str() {
        _ if lava => "fire",
        Some("submerged" | "surface" | "fishing") => "water",
        Some("seafloor") => "ground",
        _ => "grass",
    }
}

#[test]
fn ids_read_as_names() {
    assert_eq!(pretty("#cobblemon:is_deep_ocean"), "Deep Ocean");
    assert_eq!(pretty("cobblemon:ruins/rooted_arch_ruins"), "Rooted Arch Ruins");
}

#[test]
fn every_condition_of_every_spawn_has_words() {
    let known = [
        "biomes", "structures", "timeRange", "isRaining", "isThundering", "moonPhase", "minLight",
        "maxLight", "minSkyLight", "maxSkyLight", "canSeeSky", "minY", "maxY", "minX", "maxX",
        "minZ", "maxZ", "neededBaseBlocks", "neededNearbyBlocks", "fluid", "isSlimeChunk",
        "isPokeSnack", "rodType", "bait", "minLureLevel", "maxLureLevel",
    ];
    for detail in cobblemon::explorer_api::spawn_details() {
        for side in ["c", "a"] {
            for cond in detail[side].as_array().into_iter().flatten() {
                for key in cond.as_object().unwrap().keys() {
                    assert!(known.contains(&key.as_str()), "{key}");
                }
                let mut out = vec![];
                condition(&mut out, cond);
                assert!(cond.as_object().unwrap().is_empty() || !out.is_empty(), "{cond}");
            }
        }
        assert!(lines(std::slice::from_ref(detail)).len() >= 3);
    }
}

#[test]
fn natural_blocks_can_be_left_out() {
    let detail = serde_json::json!({"p": "grounded", "l": [1, 2], "w": 3, "s": "secret",
        "c": [{"neededBaseBlocks": ["#cobblemon:natural"], "minY": 3}], "a": []});
    assert_eq!(public(&detail, true)["c"], serde_json::json!([{"minY": 3}]));
    assert_eq!(public(&detail, false)["c"], detail["c"]);
    assert!(public(&detail, true).get("s").is_none());
}
