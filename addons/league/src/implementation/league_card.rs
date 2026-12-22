//! A server snapshot on the shared dialogue screen. No server-side dialogue or input handler.
use cobblemon::battle_api::ui::text;
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
pub(super) fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, card: &Value, mouse: [f32; 2]) {
    let tr = |key: &str, args: Vec<Text>| {
        host.text_string(&super::league::tr(key, args))
            .unwrap_or_else(|_| key.to_string())
    };
    let label = |key: &str| tr(key, vec![]);
    let [w, h] = d.size();
    let k = ((w - 12.) / 264.).min((h - 12.) / 164.).clamp(0.1, 1.2);
    let x = (w - 264. * k) / 2.;
    let y = (h - 164. * k) / 2.;
    let rect = |d: &mut dyn DrawContext, l: f32, t: f32, w: f32, h: f32, c: u32| {
        d.fill([x + l * k, y + t * k, w * k, h * k], c)
    };
    let row = |d: &mut dyn DrawContext, label: String, l: f32, t: f32, w: f32| {
        let label = Text::literal(label);
        let wt = host.text_width(&label).unwrap_or(1) as f32;
        text(
            d,
            label,
            x + l * k,
            y + t * k,
            k * (w / wt.max(1.)).min(0.88),
            1.,
            true,
            None,
        );
    };
    let s = |id: &str| card[id].as_str().unwrap_or("—");
    let total = card["total"].as_u64().unwrap_or(1).max(1);
    let done = card["done"].as_u64().unwrap_or(0).min(total);
    rect(d, 0., 0., 264., 164., 0xfa122433);
    rect(d, 0., 0., 264., 22., 0xff25435c);
    let title = label("title");
    let title = match card["title"].as_str() {
        Some(name)
            if !name.is_empty()
                && !name.eq_ignore_ascii_case("league")
                && !name.eq_ignore_ascii_case(&title) =>
        {
            format!("{title}  ·  {name}")
        }
        _ => title,
    };
    row(d, title, 9., 7., 182.);
    row(d, format!("{done} / {total}"), 196., 7., 60.);
    rect(d, 0., 22., 264., 4., 0xff355266);
    rect(
        d,
        0.,
        22.,
        264. * done as f32 / total as f32,
        4.,
        0xff4fd5b6,
    );
    row(d, format!("✓  {}", s("last")), 9., 32., 126.);
    row(
        d,
        tr("left", vec![Text::literal((total - done).to_string())]),
        162.,
        32.,
        94.,
    );
    let map = card["map"] == true;
    let (mx, my) = ((mouse[0] - x) / k, (mouse[1] - y) / k);
    if map {
        let (zoom, filter) = options(card);
        let radius = 64 >> zoom;
        let mut detail = None;
        rect(d, 8., 46., 96., 96., 0xff1c394d);
        for i in 1..8 {
            let offset = i as f32 * 12.;
            rect(d, 8. + offset, 46., 0.5, 96., 0xff31566b);
            rect(d, 8., 46. + offset, 96., 0.5, 0xff31566b);
        }
        rect(d, 54., 92., 4., 4., 0xffffffff);
        row(d, "N".into(), 54., 47., 8.);
        let mut visible = 0;
        for point in card["markers"].as_array().into_iter().flatten() {
            let Some((a, b)) = project(point, done, zoom, filter) else {
                continue;
            };
            let stage = point["stage"].as_u64().unwrap_or(0);
            let tint = match stage.cmp(&done) {
                std::cmp::Ordering::Equal => 0xffffc34f,
                std::cmp::Ordering::Less => 0xff4fd5b6,
                _ => 0xffb590ec,
            };
            rect(d, a - 2.5, b - 2.5, 5., 5., tint);
            if detail.is_none() && (mx - a).abs() < 5. && (my - b).abs() < 5. {
                detail = Some(point);
            }
            visible += 1;
        }
        row(d, format!("±{radius}   ·   {visible}"), 114., 49., 140.);
        for (l, width, title) in [
            (112., 24., "−"),
            (140., 24., "+"),
            (168., 88., ["all", "next", "won", "locked"][filter]),
        ] {
            rect(d, l, 65., width, 16., 0xff31566b);
            row(
                d,
                if l > 160. {
                    label(title)
                } else {
                    title.to_string()
                },
                l + 6.,
                69.,
                width - 9.,
            );
        }
        if let Some(p) = detail {
            row(
                d,
                p["label"].as_str().unwrap_or("").to_string(),
                114.,
                94.,
                140.,
            );
            let coords = &p["xyz"];
            row(
                d,
                format!("{}  {}  {}", coords[0], coords[1], coords[2]),
                114.,
                109.,
                140.,
            );
        } else {
            for (i, (t, c)) in [
                ("next", 0xffffc34f),
                ("won", 0xff4fd5b6),
                ("locked", 0xffb590ec),
            ]
            .into_iter()
            .enumerate()
            {
                let y = 91. + i as f32 * 15.;
                rect(d, 114., y, 6., 6., c);
                row(d, label(t), 125., y - 1., 115.);
            }
        }
    } else if done == total {
        row(d, label("complete"), 82., 82., 120.);
    } else {
        row(
            d,
            tr(
                "opponent",
                vec![
                    Text::literal(s("opponent")),
                    Text::literal(card["level"].to_string()),
                    super::league::tr(s("format"), vec![]),
                ],
            ),
            9.,
            49.,
            246.,
        );
        for (i, m) in card["members"]
            .as_array()
            .into_iter()
            .flatten()
            .take(6)
            .enumerate()
        {
            let left = 8. + (i % 3) as f32 * 83.;
            let top = 63. + (i / 3) as f32 * 16.;
            rect(d, left, top, 80., 14., 0xff244357);
            let id = m.as_str().unwrap_or("");
            let label = host
                .text_string(&Text::translate(
                    format!("cobblemon.species.{id}.name"),
                    vec![],
                ))
                .unwrap_or_else(|_| id.to_string());
            row(d, label, left + 4., top + 3., 72.);
        }
        let limit = |id: &str| card[id].as_u64().map_or("—".to_string(), |n| n.to_string());
        row(
            d,
            tr(
                "limits",
                vec![Text::literal(limit("cap")), Text::literal(limit("items"))],
            ),
            9.,
            101.,
            246.,
        );
        if let Some(id) = card["reward"][0].as_str() {
            let key = format!("item.{}", id.replace(':', "."));
            let item = host
                .text_string(&Text::translate(key.clone(), vec![]))
                .ok()
                .filter(|s| s != &key)
                .unwrap_or_else(|| id.to_string());
            row(
                d,
                format!("+ {} × {item}", card["reward"][1]),
                9.,
                116.,
                246.,
            );
        }
        row(
            d,
            card["xyz"]
                .as_str()
                .map_or_else(|| label("overworld"), str::to_owned),
            9.,
            131.,
            246.,
        );
    }
    rect(d, 8., 146., 96., 15., 0xff31566b);
    row(
        d,
        label(if map { "overview" } else { "map" }),
        14.,
        149.,
        85.,
    );
    row(d, "ESC".to_string(), 233., 149., 24.);
}

