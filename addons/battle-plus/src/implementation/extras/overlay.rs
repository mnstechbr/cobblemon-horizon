//! Small rows under the battle tiles: abilities as they activate, how many Pokémon each trainer has left and the
//! battle gimmicks they spent. Everything comes from public battle events.
use super::*;
use cobblemon::battle_api::ui::{blit, text};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Popups {
    last: u64,
    shown: Vec<(Instant, String, String)>,
}

static POPUPS: Mutex<Option<Popups>> = Mutex::new(None);

pub(crate) fn overlay_reset() {
    *POPUPS.lock().unwrap() = None;
}

impl Popups {
    /// Takes the announcements not seen yet and drops those older than `keep`.
    fn update(&mut self, news: &Value, now: Instant, keep: Duration) {
        let news = news.as_array().map_or(&[][..], Vec::as_slice);
        let newest = news.iter().filter_map(|v| v[0].as_u64()).max().unwrap_or(0);
        if newest < self.last {
            *self = Popups::default(); // another battle
        }
        for v in news {
            let (Some(n), Some(pos), Some(id)) = (v[0].as_u64(), v[1].as_str(), v[2].as_str()) else {
                continue;
            };
            if n > self.last {
                self.shown.push((now, pos.to_owned(), id.to_owned()));
            }
        }
        self.last = newest;
        self.shown.retain(|(at, ..)| now.duration_since(*at) < keep);
    }
}

/// Textures drawn in this package's own look, with the size each one keeps.
const LOOK: [(&str, [u32; 2]); 19] = [
    ("battle/battle_menu_fight", [90, 52]),
    ("battle/battle_menu_switch", [90, 52]),
    ("battle/battle_menu_bag", [90, 52]),
    ("battle/battle_menu_run", [90, 52]),
    ("battle/battle_menu_forfeit", [90, 52]),
    ("battle/battle_back", [58, 68]),
    ("battle/triple_battle_shift", [72, 68]),
    ("battle/battle_move", [92, 48]),
    ("battle/battle_move_overlay", [92, 24]),
    ("battle/party_select", [94, 58]),
    ("battle/party_select_disabled", [94, 58]),
    ("battle/target_select", [93, 66]),
    ("battle/target_select_disabled", [93, 33]),
    ("battle/battle_info_base", [140, 40]),
    ("battle/battle_info_base_flipped", [140, 40]),
    ("battle/battle_info_base_condensed", [128, 56]),
    ("battle/battle_info_base_flipped_condensed", [128, 56]),
    ("battle/battle_log", [169, 55]),
    ("battle/battle_log_expanded", [169, 101]),
];
const NAMES: [&str; LOOK.len()] = {
    let mut names = [""; LOOK.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = LOOK[i].0;
        i += 1;
    }
    names
};
pub(crate) const SKIN: &[&str] = &NAMES;

/// Lasting effects with an icon of their own.
pub(crate) const EFFECTS: [&str; 17] = [
    "confusion", "substitute", "leechseed", "taunt", "encore", "disable", "torment", "yawn", "curse", "magnetrise",
    "embargo", "healblock", "aquaring", "ingrain", "attract", "focusenergy", "saltcure",
];

/// The icons of each fighter on a side, one group a fighter.
fn effect_groups<'a>(state: &'a Value, side: usize) -> Vec<Vec<&'a str>> {
    state["sides"][side]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| state["extras"]["slots"][m["pnx"].as_str()?]["volatile"].as_object())
        .map(|v| v.keys().map(String::as_str).filter(|k| EFFECTS.contains(k)).collect::<Vec<_>>())
        .filter(|g| !g.is_empty())
        .collect()
}

