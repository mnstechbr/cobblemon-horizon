//! A server snapshot on the shared dialogue screen. No server-side dialogue or input handler.
use cobblemon::battle_api::ui::{blit, hovered, style, text};
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;
/// The PC's frame (PCGUI) at the middle of the window, smaller where it does not fit.
const BASE: [f32; 2] = [349., 205.];
const SCREEN: [f32; 4] = [85., 27., 174., 155.];
const EXIT: [f32; 4] = [320., 186., 26., 13.];
const TABS: [&str; 4] = ["overview", "map", "list", "path"];
const MAP: [f32; 4] = [90., 47., 100., 100.];
const ZOOM_OUT: [f32; 4] = [194., 60., 28., 13.];
const ZOOM_IN: [f32; 4] = [226., 60., 28., 13.];
const FILTER: [f32; 4] = [194., 75., 60., 13.];
const PREVIOUS: [f32; 4] = [90., 47., 14., 13.];
const NEXT: [f32; 4] = [142., 47., 14., 13.];
const KIND: [f32; 4] = [159., 47., 48., 13.];
const ONLY: [f32; 4] = [209., 47., 45., 13.];

fn tab_rect(i: usize) -> [f32; 4] {
    [89. + 41.5 * i as f32, 30., 41., 14.]
}

/// The tab shown, by its place in `TABS`.
fn tab_of(card: &Value) -> usize {
    match card["tab"].as_str() {
        Some("list") => 2,
        Some("path") => 3,
        _ => usize::from(card["map"] == true),
    }
}

fn frame([w, h]: [f32; 2]) -> [f32; 3] {
    let k = (w / BASE[0]).min(h / BASE[1]).clamp(0.1, 1.);
    let at = |free: f32| if k < 1. { free.max(0.) / 2. } else { (free / 2.).floor() };
    [at(w - BASE[0] * k), at(h - BASE[1] * k), k]
}

fn put([x, y, k]: [f32; 3], [l, t, w, h]: [f32; 4]) -> [f32; 4] {
    [x + l * k, y + t * k, w * k, h * k]
}

/// The PC's party slots (PCGUI.partySlot), here for the next trainer's team.
fn team_slot(i: usize) -> [f32; 4] {
    let odd = i % 2;
    [278. + 31. * odd as f32, 35. + 31. * (i / 2) as f32 + 8. * odd as f32, 25., 25.]
}

const DARK: u32 = 0xff2d2d2d;
const GREY: u32 = 0xff4b4b4b;

