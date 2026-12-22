#[cfg(test)]
use cobblemon::essentials_api::form_knowledge;
use cobblemon::essentials_api::{self as api, Config};
use mod_api::{ClientHost, Text};
use serde_json::{Map, Value};
use std::sync::Mutex;

fn indicator(rank: u8) -> &'static str {
    match rank {
        2 => "[+] ",
        1 => "[~] ",
        _ => "[?] ",
    }
}

// Always retain each element once, even for an incomplete user-specified order.
fn indicator_order(raw: &str) -> [usize; 6] {
    let keys = ["ball", "shiny", "alpha", "gender", "size", "name"];
    let mut order = [usize::MAX; 6];
    let mut count = 0;
    for key in raw.split(',').chain(keys) {
        if let Some(index) = keys.iter().position(|k| key.trim().eq_ignore_ascii_case(k)) {
            if !order.contains(&index) {
                order[count] = index;
                count += 1;
                if count == order.len() {
                    break;
                }
            }
        }
    }
    order
}

#[test]
fn badge_order_retains_unknown_name_slot_and_deduplicates() {
    assert_eq!(
        indicator_order(" NAME, ball ,Ball,?,alpha"),
        [5, 0, 2, 1, 3, 4]
    );
    assert_eq!(indicator_order(""), [0, 1, 2, 3, 4, 5]);
}

pub(super) fn badge(
    rank: u8,
    aspects: &[String],
    size: f32,
    name: Text,
    icon: bool,
    c: &Config,
) -> Option<(Text, Option<Text>)> {
    let has = |s| aspects.iter().any(|a| a == s);
    let mut pieces: [Option<Text>; 6] = std::array::from_fn(|_| None);
    let sprite = rank == 2 && icon;
    pieces[0] = Some(Text::literal(if sprite {
        "  "
    } else {
        indicator(rank).trim_end()
    }));
    if c.indicatorShiny && has("shiny") {
        pieces[1] = Some(Text::literal("★"));
    }
    if c.indicatorTraits && (has("boss") || has("special") || has("alpha")) {
        pieces[2] = Some(Text::literal("♛"));
    }
    if c.indicatorGender {
        if has("male") {
            pieces[3] = Some(Text::literal("♂"));
        }
        if has("female") {
            pieces[3] = Some(Text::literal("♀"));
        }
    }
    if c.indicatorSize && rank > 0 {
        pieces[4] = Some(Text::literal(api::size_category(size as f64)));
    }
    pieces[5] = Some(if rank == 0 && !c.indicatorReveal {
        Text::literal("???")
    } else {
        name
    });
    let mut label = Text::literal("");
    let mut prefix = None;
    let mut first = true;
    for index in indicator_order(&c.indicatorOrder) {
        let Some(piece) = pieces[index].take() else {
            continue;
        };
        if !first {
            label = label.append(Text::literal(" "));
        }
        if index == 0 && sprite {
            prefix = Some(label.clone());
        }
        label = label.append(piece);
        first = false;
    }
    Some((label, prefix))
}

fn discovered(old: &Value, new: &Value) -> Vec<String> {
    new["formRecords"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(form, rec)| {
            (api::rank(&rec["knowledge"]) > 0
                && api::rank(&old["formRecords"][form]["knowledge"]) == 0)
                .then(|| form.clone())
        })
        .collect()
}

#[test]
fn indicator_notifies_once_for_each_form_and_skips_ownership_upgrades() {
    let old = serde_json::json!({"formRecords":{"normal":{"knowledge":"SEEN"}}});
    let new = serde_json::json!({"formRecords":{"normal":{"knowledge":"OWNED"},"alola":{"knowledge":"SEEN"}}});
    assert_eq!(discovered(&old, &new), ["alola"]);
    assert!(discovered(&new, &new).is_empty());
    assert_eq!(discovered(&Value::Null, &old), ["normal"]);
}

#[test]
fn catch_indicator_uses_the_best_known_form_of_the_local_species() {
    let v = serde_json::json!({
        "cobblemon:eevee":{"formRecords":{"normal":{"knowledge":"SEEN"}}},
        "cobblemon:rattata":{"formRecords":{"normal":{"knowledge":"SEEN"},"alola":{"knowledge":"OWNED"}}}
    });
    let r = v.as_object().unwrap();
    assert_eq!(indicator(form_knowledge(r, "rattata", &["normal"])), "[~] ");
    assert_eq!(indicator(api::species_knowledge(r, "eevee")), "[~] ");
    assert_eq!(indicator(api::species_knowledge(r, "rattata")), "[+] ");
    assert_eq!(indicator(api::species_knowledge(r, "pikachu")), "[?] ");
    assert_eq!(
        indicator(api::species_knowledge(&Map::new(), "rattata")),
        "[?] "
    );
}

