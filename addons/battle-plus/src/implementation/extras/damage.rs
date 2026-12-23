//! One non-critical hit, using a neutral opponent build. Never request hidden opponent stats.
use super::*;
pub(super) fn stage(slot: &Value, k: &str) -> f64 {
    let n = slot["stages"][k].as_i64().unwrap_or(0).clamp(-6, 6) as f64;
    (2. + n.max(0.)) / (2. - n.min(0.))
}
pub(super) fn base(mon: &Value) -> Option<&'static cobblemon::battle_api::party::SpeciesData> {
    let aspects = mon["aspects"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    cobblemon::battle_api::party::form_data(mon["species"].as_str()?, &aspects)
}
fn neutral(stat: u32, level: f64) -> f64 {
    ((2. * stat as f64 + 31.) * level / 100.).floor()
}
fn has_type(slot: &Value, form: &cobblemon::battle_api::party::SpeciesData, ty: &str) -> bool {
    slot["types"]
        .as_array()
        .filter(|a| !a.is_empty())
        .map_or_else(
            || form.types.iter().any(|v| v == ty),
            |a| a.iter().any(|v| v == ty),
        )
}
pub(super) fn field(info: &Value, id: &str) -> bool {
    info["effects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|v| v[0] == id)
}
fn attack_ability(info: &Value, tile: &Value) -> String {
    let pos = tile["attacker"].as_str().unwrap_or("");
    super::super::wild::effect(
        tile["ability"]
            .as_str()
            .or_else(|| info["slots"][pos]["ability"].as_str())
            .unwrap_or(""),
    )
    .1
}

pub(super) fn adjusted_accuracy(state: &Value, tile: &Value, accuracy: u32) -> String {
    if accuracy == 0 {
        return "—".into();
    }
    let mut s = format!("{accuracy}%");
    let Some(actor) = tile["attacker"].as_str() else {
        return s;
    };
    let info = &state["extras"];
    let stages = |pos: &str, k: &str| info["slots"][pos]["stages"][k].as_i64().unwrap_or(0);
    let mut values = vec![];
    let mut changed = false;
    for foe in state["sides"][1].as_array().into_iter().flatten() {
        let Some(pos) = foe["pnx"].as_str() else {
            continue;
        };
        let delta = (stages(actor, "accuracy") - stages(pos, "evasion")).clamp(-6, 6);
        let adjusted = (accuracy as i64 * (3 + delta.max(0)) / (3 - delta.min(0))).min(100);
        changed |= adjusted != accuracy as i64;
        values.push(format!("{adjusted}%"));
    }
    if changed {
        s.push_str(&format!(" → {}", values.join("/")));
    }
    s
}
fn normalized_item(v: &Value) -> String {
    let raw = v.as_str().unwrap_or("");
    super::super::wild::effect(raw.strip_prefix("cobblemon:").unwrap_or(raw)).1
}
pub(super) fn effectiveness(id: &str, kind: &str, mon: &Value, info: &Value) -> Option<f64> {
    let normal = visible_matchup(kind, mon, info)?;
    if !matches!(
        id,
        "freezedry" | "flyingpress" | "thousandarrows" | "collisioncourse" | "electrodrift"
    ) {
        return Some(normal);
    }
    if id == "flyingpress" {
        return Some(normal * visible_matchup("flying", mon, info)?);
    }
    let slot = &info["slots"][mon["pnx"].as_str().unwrap_or("")];
    let form = base(mon)?;
    if id == "freezedry" && has_type(slot, form, "water") {
        return Some(normal * 4.);
    }
    if id == "thousandarrows" && has_type(slot, form, "flying") {
        return Some(1.);
    }
    Some(normal)
}

fn entry_damage(info: &Value, pos: &str, mon: &Value) -> u32 {
    let item = normalized_item(&mon["preview"]["item"]);
    let ability = mon["preview"]["ability"].as_str().unwrap_or("");
    let usable = ability != "klutz" && !field(info, "magicroom");
    if ability == "magicguard" || (usable && item == "heavydutyboots") {
        return 0;
    }
    let Some(form) = base(mon) else { return 0 };
    let side = if pos.starts_with("p2") || pos.starts_with("p4") {
        1
    } else {
        0
    };
    let grounded = field(info, "gravity")
        || (usable && item == "ironball")
        || (!form.types.iter().any(|t| t == "flying")
            && ability != "levitate"
            && !(usable && item == "airballoon"));
    let hp = mon["maxhp"].as_f64().unwrap_or(0.);
    let mut loss = 0;
    for v in info["sides"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v[0] == side)
    {
        let fraction = match v[1].as_str() {
            Some("stealthrock") => matchup("rock", mon).unwrap_or(1.) / 8.,
            Some("spikes") if grounded => match v[3].as_u64() {
                Some(1) => 1. / 8.,
                Some(2) => 1. / 6.,
                Some(3) => 0.25,
                _ => continue,
            },
            _ => continue,
        };
        loss += (hp * fraction).floor().max(1.) as u32;
    }
    loss
}
pub(super) fn range(
    state: &Value,
    tile: &Value,
    foe: &Value,
    kind: &str,
    eff: f64,
) -> Option<(u32, u32, usize)> {
    let info = &state["extras"];
    info["turn"].as_u64()?;
    let id = tile["id"].as_str()?;
    let m = cobblemon::battle_api::party::move_data(id)?;
    if m.category == "status"
        || m.power == 0
        || matches!(
            id,
            "foulplay"
                | "counter"
                | "mirrorcoat"
                | "endeavor"
                | "superfang"
                | "naturesmadness"
                | "finalgambit"
                | "ruination"
                | "seismictoss"
                | "nightshade"
                | "dragonrage"
                | "sonicboom"
                | "psywave"
                | "storedpower"
                | "powertrip"
                | "gyroball"
                | "electroball"
                | "flail"
                | "reversal"
                | "weatherball"
                | "terablast"
                | "lowkick"
                | "grassknot"
                | "heavyslam"
                | "heatcrash"
        )
    {
        return None;
    }
    let pos = tile["attacker"].as_str()?;
    let switching = foe["preview"].is_object();
    let user = state["sides"][switching as usize]
        .as_array()?
        .iter()
        .find(|v| v["pnx"] == pos)?;
    let other = foe["pnx"].as_str()?;
    let a = &info["slots"][pos];
    let d = if switching {
        &Value::Null
    } else {
        &info["slots"][other]
    };
    let l = user["level"].as_u64()? as f64;
    let r = foe["level"].as_u64()? as f64;
    let us = base(user)?;
    let them = base(foe)?;
    let hp = if switching {
        foe["maxhp"].as_f64()?.max(1.)
    } else if them.base[0] == 1 {
        1.
    } else {
        neutral(them.base[0], r) + r + 10.
    };
    let ability = attack_ability(info, tile);
    let opponent = super::super::wild::effect(
        foe["preview"]["ability"]
            .as_str()
            .or_else(|| d["ability"].as_str())
            .unwrap_or(""),
    )
    .1;
    let bypass = matches!(ability.as_str(), "moldbreaker" | "teravolt" | "turboblaze")
        || matches!(id, "sunsteelstrike" | "moongeistbeam" | "photongeyser");
    let immune = super::super::strong_ai::type_immune_ability(&opponent) == Some(kind)
        && !(id == "thousandarrows" && opponent == "levitate");
    if eff == 0. || (!bypass && (immune || (opponent == "wonderguard" && eff <= 1.))) {
        return Some((0, 0, 0));
    }
    let phys = m.category == "physical";
    let atk = if id == "bodypress" {
        "def"
    } else if phys {
        "atk"
    } else {
        "spa"
    };
    let physical_def = phys || matches!(id, "psyshock" | "psystrike" | "secretsword");
    let def = if physical_def { "def" } else { "spd" };
    let raw = if switching {
        neutral(
            us.base[match atk {
                "atk" => 1,
                "def" => 2,
                _ => 3,
            }],
            l,
        ) + 5.
    } else {
        tile["stats"][atk].as_u64()? as f64
    };
    let item = if field(info, "magicroom") || ability == "klutz" {
        String::new()
    } else {
        normalized_item(if switching { &a["item"] } else { &tile["item"] })
    };
    let opponent_item = if field(info, "magicroom") || opponent == "klutz" {
        String::new()
    } else {
        normalized_item(if switching {
            &foe["preview"]["item"]
        } else {
            &d["item"]
        })
    };
    if opponent_item == "airballoon"
        && kind == "ground"
        && id != "thousandarrows"
        && !field(info, "gravity")
    {
        return Some((0, 0, 0));
    }
    let mut attack = (raw * stage(a, atk)).floor().max(1.);
    if (atk == "atk" && item == "choiceband") || (atk == "spa" && item == "choicespecs") {
        attack = (attack * 1.5).floor();
    }
    if atk == "atk" && ability == "guts"
        && user["status"].as_str().is_some_and(|s| !s.is_empty())
    {
        attack = (attack * 1.5).floor();
    }
    let idx = if physical_def ^ field(info, "wonderroom") {
        2
    } else {
        4
    };
    let mut defense = if switching {
        foe["preview"]["stats"][idx].as_f64()?
    } else {
        (neutral(them.base[idx], r) + 5.) * stage(d, def)
    };
    if (physical_def && field(info, "snowscape") && has_type(d, them, "ice"))
        || (!physical_def && field(info, "sandstorm") && has_type(d, them, "rock"))
    {
        defense *= 1.5;
    }
    if !physical_def && opponent_item == "assaultvest" {
        defense *= 1.5;
    }
    let mut power = m.power as f64;
    if matches!(id, "collisioncourse" | "electrodrift") && eff > 1. {
        power *= 4. / 3.;
    }
    if matches!(
        (kind, ability.as_str()),
        ("water", "torrent") | ("fire", "blaze") | ("grass", "overgrow") | ("bug", "swarm")
    ) && user["hp"].as_f64().unwrap_or(1.) * 3. <= user["maxhp"].as_f64().unwrap_or(0.)
    {
        attack = (attack * 1.5).floor();
    }
    if (kind == "electric" && field(info, "electricterrain")
        || kind == "grass" && field(info, "grassyterrain")
        || kind == "psychic" && field(info, "psychicterrain"))
        && !has_type(a, us, "flying")
        && ability != "levitate"
        && item != "airballoon"
    {
        power *= 1.3;
    }
    if kind == "dragon"
        && field(info, "mistyterrain")
        && !has_type(d, them, "flying")
        && opponent != "levitate"
        && opponent_item != "airballoon"
    {
        power *= 0.5;
    }
    if ability == "technician" && power <= 60. {
        power = (power * 1.5).floor();
    }
    if phys && matches!(ability.as_str(), "hugepower" | "purepower") && id != "bodypress" {
        attack *= 2.;
    }
    if id == "facade" && matches!(user["status"].as_str(), Some("psn" | "brn" | "par" | "tox")) {
        power *= 2.;
    }
    if id == "hex" && foe["status"].as_str().is_some_and(|s| !s.is_empty()) {
        power *= 2.;
    }
    let mut base = (((2. * l / 5.).floor() + 2.) * power * attack / defense.floor().max(1.) / 50.)
        .floor()
        + 2.;
    if super::super::ui::spread_damage(
        state, pos, tile["target"].as_str().unwrap_or(""), switching as usize,
    ) {
        base = (base * 0.75).floor();
    }
    let sun = field(info, "sunnyday");
    let rain = field(info, "raindance");
    if (sun && kind == "fire") || (rain && kind == "water") {
        base = (base * 1.5).floor();
    }
    if (rain && kind == "fire") || (sun && kind == "water") {
        base = (base * 0.5).floor();
    }
    let original = us.types.iter().any(|t| t == kind);
    let active = has_type(a, us, kind);
    let stab = match (a["tera"] == true, original, active) {
        (true, true, true) => 2.,
        (_, _, true) | (true, true, _) => 1.5,
        _ => 1.,
    };
    let stab = if ability == "adaptability" && active {
        if stab == 2. { 2.25 } else { 2. }
    } else {
        stab
    };
    let side = if other.starts_with("p2") || other.starts_with("p4") {
        1
    } else {
        0
    };
    let shield = info["sides"].as_array().into_iter().flatten().any(|v| {
        v[0] == side
            && (v[1] == "auroraveil" || v[1] == (if phys { "reflect" } else { "lightscreen" }))
    });
    let roll = |fraction: f64| {
        let mut n = (((base * fraction).floor() * stab).floor() * eff).floor();
        if phys && user["status"] == "brn" && id != "facade" && ability != "guts" {
            n = (n / 2.).floor();
        }
        if !bypass
            && ((matches!(opponent.as_str(), "multiscale" | "shadowshield")
                && foe["hp"] == foe["maxhp"]
                && foe["hp"].is_number())
                || (opponent == "thickfat" && matches!(kind, "fire" | "ice")))
        {
            n /= 2.;
        }
        if shield
            && ability != "infiltrator"
            && !matches!(id, "brickbreak" | "psychicfangs" | "ragingbull")
        {
            n *= if state["slots"] == 1 { 0.5 } else { 2. / 3. };
        }
        if item == "lifeorb" {
            n *= 1.3;
        } else if item == "expertbelt" && eff > 1. {
            n *= 1.2;
        }
        if (opponent_item == "focussash" || (opponent == "sturdy" && !bypass))
            && foe["hp"].as_f64() == foe["maxhp"].as_f64()
            && hp > 1.
        {
            n = n.min(hp - 1.);
        }
        n.round().max(1.)
    };
    let ratio = foe["hp"].as_f64().unwrap_or(1.) / foe["maxhp"].as_f64().unwrap_or(1.).max(1.);
    let kos = (85..=100)
        .filter(|n| roll(*n as f64 / 100.) >= hp * ratio)
        .count();
    let pct = |n: f64| (1000. * n / hp).round() as u32;
    Some((pct(roll(0.85)), pct(roll(1.)), kos))
}
pub(super) fn describe((lo, hi, kos): (u32, u32, usize)) -> String {
    let mut s = format!("{:.1}–{:.1}%", lo as f64 / 10., hi as f64 / 10.);
    if kos > 0 {
        s.push_str(&format!(" · KO {:.0}%", kos as f64 * 6.25));
    }
    s
}

/// Strongest publicly revealed move per opponent. Never use unrevealed opponent slots.
pub(crate) fn switches(state: &Value, member: &Value) -> Vec<Text> {
    let mut lines = vec![];
    if member["active"] == true || member["hp"] == 0 {
        return lines;
    }
    let Some(pos) = state["sides"][0]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|v| v["pnx"].as_str())
    else {
        return lines;
    };
    let mut target = member.clone();
    target["pnx"] = json!(pos);
    let loss = entry_damage(&state["extras"], pos, member);
    if loss > 0 {
        let left = member["hp"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(loss as u64);
        let suffix = if left == 0 { " · KO" } else { "" };
        lines.push(label("entry", vec![]).append(Text::literal(format!(" −{loss}{suffix}"))));
        if left == 0 {
            return lines;
        }
        target["hp"] = json!(left);
    }
    for foe in state["sides"][1].as_array().into_iter().flatten() {
        let Some(key) = foe["pnx"].as_str() else {
            continue;
        };
        let best = state["extras"]["slots"][key]["moves"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let id = v.as_str()?;
                let m = cobblemon::battle_api::party::move_data(id)?;
                let eff = effectiveness(id, &m.kind, &target, &Value::Null)?;
                let tile = json!({"id":id,"attacker":key});
                Some((id, range(state, &tile, &target, &m.kind, eff)?))
            })
            .max_by_key(|(_, (_, hi, _))| *hi);
        if let Some((id, r)) = best {
            lines.push(
                Text::translate(format!("cobblemon.move.{id}"), vec![])
                    .append(Text::literal(format!(" ≈ {}", describe(r)))),
            );
        }
    }
    lines
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hazards_and_special_moves_follow_types_and_equipment() {
        let mut mon =
            json!({"species":"squirtle","aspects":[],"maxhp":120,"preview":{"ability":"torrent"}});
        let info = json!({"sides":[[0,"stealthrock",1,1],[0,"spikes",1,2],[1,"spikes",1,3]]});
        assert_eq!(entry_damage(&info, "p1a", &mon), 35);
        assert_eq!(entry_damage(&info, "p2a", &mon), 30);
        assert_eq!(effectiveness("freezedry", "ice", &mon, &info), Some(2.));
        mon["preview"]["item"] = json!("cobblemon:heavy_duty_boots");
        assert_eq!(entry_damage(&info, "p1a", &mon), 0);
        mon["preview"]["item"] = Value::Null;
        mon["species"] = json!("pidgey");
        assert_eq!(entry_damage(&info, "p1a", &mon), 30);
        assert_eq!(
            effectiveness("thousandarrows", "ground", &mon, &info),
            Some(1.)
        );
    }
    #[test]
    fn switches_use_only_revealed_attacks_and_live_hp() {
        let mut s = json!({"extras":{"turn":1,"slots":{"p2a":{"moves":[]}}},"sides":[[{"pnx":"p1a"}],[{"pnx":"p2a","species":"pidgey","level":50,"aspects":[]}]]});
        let member = json!({"species":"squirtle","hp":1,"maxhp":125,"aspects":[],"level":50,"preview":{"stats":[125,60,70,70,70,70]}});
        assert!(switches(&s, &member).is_empty());
        s["extras"]["slots"]["p2a"]["moves"] = json!(["growl", "tackle"]);
        assert_eq!(switches(&s, &member).len(), 1);
        assert!(describe((100, 120, 16)).ends_with("KO 100%"));
    }
    #[test]
    fn accuracy_and_ability_distinguish_damage_from_status() {
        let state = json!({"extras":{"slots":{"p1a":{"stages":{"accuracy":-1}},"p2b":{"stages":{"evasion":1}}}},"sides":[[],[{"pnx":"p2a"},{"pnx":"p2b"}]]});
        assert_eq!(
            adjusted_accuracy(&state, &json!({"attacker":"p1a"}), 100),
            "100% → 75%/60%"
        );
        assert_eq!(
            super::super::super::strong_ai::type_immune_ability("lightningrod"),
            Some("electric")
        );
        assert_eq!(
            super::super::super::strong_ai::type_immune_ability("immunity"),
            None
        );
    }
    #[test]
    fn doubles_surf_and_guts_with_band_change_the_preview() {
        let mut s = json!({"extras":{"turn":1},"slots":2,"sides":[[{"species":"squirtle","aspects":[],"level":50,"hp":30,"pnx":"p1a","status":"brn"},null],[{"hp":50},null]]});
        let foe = json!({"species":"pidgey","aspects":[],"level":50,"pnx":"p2a"});
        let surf = json!({"attacker":"p1a","id":"surf","target":"allAdjacent","stats":{"spa":70}});
        let calc = |s: &Value, t: &Value, ty: &str| range(s,t,&foe,ty,1.).unwrap().1;
        let single = calc(&s,&surf,"water");
        s["sides"][0][1] = json!({"hp":20});
        assert!(calc(&s,&surf,"water") < single);
        let mut hit = json!({"attacker":"p1a","id":"tackle","stats":{"atk":70},"ability":"guts"});
        let guts = calc(&s,&hit,"normal");
        hit["item"] = json!("choiceband");
        assert!(calc(&s,&hit,"normal") > guts);
    }
    #[test]
    fn damage_uses_public_stats_and_field_without_enemy_build() {
        let mut s = json!({"extras":{"turn":1},"slots":1,"sides":[[{"species":"squirtle","aspects":[],"level":50,"pnx":"p1a"}],[]]});
        let tile = json!({"attacker":"p1a","id":"waterpulse","stats":{"spa":70}});
        let mut foe = json!({"species":"pidgey","aspects":[],"level":50,"pnx":"p2a"});
        let calc = |s: &Value, f: &Value| range(s, &tile, f, "water", 1.).unwrap();
        let normal = calc(&s, &foe);
        assert!(normal.0 > 0 && normal.0 < normal.1);
        foe["stats"] = json!({"spd":999});
        assert_eq!(calc(&s, &foe), normal);
        s["extras"]["effects"] = json!([["raindance", 1]]);
        assert!(calc(&s, &foe).0 > normal.1);
        s["extras"]["sides"] = json!([[1, "lightscreen", 1, 0]]);
        assert!(calc(&s, &foe).1 < normal.0);
        assert_eq!(range(&s, &tile, &foe, "water", 0.), Some((0, 0, 0)));
        assert_eq!(range(&s, &json!({"id":"growl"}), &foe, "normal", 1.), None);
    }
}