pub(super) fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, card: &Value, mouse: [f32; 2]) {
    let tr = |key: &str, args: Vec<Text>| {
        host.text_string(&super::league::tr(key, args))
            .unwrap_or_else(|_| key.to_string())
    };
    let label = |key: &str| tr(key, vec![]);
    let f = frame(d.size());
    let mouse = [(mouse[0] - f[0]) / f[2], (mouse[1] - f[1]) / f[2]];
    let tex = |d: &mut dyn DrawContext, tex: &str, src: [f32; 4], dst: [f32; 4]| blit(d, tex, src, put(f, dst), 0xffffffff);
    let rect = |d: &mut dyn DrawContext, l: f32, t: f32, w: f32, h: f32, c: u32| d.fill(put(f, [l, t, w, h]), c);
    let write = |d: &mut dyn DrawContext, t: Text, [l, y]: [f32; 2], width: f32, size: f32, centred: bool| {
        let natural = host.text_width(&t).unwrap_or(1).max(1) as f32;
        let size = size.min(width / natural);
        let l = if centred { l + (width - natural * size) / 2. } else { l };
        text(d, t, f[0] + l * f[2], f[1] + y * f[2], size * f[2], 1., true, None);
    };
    let big = |t: String| Text::literal(t).with_style(style(true, true, None));
    let row = |d: &mut dyn DrawContext, t: String, l: f32, y: f32, w: f32| write(d, Text::literal(t), [l, y], w, 0.75, false);
    let button = |d: &mut dyn DrawContext, t: String, r: [f32; 4], on: bool| {
        let lit = on || hovered(mouse, r);
        tex(d, "starterselection/choose_button", [0., if lit { 14. } else { 0. }, 106., 14.], r);
        write(d, Text::literal(t), [r[0] + 3., r[1] + r[3] / 2. - 2.7], r[2] - 6., 0.75, true);
    };
    let species = |id: &str| {
        host.text_string(&Text::translate(format!("cobblemon.species.{id}.name"), vec![]))
            .unwrap_or_else(|_| id.to_string())
    };
    let s = |id: &str| card[id].as_str().unwrap_or("—");
    let number = |id: &str| card[id].as_u64().map_or("—".to_string(), |n| n.to_string());
    let total = card["total"].as_u64().unwrap_or(1).max(1);
    let done = card["done"].as_u64().unwrap_or(0).min(total);
    let members: Vec<&str> = card["members"].as_array().into_iter().flatten().filter_map(Value::as_str).take(6).collect();
    let playing = done < total && !card["opponent"].is_null();
    let tab = tab_of(card);

    // The frame, with the next trainer's lead in the PC's preview.
    tex(d, "summary/portrait_background", [0., 0., 66., 66.], [6., 27., 66., 66.]);
    let over = (0..members.len()).find(|&i| playing && hovered(mouse, team_slot(i)));
    let lead = members.get(over.unwrap_or(0)).filter(|_| playing);
    if let Some(id) = lead {
        cobblemon::explorer_api::portrait(d, id, &[], false, put(f, [6., 27., 66., 66.]));
    }
    tex(d, "pc/pc_base", [0., 0., 349., 205.], [0., 0., 349., 205.]);
    tex(d, "pc/info_box", [0., 0., 63., 69.], [9., 128., 63., 69.]);
    if playing {
        write(d, big(tr("level", vec![Text::literal(number("level"))])), [6., 1.5], 28., 1., false);
        write(d, big(s("opponent").to_string()), [6., 11.5], 68., 1., false);
    }
    if let Some(id) = lead {
        write(d, Text::literal(species(id)), [7., 96.], 64., 0.75, true);
    }
    // Three boxes: the level cap, luck, and the trainers beaten.
    let percent = format!("{:.1}%", 100. * card["luck"].as_f64().unwrap_or(0.));
    let beaten = card["beaten"].as_array().map_or(0, Vec::len);
    let status = tr("status_line", vec![Text::literal(number("levelCap")), Text::literal(percent), Text::literal(beaten.to_string())]);
    for (part, y) in status.split('·').zip([131.5, 148.5, 169.]) {
        write(d, Text::literal(part.trim().to_string()), [11., y], 59., 0.75, true);
    }
    let wall = "pc/wallpaper/basic/wallpaper_basic_05";
    tex(d, wall, [0., 0., 174., 155.], SCREEN);
    tex(d, "pc/pc_spacer_top", [0., 0., 342., 14.], [86.5, 13., 171., 7.]);
    tex(d, "pc/pc_spacer_bottom", [0., 0., 342., 14.], [86.5, 189., 171., 7.]);
    let title = label("title");
    let title = match card["title"].as_str() {
        Some(name) if !name.is_empty() && !name.eq_ignore_ascii_case("league") && !name.eq_ignore_ascii_case(&title) => {
            format!("{title} · {name}")
        }
        _ => title,
    };
    write(d, big(title), [127., 15.], 89., 1., true);
    write(d, big(format!("{done} / {total}")), [127., 184.5], 89., 1., true);
    rect(d, 128., 195.5, 87., 1.5, DARK);
    rect(d, 128., 195.5, 87. * done as f32 / total as f32, 1.5, 0xff44cc44);

    // The next trainer's team where the PC keeps the party.
    tex(d, "pc/party_panel", [0., 0., 82., 169.], [267., 8., 82., 169.]);
    if playing {
        write(d, big(label("next")), [272., 10.], 50., 1., false);
        for (i, id) in members.iter().enumerate() {
            let r = team_slot(i);
            cobblemon::explorer_api::portrait(d, id, &[], false, put(f, [r[0] + 1., r[1] + 1., 23., 22.]));
            if over == Some(i) {
                tex(d, "pokedex/slot_select", [0., 0., 25., 25.], r);
            }
        }
        write(d, Text::literal(label(s("format"))), [276., 149.], 64., 0.75, true);
    }
    tex(d, "pc/pc_spacer_right", [0., 0., 64., 24.], [275.5, 184., 32., 12.]);
    tex(d, "common/back_button", [0., if hovered(mouse, EXIT) { 13. } else { 0. }, 26., 13.], EXIT);
    tex(d, "common/back_button_icon", [0., 0., 21., 11.], [327., 190., 10.5, 5.5]);

    for (i, id) in TABS.iter().enumerate() {
        button(d, label(id), tab_rect(i), i == tab);
    }
    match tab {
        1 => draw_map(card, d, done, mouse, &rect, &row, &button, &tr),
        2 => draw_list(card, d, &rect, &row, &button, &tr),
        3 => draw_path(card, d, &rect, &row, &tr, mouse),
        _ if !playing => {
            rect(d, 90., 92., 164., 20., DARK);
            rect(d, 91., 93., 162., 18., GREY);
            write(d, Text::literal(label(if card["journey"] == "freeroam" { "freeroam" } else { "complete" })), [94., 99.], 156., 0.9, true);
        }
        _ => {
            let reward = card["reward"][0].as_str().map(|id| {
                let key = format!("item.{}", id.replace(':', "."));
                let item = host.text_string(&Text::translate(key.clone(), vec![])).ok().filter(|s| s != &key);
                format!("+ {} × {}", card["reward"][1], item.unwrap_or_else(|| id.to_string()))
            });
            let opponent = tr("opponent", vec![
                Text::literal(s("opponent")),
                Text::literal(number("level")),
                super::league::tr(s("format"), vec![]),
            ]);
            let facts = [
                Some((label("next"), opponent)),
                Some((label("title"), tr("limits", vec![Text::literal(number("cap")), Text::literal(number("items"))]))),
                Some((label("won"), format!("✓  {}   ·   {}", s("last"), tr("left", vec![Text::literal((total - done).to_string())])))),
                Some((label("map"), card["xyz"].as_str().map_or_else(|| label("overworld"), str::to_owned))),
                reward.map(|r| (String::new(), r)),
            ];
            // Boxes as the PC's info box: a dark heading over the grey field.
            for (i, (heading, line)) in facts.into_iter().flatten().enumerate() {
                let y = 48. + 26. * i as f32;
                rect(d, 90., y, 164., 24., DARK);
                rect(d, 91., y + 9., 162., 14., GREY);
                row(d, if heading.is_empty() { "★".into() } else { heading }, 94., y + 2., 156.);
                row(d, line, 94., y + 13.5, 156.);
            }
        }
    }
    tex(d, "pc/pc_screen_overlay", [0., 0., 174., 155.], SCREEN);
}