// A full snapshot is the baseline of this connection. Only incremental
// records may announce discoveries, even if the last connection had another dex.
pub(super) fn merge_indicator_records(
    local: &mut Map<String, Value>,
    incoming: &Map<String, Value>,
    full: bool,
    notify: bool,
) -> Vec<(String, String)> {
    let mut notifications = Vec::new();
    if full {
        local.clone_from(incoming);
        return notifications;
    }
    for (key, record) in incoming {
        if notify && let Some(species) = key.strip_prefix("cobblemon:") {
            for form in discovered(local.get(key).unwrap_or(&Value::Null), record) {
                notifications.push((species.to_owned(), form));
            }
        }
        local.insert(key.clone(), record.clone());
    }
    notifications
}

#[test]
fn indicator_sync_silences_reconnect_and_keeps_each_viewer_independent() {
    let seen =
        serde_json::json!({"cobblemon:rattata":{"formRecords":{"normal":{"knowledge":"SEEN"}}}});
    let caught = serde_json::json!({"cobblemon:rattata":{"formRecords":{
        "normal":{"knowledge":"OWNED"}, "alola":{"knowledge":"SEEN"}}}});
    let (seen, caught) = (seen.as_object().unwrap(), caught.as_object().unwrap());
    let (mut a, mut b) = (Map::new(), Map::new());
    assert!(merge_indicator_records(&mut a, seen, true, true).is_empty());
    assert_eq!(
        merge_indicator_records(&mut a, caught, false, true),
        [("rattata".to_owned(), "alola".to_owned())]
    );
    assert!(merge_indicator_records(&mut a, caught, false, true).is_empty());
    assert!(merge_indicator_records(&mut b, seen, false, false).is_empty());
    assert_eq!(form_knowledge(&a, "rattata", &["alola"]), 1);
    assert_eq!(form_knowledge(&b, "rattata", &["alola"]), 0);
    assert!(merge_indicator_records(&mut a, &Map::new(), true, true).is_empty());
    assert!(a.is_empty());
    assert_eq!(api::species_knowledge(&b, "rattata"), 1);
}

pub(super) fn notify(species: &str, form: &str) {
    api::show_toast(&serde_json::json!({
        "id":format!("dex:{species}:{form}"),
        "title":{"translate":format!("cobblemon.species.{species}.name")},
        "desc":{"translate":"cobblemon.essentials.discovery","with":[form]},
        "icons":[format!("dex_portrait:{species}:{form}")], "d":3000
    }));
}

// Use the same sprites as the party overlay. Never construct paths from arbitrary
// packet values. Party order breaks ties if more than one member matches.
pub(super) fn indicator_ball(style: i32) -> &'static str {
    // The first six values were already persisted. Append any new styles.
    const STYLES: [&str; 48] = [
        "poke_ball",
        "azure_ball",
        "verdant_ball",
        "cherish_ball",
        "luxury_ball",
        "master_ball",
        "ancient_azure_ball",
        "ancient_citrine_ball",
        "ancient_feather_ball",
        "ancient_gigaton_ball",
        "ancient_great_ball",
        "ancient_heavy_ball",
        "ancient_ivory_ball",
        "ancient_jet_ball",
        "ancient_leaden_ball",
        "ancient_origin_ball",
        "ancient_poke_ball",
        "ancient_roseate_ball",
        "ancient_slate_ball",
        "ancient_ultra_ball",
        "ancient_verdant_ball",
        "ancient_wing_ball",
        "beast_ball",
        "citrine_ball",
        "dive_ball",
        "dream_ball",
        "dusk_ball",
        "fast_ball",
        "friend_ball",
        "great_ball",
        "heal_ball",
        "heavy_ball",
        "level_ball",
        "love_ball",
        "lure_ball",
        "moon_ball",
        "nest_ball",
        "net_ball",
        "park_ball",
        "premier_ball",
        "quick_ball",
        "repeat_ball",
        "roseate_ball",
        "safari_ball",
        "slate_ball",
        "sport_ball",
        "timer_ball",
        "ultra_ball",
    ];
    STYLES[style.clamp(0, 47) as usize]
}

#[test]
fn catch_plate_styles_cover_every_native_ball_and_keep_legacy_indices() {
    let mut styles: Vec<_> = (0..48).map(indicator_ball).collect();
    assert_eq!(
        styles[..6],
        [
            "poke_ball",
            "azure_ball",
            "verdant_ball",
            "cherish_ball",
            "luxury_ball",
            "master_ball"
        ]
    );
    styles.sort_unstable();
    assert_eq!(styles.as_slice(), api::BALLS);
}

pub(super) fn label_ball_path(style: i32, species: &str, party: &[serde_json::Value]) -> String {
    if let Some(mon) = party
        .iter()
        .find(|m| m["species"].as_str() == Some(species))
    {
        return api::ball_tex(mon);
    }
    format!("ball/{}", indicator_ball(style))
}