/// The actors standing on side `side` of the viewer's screen ("p1", "p3").
fn actors(state: &Value, side: usize) -> Vec<&str> {
    let mut ids: Vec<&str> = Vec::new();
    for mon in state["sides"][side].as_array().into_iter().flatten() {
        if let Some(id) = mon["pnx"].as_str().and_then(|p| p.get(..2))
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids
}

fn gimmicks(state: &Value, actor: &str) -> Option<Text> {
    let used = state["extras"]["gimmicks"][actor].as_array()?;
    let mut row = label("used", vec![]);
    for id in used.iter().filter_map(Value::as_str) {
        row = row.append(Text::literal(" ")).append(label(&format!("gimmick.{id}"), vec![]));
    }
    (!used.is_empty()).then_some(row)
}

pub(crate) fn overlay(host: &dyn ClientHost, d: &mut dyn DrawContext, state: &Value, bottoms: [f32; 2]) {
    let cfg = cobblemon::battle_api::config::get();
    let mut popups = POPUPS.lock().unwrap();
    let popups = popups.get_or_insert_default();
    let keep = Duration::from_secs(cfg.battlePopupSeconds.max(0) as u64);
    popups.update(&state["extras"]["abilities"], Instant::now(), keep);
    let [w, _] = d.size();
    for side in 0..2 {
        if bottoms[side] <= 0. {
            continue;
        }
        let left = side == 0;
        let mut y = bottoms[side] + 2.;
        let line = |d: &mut dyn DrawContext, t: Text, y: f32, back: u32| {
            let width = host.text_width(&t).unwrap_or(1) as f32 * 0.75;
            let x = if left { 14. } else { w - 14. - width };
            d.fill([x - 2., y, width + 4., 9.], back);
            text(d, t, x, y + 1.5, 0.75, 1., true, None);
        };
        let ids = actors(state, side);
        for id in &ids {
            let counts = &state["teams"][*id];
            if let (true, Some(alive), Some(total)) =
                (cfg.battleTeamCount, counts[0].as_u64(), counts[1].as_u64())
            {
                let total = total.min(6);
                for i in 0..total {
                    let x = if left { 12. + i as f32 * 8. } else { w - 19. - i as f32 * 8. };
                    let tint = if i < alive { 0xffffffff } else { 0x90404040 };
                    blit(d, "ball/poke_ball", [0., 0., 18., 22.], [x, y, 7., 8.5], tint);
                }
                y += 10.;
            }
            if let Some(row) = gimmicks(state, id).filter(|_| cfg.battleGimmickTracker) {
                line(d, row, y, 0xa0202028);
                y += 10.;
            }
        }
        if cfg.battleEffectIcons {
            let groups = effect_groups(state, side);
            let mut x = if left { 12. } else { w - 24. };
            let step = if left { 13. } else { -13. };
            for group in &groups {
                for id in group {
                    d.sprite(&format!("cobblemon_battle_plus:gui/effect/{id}"), [0., 0., 12., 12.], [x, y, 12., 12.], None);
                    x += step;
                }
                x += step * 0.5;
            }
            if !groups.is_empty() {
                y += 14.;
            }
        }
        for (_, pos, ability) in &popups.shown {
            if !ids.iter().any(|id| pos.starts_with(id)) {
                continue;
            }
            let mon = state["sides"][side]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["pnx"] == pos.as_str());
            let mut row = Text::literal("");
            if let Some(species) = mon.and_then(|m| m["species"].as_str()) {
                row = Text::translate(format!("cobblemon.species.{species}.name"), vec![])
                    .append(Text::literal(" · "));
            }
            row = row.append(Text::translate(format!("cobblemon.ability.{ability}"), vec![]));
            line(d, row, y, if left { 0xd0215a8c } else { 0xd08c2b2b });
            y += 10.;
        }
    }
}

/// Green when the member hits the opposing side harder than it is hit, red the other way round.
pub(crate) fn switch_color(state: &Value, member: &Value) -> Option<u32> {
    let cfg = cobblemon::battle_api::config::get();
    if !cfg.battleSwitchHint || !state["extras"]["turn"].is_u64() {
        return None;
    }
    match matchup_score(state, member)?.total_cmp(&0.) {
        std::cmp::Ordering::Greater => Some(0xff5ee07a),
        std::cmp::Ordering::Less => Some(0xffff6a6a),
        std::cmp::Ordering::Equal => None,
    }
}