type Button<'a> = dyn Fn(&mut dyn DrawContext, String, [f32; 4], bool) + 'a;

#[allow(clippy::too_many_arguments)]
fn draw_map(card: &Value, d: &mut dyn DrawContext, done: u64, mouse: [f32; 2], rect: &Rect, row: &Row, button: &Button, tr: &Tr) {
    let (zoom, filter) = options(card);
    let radius = 64 >> zoom;
    let [l, t, size, _] = MAP;
    rect(d, l, t, size, size, DARK);
    rect(d, l + 1., t + 1., size - 2., size - 2., GREY);
    for i in 1..8 {
        let at = i as f32 * 12.5;
        rect(d, l + at, t + 1., 0.5, size - 2., 0xff626262);
        rect(d, l + 1., t + at, size - 2., 0.5, 0xff626262);
    }
    let (cx, cy) = (l + size / 2., t + size / 2.);
    rect(d, cx - 2., cy - 2., 4., 4., 0xffffffff);
    row(d, "N".into(), cx - 2., t + 2., 8.);
    let (mut visible, mut detail) = (0, None);
    for point in card["markers"].as_array().into_iter().flatten() {
        let Some((a, b)) = project(point, done, zoom, filter) else { continue };
        let stage = point["stage"].as_u64().unwrap_or(0);
        let tint = if point["roam"] == true {
            if point["beaten"] == true { 0xff9a9a9a } else { kind_color(point["kind"].as_u64()) }
        } else {
            step_color(stage.cmp(&done))
        };
        rect(d, a - 3., b - 3., 6., 6., DARK);
        rect(d, a - 2.5, b - 2.5, 5., 5., tint);
        if detail.is_none() && (mouse[0] - a).abs() < 5. && (mouse[1] - b).abs() < 5. {
            detail = Some(point);
        }
        visible += 1;
    }
    row(d, format!("±{radius}  ·  {visible}"), 195., 50., 58.);
    button(d, "−".into(), ZOOM_OUT, false);
    button(d, "+".into(), ZOOM_IN, false);
    button(d, tr(["all", "next", "won", "locked"][filter], vec![]), FILTER, filter > 0);
    use std::cmp::Ordering::*;
    for (i, (key, order)) in [("next", Equal), ("won", Less), ("locked", Greater)].into_iter().enumerate() {
        let y = 95. + i as f32 * 13.;
        rect(d, 195., y, 6., 6., DARK);
        rect(d, 195.5, y + 0.5, 5., 5., step_color(order));
        row(d, tr(key, vec![]), 204., y + 0.5, 50.);
    }
    rect(d, 90., 150., 164., 28., DARK);
    rect(d, 91., 151., 162., 26., GREY);
    if let Some(p) = detail {
        let at = &p["xyz"];
        row(d, p["label"].as_str().unwrap_or("").to_string(), 95., 155., 154.);
        row(d, format!("XYZ  {}  {}  {}", at[0], at[1], at[2]), 95., 166., 154.);
    } else {
        row(d, card["xyz"].as_str().map_or_else(|| tr("overworld", vec![]), str::to_owned), 95., 161., 154.);
    }
}

