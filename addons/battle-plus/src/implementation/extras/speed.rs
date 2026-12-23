//! Speed of the viewer's Pokémon next to the range an opponent of that species and level can have.
use super::*;

/// Known multipliers: stages, paralysis, tailwind, and an ability or item only once it is known.
fn factor(state: &Value, mon: &Value, ability: &str, item: &str) -> f64 {
    let info = &state["extras"];
    let pos = mon["pnx"].as_str().unwrap_or("");
    let mut f = damage::stage(&info["slots"][pos], "spe");
    let par = mon["status"] == "par";
    if ability == "quickfeet" && !mon["status"].as_str().unwrap_or("").is_empty() {
        f *= 1.5;
    } else if par {
        f *= 0.5;
    }
    let side = u64::from(matches!(pos.get(..2), Some("p2" | "p4")));
    if info["sides"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|s| s[0] == side && s[1] == "tailwind")
    {
        f *= 2.;
    }
    let weather = |ids: &[&str]| ids.iter().any(|id| damage::field(info, id));
    if match ability {
        "swiftswim" => weather(&["raindance"]),
        "chlorophyll" => weather(&["sunnyday"]),
        "sandrush" => weather(&["sandstorm"]),
        "slushrush" => weather(&["snowscape", "hail"]),
        "surgesurfer" => weather(&["electricterrain"]),
        _ => false,
    } {
        f *= 2.;
    }
    match item {
        "choicescarf" => f * 1.5,
        "ironball" | "machobrace" => f * 0.5,
        _ => f,
    }
}

fn id(v: &Value) -> String {
    let raw = v.as_str().unwrap_or("");
    super::super::wild::effect(raw.rsplit(':').next().unwrap_or(raw)).1
}

/// Slowest and fastest an opponent can be, from its species, level and what the battle showed.
fn foe_range(state: &Value, foe: &Value) -> Option<(u32, u32)> {
    let base = damage::base(foe)?.base[5] as f64;
    let level = foe["level"].as_f64()?;
    let slot = &state["extras"]["slots"][foe["pnx"].as_str()?];
    let f = factor(state, foe, &id(&slot["ability"]), &id(&slot["item"]));
    let stat = |iv: f64, ev: f64, nature: f64| {
        let raw = ((2. * base + iv + ev) * level / 100.).floor() + 5.;
        ((raw * nature).floor() * f).floor() as u32
    };
    Some((stat(0., 0., 0.9), stat(31., 63., 1.1)))
}

fn own(state: &Value) -> Vec<u32> {
    let team = state["team"].as_array().map_or(&[][..], Vec::as_slice);
    state["sides"][0]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["flat"] == true && m["hp"].as_f64().unwrap_or(0.) > 0.)
        .filter_map(|m| {
            let row = team.iter().find(|t| {
                t["active"] == true && t["species"] == m["species"] && t["level"] == m["level"] && t["hp"] == m["hp"]
            })?;
            let p = &row["preview"];
            let speed = p["speed"].as_f64()?;
            Some((speed * factor(state, m, &id(&p["ability"]), &id(&p["item"]))).floor() as u32)
        })
        .collect()
}

/// The comparison line and its colour: green when every one of ours is surely faster, red when surely slower.
pub(super) fn row(state: &Value, foe: &Value) -> Option<(Text, &'static str)> {
    if !cobblemon::battle_api::config::get().battleSpeedRange {
        return None;
    }
    let (lo, hi) = foe_range(state, foe)?;
    let mine = own(state);
    let range = Text::literal(format!("{lo}–{hi}"));
    if mine.is_empty() {
        return Some((label("speed", vec![range]), "#FFFFFF"));
    }
    let list = mine.iter().map(u32::to_string).collect::<Vec<_>>().join(" / ");
    let mut t = label("speeds", vec![range, Text::literal(list)]);
    if damage::field(&state["extras"], "trickroom") {
        t = t.append(Text::literal(" · ")).append(Text::translate("cobblemon.move.trickroom", vec![]));
    }
    Some((t, verdict(&mine, lo, hi)))
}

fn verdict(mine: &[u32], lo: u32, hi: u32) -> &'static str {
    if mine.iter().all(|s| *s > hi) {
        "#78F39A"
    } else if mine.iter().all(|s| *s < lo) {
        "#FF787F"
    } else {
        "#FFE696"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Value {
        json!({"extras":{"turn":1,"slots":{}},"team":[{"species":"pidgey","level":50,"hp":40,"active":true,"preview":{"speed":100,"ability":"keeneye","item":""}}],
            "sides":[[{"pnx":"p1a","species":"pidgey","level":50,"hp":40,"flat":true,"aspects":[],"status":""}],
                     [{"pnx":"p2a","species":"pidgey","level":50,"hp":1.0,"aspects":[],"status":""}]]})
    }

    #[test]
    fn range_uses_the_standard_formula() {
        // Pidgey has 56 base speed.
        let s = state();
        assert_eq!(foe_range(&s, &s["sides"][1][0]), Some((54, 118)));
        assert_eq!(own(&s), [100]);
        assert_eq!(verdict(&[119], 54, 118), "#78F39A");
        assert_eq!(verdict(&[53], 54, 118), "#FF787F");
        assert_eq!(verdict(&[53, 119], 54, 118), "#FFE696");
    }

    #[test]
    fn public_events_change_speed() {
        let mut s = state();
        s["sides"][0][0]["status"] = json!("par");
        assert_eq!(own(&s), [50]);
        s["extras"]["slots"]["p1a"] = json!({"stages":{"spe":2}});
        assert_eq!(own(&s), [100]);
        s["extras"]["sides"] = json!([[1, "tailwind", 1, 0]]);
        assert_eq!((own(&s), foe_range(&s, &s["sides"][1][0])), (vec![100], Some((108, 236))));
        s["team"][0]["preview"]["item"] = json!("cobblemon:choice_scarf");
        assert_eq!(own(&s), [150]);
    }
}