/// The best multiplier of the member's own types minus the worst it takes from the foes' types.
fn matchup_score(state: &Value, member: &Value) -> Option<f64> {
    if member["active"] == true || member["hp"].as_f64().unwrap_or(0.) <= 0. {
        return None;
    }
    let mine = chart::kinds(member, &Value::Null);
    let (mut deal, mut take) = (0_f64, 0_f64);
    let mut foes = 0;
    for foe in state["sides"][1].as_array().into_iter().flatten() {
        let Some(pos) = foe["pnx"].as_str() else { continue };
        if foe["hp"].as_f64().unwrap_or(0.) <= 0. {
            continue;
        }
        let theirs = chart::kinds(foe, &state["extras"]["slots"][pos]);
        let best = |from: &[&str], to: &[&str]| {
            from.iter()
                .map(|a| to.iter().map(|b| super::super::strong_ai::mult(a, b)).product::<f64>())
                .fold(0., f64::max)
        };
        deal += best(&mine, &theirs);
        take += best(&theirs, &mine);
        foes += 1;
    }
    (foes > 0 && !mine.is_empty()).then_some(deal - take)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_look_has_every_picture_in_the_right_size() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/cobblemon_battle_plus/textures/gui");
        let icons = EFFECTS.iter().map(|id| (format!("effect/{id}"), [12, 12]));
        for (name, size) in LOOK.iter().map(|(n, s)| (n.to_string(), *s)).chain(icons) {
            let b = std::fs::read(format!("{root}/{name}.png")).expect(&name);
            let at = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
            assert_eq!(([at(16), at(20)], b[24], b[25]), (size, 8, 6), "{name}");
        }
    }

    #[test]
    fn effect_icons_group_by_fighter() {
        let state = json!({"sides":[[{"pnx":"p1a"},{"pnx":"p1b"},null],[{"pnx":"p2a"}]],
            "extras":{"slots":{"p1a":{"volatile":{"taunt":1,"unknown":2}},"p1b":{"volatile":{"curse":3,"yawn":1}},"p2a":{"volatile":{}}}}});
        assert_eq!(effect_groups(&state, 0), [vec!["taunt"], vec!["curse", "yawn"]]);
        assert!(effect_groups(&state, 1).is_empty());
    }

    #[test]
    fn popups_show_once_expire_and_restart_with_a_new_battle() {
        let (mut p, t) = (Popups::default(), Instant::now());
        let keep = Duration::from_secs(3);
        let news = json!([[1, "p1a", "intimidate"], [2, "p2a", "sandstream"]]);
        p.update(&news, t, keep);
        p.update(&news, t, keep);
        assert_eq!(p.shown.len(), 2);
        p.update(&news, t + keep, keep);
        assert!(p.shown.is_empty());
        p.update(&json!([[1, "p2a", "drizzle"]]), t, keep);
        assert_eq!(p.shown[0].2, "drizzle");
        p.update(&json!([[2, "p2a", "drizzle"]]), t, Duration::ZERO);
        assert!(p.shown.is_empty());
    }

    #[test]
    fn switch_hint_follows_types_and_skips_unusable_members() {
        let state = json!({"extras":{"turn":1},"sides":[[],[{"pnx":"p2a","species":"squirtle","aspects":[],"hp":1.0}]]});
        let member = |s: &str, hp: u32| json!({"species":s,"aspects":[],"hp":hp});
        assert!(matchup_score(&state, &member("oddish", 10)).unwrap() > 0.);
        assert!(matchup_score(&state, &member("charmander", 10)).unwrap() < 0.);
        assert!(matchup_score(&state, &member("oddish", 0)).is_none());
        let mut mud = state.clone();
        mud["extras"]["slots"] = json!({"p2a":{"types":["fire"]}});
        assert!(matchup_score(&mud, &member("oddish", 10)).unwrap() < 0.);
    }

    #[test]
    fn actors_follow_the_viewers_sides() {
        let state = json!({"sides":[[{"pnx":"p2a"},null,{"pnx":"p4b"}],[{"pnx":"p1a"},{"pnx":"p1b"}]]});
        assert_eq!(actors(&state, 0), ["p2", "p4"]);
        assert_eq!(actors(&state, 1), ["p1"]);
    }
}