/// The colour of a journey's step against the next one: beaten, next, ahead.
fn step_color(order: std::cmp::Ordering) -> u32 {
    match order {
        std::cmp::Ordering::Less => 0xff44cc44,
        std::cmp::Ordering::Equal => 0xffffc34f,
        std::cmp::Ordering::Greater => 0xff8c8c8c,
    }
}

fn options(card: &Value) -> (usize, usize) {
    (
        card["zoom"].as_u64().unwrap_or(0).min(3) as usize,
        card["filter"].as_u64().unwrap_or(0).min(3) as usize,
    )
}

const ROWS: usize = 10;
fn kind_color(kind: Option<u64>) -> u32 {
    if !cobblemon::league_api::settings().leagueTypeColors {
        return 0xffd9e4ec;
    }
    super::roaming::KINDS.get(kind.unwrap_or(0) as usize).map_or(0xffd9e4ec, |k| k.color)
}

/// One line of the list: name when beaten, kind, level and times beaten.
struct Line {
    name: Option<String>,
    kind: usize,
    level: u64,
    times: u64,
}
fn lines(card: &Value) -> Vec<Line> {
    use super::roaming;
    let kinds = roaming::KINDS.len();
    let filter = card["kind"].as_u64().unwrap_or(0) as usize;
    let only = card["only"] == true;
    let mut times = std::collections::HashMap::new();
    let mut all = vec![];
    for b in card["beaten"].as_array().into_iter().flatten() {
        match b[0].as_u64() {
            Some(i) => drop(times.insert(i as usize, b[1].as_u64().unwrap_or(1))),
            None => all.push(Line { name: b[0].as_str().map(str::to_string), kind: b[3].as_u64().unwrap_or(0) as usize % kinds, level: b[2].as_u64().unwrap_or(1), times: b[1].as_u64().unwrap_or(1) }),
        }
    }
    let shown = |i: &usize| card["builtIn"] != false || times.contains_key(i);
    all.extend((0..roaming::BUILT_IN).filter(shown).map(|i| {
        let n = times.get(&i).copied().unwrap_or(0);
        Line { name: (n > 0).then(|| roaming::built_in_name(i)), kind: i % kinds, level: u64::from(roaming::built_in_level(i)), times: n }
    }));
    all.retain(|l| (filter == 0 || l.kind == filter - 1) && (!only || l.times > 0));
    all.sort_by_key(|l| l.level);
    all
}

type Rect<'a> = dyn Fn(&mut dyn DrawContext, f32, f32, f32, f32, u32) + 'a;
type Row<'a> = dyn Fn(&mut dyn DrawContext, String, f32, f32, f32) + 'a;
type Tr<'a> = dyn Fn(&str, Vec<Text>) -> String + 'a;