fn options(card: &Value) -> (usize, usize) {
    (
        card["zoom"].as_u64().unwrap_or(0).min(3) as usize,
        card["filter"].as_u64().unwrap_or(0).min(3) as usize,
    )
}

fn project(p: &Value, done: u64, zoom: usize, filter: usize) -> Option<(f32, f32)> {
    let stage = p["stage"].as_u64()?;
    if !match filter {
        1 => stage == done,
        2 => stage < done,
        3 => stage > done,
        _ => true,
    } {
        return None;
    }
    let radius = (64 >> zoom) as f64;
    let x = p["dx"].as_f64()? / radius;
    let z = p["dz"].as_f64()? / radius;
    (x.abs() <= 1. && z.abs() <= 1.).then_some((56. + 45. * x as f32, 94. + 45. * z as f32))
}

pub(super) fn click(card: &mut Value, [w, h]: [f32; 2], mouse: [f32; 2]) -> bool {
    let k = ((w - 12.) / 264.).min((h - 12.) / 164.).clamp(0.1, 1.2);
    let x = (mouse[0] - w / 2.) / k + 132.;
    let y = (mouse[1] - h / 2.) / k + 82.;
    if (8.0..104.).contains(&x) && (146.0..161.).contains(&y) {
        card["map"] = Value::Bool(card["map"] != true);
        return true;
    }
    if card["map"] == true && (65.0..81.).contains(&y) {
        let (z, f) = options(card);
        if (112.0..136.).contains(&x) {
            card["zoom"] = Value::from(z.saturating_sub(1))
        } else if (140.0..164.).contains(&x) {
            card["zoom"] = Value::from((z + 1).min(3))
        } else if (168.0..256.).contains(&x) {
            card["filter"] = Value::from((f + 1) % 4)
        }
        return true;
    }
    (0.0..264.).contains(&x) && (0.0..164.).contains(&y) && !(x >= 224. && y >= 144.)
}

pub(crate) fn league_card_click(
    side: mod_api::HostSide,
    ev: &mut mod_api::RightClickItemEvent<'_>,
) -> mod_api::Flow {
    const ID: &str = "cobblemon_league:league_card";
    match side {
        mod_api::HostSide::Client(host) => {
            if ev.click.stack.item().id(&*host) != ID {
                return mod_api::Flow::Continue;
            }
        }
        mod_api::HostSide::Server(host) => {
            if ev.click.stack.item().id(&*host) != ID {
                return mod_api::Flow::Continue;
            }
            let reply = super::league::open_card(host, ev.click.player);
            if let Some(p) = host.player(ev.click.player) {
                if let Some(reply) = reply {
                    let _ = p.tell(host, reply);
                }
            }
        }
    }
    *ev.cancellation_result = mod_api::InteractionResult::Success;
    mod_api::Flow::Cancel
}

#[test]
fn radar_filters_zoom_and_screen_scale() {
    let p = serde_json::json!({"stage":4,"dx":32,"dz":-32});
    assert_eq!(project(&p, 4, 1, 1), Some((101., 49.)));
    assert_eq!(project(&p, 4, 2, 0), None);
    assert_eq!(project(&p, 4, 0, 2), None);
    assert!(project(&p, 5, 0, 2).is_some() && project(&p, 3, 0, 3).is_some());
    let mut c = serde_json::json!({});
    assert!(click(&mut c, [276., 176.], [22., 157.]));
    assert_eq!(c["map"], true);
    assert!(click(&mut c, [276., 176.], [152., 75.]));
    assert!(click(&mut c, [276., 176.], [190., 75.]));
    assert_eq!(options(&c), (1, 1));
    assert!(!click(&mut c, [276., 176.], [239., 155.]));
}