#[test]
fn label_ball_prefers_first_matching_party_member_and_validates_paths() {
    let team = serde_json::json!([
        {"species":"eevee", "ball":"cobblemon:great_ball"},
        {"species":"eevee", "ball":"cobblemon:ultra_ball"},
        {"species":"pidgey", "ball":"not_a_ball"}
    ]);
    let team = team.as_array().unwrap();
    assert_eq!(label_ball_path(4, "eevee", team), "ball/great_ball");
    assert_eq!(label_ball_path(4, "pidgey", team), "ball/poke_ball");
    assert_eq!(label_ball_path(4, "eevee", &[]), "ball/luxury_ball");
    assert_eq!(label_ball_path(5, "squirtle", team), "ball/master_ball");
}

// Horizon only accepts dynamic textures for translucent entity quads.
// These small indicators draw their own cap, band and clasp at label scale.
fn plate_icon(style: usize) -> [u8; 12 * 12 * 4] {
    const COLORS: [(u32, u32); 48] = [
        (0xe33b38, 0xe33b38),
        (0x228ee6, 0x96eaff),
        (0x24ad65, 0xa0ed82),
        (0xd91b36, 0xff8590),
        (0x30323d, 0xf5be35),
        (0x8244d9, 0xff58a7),
        (0x387c97, 0xe7cc89),
        (0xc59535, 0xf9dc93),
        (0x94cef1, 0xffffff),
        (0x3d4258, 0xf9b53b),
        (0x3368a8, 0xe56049),
        (0x49505e, 0xc4c5c7),
        (0xe2d9c2, 0xffffff),
        (0x2d4989, 0xacf0fb),
        (0x4b5563, 0xd7b378),
        (0xd9404c, 0xf0c855),
        (0xaf4535, 0xe6ab68),
        (0xdc7d99, 0xffd2dc),
        (0x485369, 0xb9cee9),
        (0x343238, 0xf5bb27),
        (0x468867, 0xf0d79c),
        (0x528fcd, 0xc3edff),
        (0x2250a2, 0xffde59),
        (0xf1a92b, 0xffdb65),
        (0x4597ec, 0xcbf7ff),
        (0xf18cce, 0xe44471),
        (0x325516, 0xe58335),
        (0xe9472d, 0xfcea58),
        (0x63c855, 0xff654a),
        (0x2f61dd, 0xf14835),
        (0xffabd4, 0x8ddcff),
        (0x718197, 0x334369),
        (0xe5ac2a, 0x473c37),
        (0xf3619f, 0xffcbdd),
        (0x27baca, 0xe6424e),
        (0x284776, 0xf7d353),
        (0x96c658, 0xf4e354),
        (0x289ca5, 0x262c42),
        (0xffd134, 0xfff1ab),
        (0xf4f1ea, 0xd73932),
        (0x2c96ce, 0xffde31),
        (0xd63525, 0xf9d146),
        (0xf25f89, 0xffb8bf),
        (0x708850, 0xdbce7b),
        (0x566276, 0xa8b0cc),
        (0xeb462e, 0xf6eece),
        (0xf7f4ed, 0xcb3429),
        (0x262936, 0xffd529),
    ];
    let (cap, stripe) = COLORS[style];
    let mut pixels = [0; 576];
    for (i, rgba) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i % 12) as i32 * 2 - 11, (i / 12) as i32 * 2 - 11);
        let r = x * x + y * y;
        if r > 137 {
            continue;
        }
        let rgb = if r <= 4 {
            0xffffff
        } else if r >= 97 || r <= 20 || y.abs() <= 1 {
            0x191c28
        } else if y > 0 {
            if style >= 6 && style <= 21 {
                0xdcae79
            } else if y > 6 {
                0xc4cede
            } else {
                0xf5f6fe
            }
        } else if x == -3 && y == -7 {
            0xffffff
        } else if matches!(x.abs(), 3 | 5) {
            stripe
        } else {
            cap
        };
        rgba.copy_from_slice(&[(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255]);
    }
    pixels
}

pub(super) fn plate_texture(
    host: &mut dyn ClientHost,
    path: &str,
) -> Option<mod_api::RenderTypeRef> {
    static CACHE: Mutex<[Option<mod_api::RenderTypeRef>; 48]> = Mutex::new([None; 48]);
    let ball = path.strip_prefix("ball/")?;
    let i = (0..48).find(|i| indicator_ball(*i) == ball)? as usize;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ty) = cache[i] {
        return Some(ty);
    }
    let id = mod_api::Identifier::parse(&format!("cobblemon:plate/{ball}")).ok()?;
    host.create_dynamic_texture(&id, 12, 12, &plate_icon(i))
        .ok()?;
    let ty = host.render_assets().entity_translucent(&id);
    cache[i] = Some(ty);
    Some(ty)
}

#[test]
fn plate_styles_have_distinct_visible_icons_and_clear_corners() {
    let mut seen = std::collections::HashSet::new();
    for i in 0..48 {
        let icon = plate_icon(i);
        assert_eq!(icon[3], 0);
        assert_eq!(icon[(5 * 12 + 5) * 4 + 3], 255);
        assert!(seen.insert(icon));
    }
}