fn draw_list(card: &Value, d: &mut dyn DrawContext, rect: &Rect, row: &Row, button: &Button, tr: &Tr) {
    let all = lines(card);
    let pages = all.len().div_ceil(ROWS).max(1);
    let page = (card["page"].as_u64().unwrap_or(0) as usize).min(pages - 1);
    let kinds = super::roaming::KINDS;
    let filter = card["kind"].as_u64().unwrap_or(0) as usize;
    let kind = if filter == 0 { tr("all", vec![]) } else { tr(&format!("kind.{}", kinds[(filter - 1) % kinds.len()].id), vec![]) };
    let only = card["only"] == true;
    button(d, "−".into(), PREVIOUS, false);
    button(d, "+".into(), NEXT, false);
    button(d, kind, KIND, filter > 0);
    button(d, tr(if only { "won" } else { "everyone" }, vec![]), ONLY, only);
    row(d, format!("{} / {pages}", page + 1), 106., 51., 34.);
    let symbols = cobblemon::league_api::settings().leagueTypeSymbols;
    for (i, l) in all.iter().skip(page * ROWS).take(ROWS).enumerate() {
        let k = &kinds[l.kind];
        let y = 62. + i as f32 * 11.8;
        rect(d, 90., y, 164., 11.3, DARK);
        rect(d, 93., y + 0.5, 160.5, 10.3, if l.times > 0 { 0xff686868 } else { GREY });
        rect(d, 90.5, y + 0.5, 2.5, 10.3, kind_color(Some(l.kind as u64)));
        let title = tr(&format!("kind.{}", k.id), vec![]);
        row(d, if symbols { format!("[{}] {title}", k.symbol) } else { title }, 96., y + 3., 48.);
        row(d, l.name.clone().unwrap_or_else(|| "???".into()), 147., y + 3., 58.);
        row(d, tr("level", vec![Text::literal(l.level.to_string())]), 208., y + 3., 24.);
        if l.times > 0 {
            row(d, format!("✓ {}", l.times), 235., y + 3., 17.);
        }
    }
}

/// The journey as a winding path, twelve steps a line.
fn node(i: usize) -> (f32, f32) {
    let (line, at) = (i / 12, i % 12);
    let at = if line % 2 == 0 { at } else { 11 - at };
    (92. + at as f32 * 13.8, 50. + line as f32 * 13.)
}
fn draw_path(card: &Value, d: &mut dyn DrawContext, rect: &Rect, row: &Row, tr: &Tr, [mx, my]: [f32; 2]) {
    let done = card["done"].as_u64().unwrap_or(0) as usize;
    let start = card["pathStart"].as_u64().unwrap_or(0) as usize;
    let steps = card["path"].as_array().cloned().unwrap_or_default();
    let mut hint = None;
    for (i, step) in steps.iter().enumerate() {
        let (x, y) = node(i);
        if i > 0 {
            let (a, b) = node(i - 1);
            rect(d, x.min(a) + 3., y.min(b) + 3., (x - a).abs().max(1.), (y - b).abs().max(1.), DARK);
        }
        let index = start + i;
        rect(d, x, y, 7., 7., DARK);
        rect(d, x + 0.5, y + 0.5, 6., 6., step_color(index.cmp(&done)));
        if (x..x + 7.).contains(&mx) && (y..y + 7.).contains(&my) || hint.is_none() && index == done {
            let name = step[0].as_str().filter(|s| !s.is_empty()).unwrap_or("???");
            hint = Some(format!("{}  {name}  ·  {}", index + 1, tr("level", vec![Text::literal(step[1].to_string())])));
        }
    }
    rect(d, 90., 158., 164., 16., DARK);
    rect(d, 91., 159., 162., 14., GREY);
    row(d, hint.unwrap_or_else(|| tr("complete", vec![])), 95., 163.5, 154.);
}

fn project(p: &Value, done: u64, zoom: usize, filter: usize) -> Option<(f32, f32)> {
    let stage = p["stage"].as_u64().unwrap_or(0);
    if p["roam"] == true {
        // Wanderers belong to no step: only "all" and "beaten" can show them.
        if !(filter == 0 || filter == 2 && p["beaten"] == true) {
            return None;
        }
    } else if !match filter {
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
    (x.abs() <= 1. && z.abs() <= 1.).then_some((140. + 46. * x as f32, 97. + 46. * z as f32))
}

pub(super) fn click(card: &mut Value, size: [f32; 2], mouse: [f32; 2]) -> bool {
    let [x, y, k] = frame(size);
    let at = [(mouse[0] - x) / k, (mouse[1] - y) / k];
    if let Some(i) = (0..TABS.len()).find(|&i| hovered(at, tab_rect(i))) {
        card["map"] = Value::Bool(i == 1);
        card["tab"] = if i > 1 { Value::from(TABS[i]) } else { Value::Null };
        return true;
    }
    match tab_of(card) {
        1 => {
            let (z, f) = options(card);
            if hovered(at, ZOOM_OUT) {
                card["zoom"] = Value::from(z.saturating_sub(1));
            } else if hovered(at, ZOOM_IN) {
                card["zoom"] = Value::from((z + 1).min(3));
            } else if hovered(at, FILTER) {
                card["filter"] = Value::from((f + 1) % 4);
            }
        }
        2 => {
            let pages = lines(card).len().div_ceil(ROWS).max(1) as u64;
            let page = card["page"].as_u64().unwrap_or(0).min(pages - 1);
            if hovered(at, PREVIOUS) {
                card["page"] = Value::from((page + pages - 1) % pages);
            } else if hovered(at, NEXT) {
                card["page"] = Value::from((page + 1) % pages);
            } else if hovered(at, KIND) {
                card["kind"] = Value::from((card["kind"].as_u64().unwrap_or(0) + 1) % (super::roaming::KINDS.len() as u64 + 1));
                card["page"] = Value::from(0);
            } else if hovered(at, ONLY) {
                card["only"] = Value::Bool(card["only"] != true);
                card["page"] = Value::from(0);
            }
        }
        _ => {}
    }
    hovered(at, [0., 0., BASE[0], BASE[1]]) && !hovered(at, EXIT)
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
fn list_hides_unbeaten_names_and_turns_pages() {
    let mut c = serde_json::json!({"beaten":[[5,2],["Ana",1,12,2]],"builtIn":true});
    let all = lines(&c);
    assert_eq!(all.len(), super::roaming::BUILT_IN + 1);
    assert_eq!(all.iter().filter(|l| l.name.is_some()).count(), 2);
    let mid = |[x, y, w, h]: [f32; 4]| [x + w / 2., y + h / 2.];
    assert!(click(&mut c, BASE, mid(tab_rect(2))));
    assert_eq!(c["tab"], "list");
    assert!(click(&mut c, BASE, mid(PREVIOUS)));
    assert_eq!(c["page"].as_u64().unwrap() as usize, all.len().div_ceil(ROWS) - 1);
    assert!(click(&mut c, BASE, mid(ONLY)));
    assert_eq!((lines(&c).len(), c["page"].as_u64()), (2, Some(0)));
    assert!(click(&mut c, BASE, mid(KIND)));
    assert_eq!(lines(&c).len(), 0);
    assert!(click(&mut c, BASE, mid(tab_rect(3))));
    assert_eq!(c["tab"], "path");
    assert!(click(&mut c, BASE, mid(tab_rect(0))));
    assert!(c["tab"].is_null() && c["map"] == false);
    let roam = serde_json::json!({"roam":true,"beaten":false,"dx":1,"dz":1});
    assert!(project(&roam, 0, 0, 0).is_some() && project(&roam, 0, 0, 1).is_none() && project(&roam, 0, 0, 2).is_none());
    for i in 1..96 {
        let ((a, b), (x, y)) = (node(i - 1), node(i));
        assert!((a - x).abs() + (b - y).abs() < 14. && x + 7. < 254. && y + 7. < 158.);
    }
}

#[test]
fn radar_filters_zoom_and_screen_scale() {
    let p = serde_json::json!({"stage":4,"dx":32,"dz":-32});
    assert_eq!(project(&p, 4, 1, 1), Some((186., 51.)));
    assert_eq!(project(&p, 4, 2, 0), None);
    assert_eq!(project(&p, 4, 0, 2), None);
    assert!(project(&p, 5, 0, 2).is_some() && project(&p, 3, 0, 3).is_some());
    let mut c = serde_json::json!({});
    let mid = |[x, y, w, h]: [f32; 4]| [x + w / 2., y + h / 2.];
    assert!(click(&mut c, BASE, mid(tab_rect(1))));
    assert_eq!(c["map"], true);
    assert!(click(&mut c, BASE, mid(ZOOM_IN)));
    assert!(click(&mut c, BASE, mid(FILTER)));
    assert_eq!(options(&c), (1, 1));
    // The same button in a window too small for the full size, and the way out.
    let [x, y, k] = frame([320., 180.]);
    let [a, b] = mid(ZOOM_IN);
    assert!(click(&mut c, [320., 180.], [x + a * k, y + b * k]));
    assert_eq!(options(&c), (2, 1));
    assert!(!click(&mut c, BASE, mid(EXIT)));
}
