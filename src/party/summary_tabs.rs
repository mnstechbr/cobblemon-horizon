//! The summary's Stats tab (StatWidget: stats, IVs, EVs and other-stat bars) and Marks tab (MarksWidget with its
//! MarksScrollingWidget), drawn at Cobblemon's coordinates; `x`, `y` are the tab's top left (summary x + 77, y + 12).
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;

use crate::battle::ui::{argb, blit, hovered, style, text};

const WHITE: &str = "#FFFFFF";
const GREY: &str = "#8F8F8F";
const BLUE: &str = "#548BFB";
const RED: &str = "#FB5454";

// ---- Stats ----------------------------------------------------------------------------------------------------

/// StatWidget.statOptions: RIDE only for a form with riding behaviours (the client view's `ride`).
pub fn stat_options(m: &Value) -> &'static [&'static str] {
    if m["ride"].is_array() { &["stats", "ivs", "evs", "ride", "other"] } else { &["stats", "ivs", "evs", "other"] }
}
/// STAT_TAB_WIDTH_6 / STAT_TAB_WIDTH_5 and the bar's start x, by whether the form has riding behaviours.
fn tab_bar(m: &Value) -> (f32, f32) {
    if m["ride"].is_array() { (23.0, 22.0) } else { (31.0, 24.0) }
}
const MARKER_WIDTH: f32 = 8.0;
/// RIDE_ICON_SIZE at SCALE.
const RIDE_ICON: f32 = 16.0;

/// The hexagon's six labels clockwise from the top: HP, Atk, Def, Speed, Sp.Def, Sp.Atk, as indexes into the
/// [hp, atk, def, spa, spd, spe] arrays, with their lang keys.
const HEX: [(usize, &str, f32, f32); 6] = [
    (0, "hp", 67.0, 10.5),
    (1, "atk", 122.0, 42.5),
    (2, "def", 122.0, 93.5),
    (5, "speed", 67.0, 124.5),
    (4, "sp_def", 12.0, 93.5),
    (3, "sp_atk", 12.0, 42.5),
];
/// pentagonVerticesOffset, clockwise from the top (RidingStat order).
const PENTAGON: [(f32, f32); 5] = [(67.0, 10.5), (123.0, 47.5), (103.0, 112.5), (31.0, 112.5), (11.0, 47.5)];
/// RidingStat's flavour colours (SPICY, DRY, SWEET, SOUR, BITTER) in RidingStat order.
const RIDE_COLOURS: [&str; 5] = ["#FA795E", "#65AFF3", "#FF82CF", "#F3D465", "#77C96A"];

fn arr(m: &Value, k: &str) -> [f32; 6] {
    let mut out = [0.0; 6];
    for (o, v) in out.iter_mut().zip(m[k].as_array().into_iter().flatten()) {
        *o = v.as_f64().unwrap_or(0.0) as f32;
    }
    out
}

fn centred(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32, scale: f32) {
    let w = host.text_width(&t).map_or(0.0, |w| w as f32);
    text(d, t, x, y, scale, 1.0, true, Some(w));
}

fn coloured(t: Text, c: &str, bold: bool) -> Text {
    t.with_style(style(bold, false, Some(c)))
}

/// drawStatPolygon: a triangle from the centre to each pair of neighbouring vertices, 60% opaque; six sides (the
/// centre 48 below the top vertex) or five (49 below).
fn polygon(d: &mut dyn DrawContext, x: f32, y: f32, ratios: &[f32], rgb: u32) {
    let sides = ratios.len();
    if !(5..=6).contains(&sides) {
        return;
    }
    let top = y + 22.0;
    let (cx, cy) = (x + 67.0, top + if sides > 5 { 48.0 } else { 49.0 });
    let radius = cy - top;
    let v: Vec<[f32; 2]> = (0..sides)
        .map(|i| {
            let a = (-90.0 + 360.0 / sides as f32 * i as f32).to_radians();
            let r = ratios[i].clamp(5.0 / radius, 1.0) * radius;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect();
    for i in 0..sides {
        let n = v[(i + 1) % sides];
        d.quad([v[i], [cx, cy], n, n], argb(rgb, 0.6));
    }
}

fn labels_hovered(offsets: &[(f32, f32)], x: f32, y: f32, mouse: [f32; 2]) -> bool {
    offsets.iter().any(|&(ox, oy)| {
        (x + ox - 12.0..=x + ox + 12.0).contains(&mouse[0]) && (y + oy - 1.0..=y + oy + 10.0).contains(&mouse[1])
    })
}

/// StatWidget.centerHovered: 30 pixels around the widget's middle.
pub fn center_hovered(x: f32, y: f32, mouse: [f32; 2]) -> bool {
    let (cx, cy) = ((x + 67.0).floor(), (y + 74.0).floor());
    let (mx, my) = (mouse[0].floor(), mouse[1].floor());
    (cx - 30.0..=cx + 30.0).contains(&mx) && (cy - 30.0..=cy + 30.0).contains(&my)
}

/// The number of riding behaviours the Ride page cycles through.
pub fn ride_styles(m: &Value) -> usize {
    m["ride"].as_array().map_or(0, Vec::len)
}

pub fn draw_stats(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, tab: usize, ride: usize, page: usize, x: f32, y: f32, mouse: [f32; 2]) {
    let options = stat_options(m);
    let tab = tab.min(options.len() - 1);
    let option = options[tab];
    let base = if option == "other" { "summary/summary_stats_other_base" } else { "summary/summary_stats_chart_base" };
    blit(d, base, [0.0, 0.0, 134.0, 148.0], [x, y, 134.0, 148.0], 0xFFFFFFFF);
    if option == "other" {
        // universalFeatures (Friendship, Fullness) then the species' bar features, four to a page (featureBars).
        let bars = other_bars(m);
        let first = page.min(other_pages(m) - 1) * OTHER_PER_PAGE;
        for (i, b) in bars.iter().skip(first).take(OTHER_PER_PAGE).enumerate() {
            let y = y + 15.0 + 29.0 * i as f32;
            match b["name"].as_str().unwrap_or("") {
                "friendship" => {
                    let friendship = m["friendship"].as_u64().unwrap_or(0) as u32;
                    let rgb = if friendship >= 160 { 0xFF4766 } else { 0xFF8FA3 }; // (1, 0.28, 0.4) / (1, 0.56, 0.64)
                    bar(host, d, "cobblemon.ui.stats.friendship", "friendship", friendship, 255, |_| rgb, x + 9.0, y);
                }
                "fullness" => {
                    let fullness = m["fullness"].as_u64().unwrap_or(0) as u32;
                    let max = m["maxFullness"].as_u64().unwrap_or(1) as u32;
                    bar(host, d, "cobblemon.ui.stats.fullness", "fullness", fullness, max, fullness_rgb, x + 9.0, y);
                }
                _ => {
                    let rgb = b["rgb"].as_u64().unwrap_or(0xFFFFFF) as u32;
                    let (label, overlay) = (b["label"].as_str().unwrap_or(""), b["overlay"].as_str().unwrap_or("generic"));
                    bar(host, d, label, overlay, b["value"].as_i64().unwrap_or(0).max(0) as u32, b["max"].as_u64().unwrap_or(100) as u32, |_| rgb, x + 9.0, y);
                }
            }
        }
        if bars.len() > OTHER_PER_PAGE {
            blit(d, "summary/summary_stats_other_sidebars", [0.0, 0.0, 134.0, 115.0], [x, y + 13.0, 134.0, 115.0], 0xFFFFFFFF);
            for right in [false, true] {
                let r = other_arrow_rect(x, y, right);
                let v = if hovered(mouse, r) { 14.0 } else { 0.0 };
                let tex = if right { "summary/summary_stats_other_sidebar_arrow_right" } else { "summary/summary_stats_other_sidebar_arrow_left" };
                blit(d, tex, [0.0, v, 14.0, 14.0], r, 0xFFFFFFFF);
            }
        }
    } else if option == "ride" {
        draw_ride(host, d, m, ride, x, y, mouse);
    } else {
        blit(d, "summary/summary_stats_chart", [0.0, 0.0, 166.0, 192.0], [x + 25.5, y + 22.0, 83.0, 96.0], 0xFFFFFFFF);
        let (stats, ivs, evs) = (arr(m, "stats"), arr(m, "ivs"), arr(m, "evs"));
        let pick = |a: [f32; 6], div: f32| HEX.map(|(i, ..)| a[i] / div);
        match option {
            "stats" => polygon(d, x, y, &pick(stats, 400.0), 0x32D7FF),
            "ivs" => polygon(d, x, y, &pick(ivs, 31.0), 0xD864FF),
            _ => polygon(d, x, y, &pick(evs, 252.0), 0xFFFF64),
        }
        let hover = labels_hovered(&HEX.map(|(_, _, ox, oy)| (ox, oy)), x, y, mouse);
        let nature = super::nature_stats(m["nature"].as_str().unwrap_or(""));
        let (hp, maxhp) = (m["hp"].as_u64().unwrap_or(0), m["maxhp"].as_u64().unwrap_or(0));
        for (i, key, ox, oy) in HEX {
            let label = match option {
                "ivs" if hover => Text::literal(format!("{}/31", ivs[i] as u32)),
                "evs" if hover => Text::literal(format!("{}/252", evs[i] as u32)),
                _ => Text::translate(format!("cobblemon.ui.stats.{key}"), vec![]),
            };
            let colour = match nature {
                Some((up, _)) if option == "stats" && up == i => RED,
                Some((_, down)) if option == "stats" && down == i => BLUE,
                _ => WHITE,
            };
            centred(host, d, coloured(label, colour, true), x + ox, y + oy, 0.5);
            let value = match option {
                "stats" if i == 0 => format!("{hp} / {maxhp}"),
                "stats" => format!("{}", stats[i] as u32),
                "ivs" if hover => format!("{}%", (ivs[i] / 31.0 * 100.0).floor()),
                "ivs" => format!("{}", ivs[i] as u32),
                _ if hover => format!("{}%", (evs[i] / 252.0 * 100.0).floor()),
                _ => format!("{}", evs[i] as u32),
            };
            centred(host, d, Text::literal(value), x + ox, y + oy + 5.5, 0.5);
        }
        if option == "stats" {
            if let Some((up, down)) = nature {
                for (stat, tex) in [(up, "summary/summary_stats_icon_increase"), (down, "summary/summary_stats_icon_decrease")] {
                    let (ox, oy) = match stat {
                        0 => (65.0, 6.0),
                        3 => (10.0, 38.0),
                        1 => (120.0, 38.0),
                        4 => (10.0, 89.0),
                        2 => (120.0, 89.0),
                        _ => (65.0, 120.0),
                    };
                    blit(d, tex, [0.0, 0.0, 8.0, 6.0], [x + ox, y + oy, 4.0, 3.0], 0xFFFFFFFF);
                }
            }
        }
    }
    // Stat type select bar.
    let (start, width) = tab_bar(m);
    let start = x + start;
    for (i, o) in options.iter().enumerate() {
        let key = if *o == "stats" { "cobblemon.ui.stats".to_string() } else { format!("cobblemon.ui.stats.{o}") };
        let c = if i == tab { WHITE } else { GREY };
        centred(host, d, coloured(Text::translate(key, vec![]), c, true), start + width * i as f32, y + 143.0, 0.5);
    }
    let mx = start + tab as f32 * width - MARKER_WIDTH / 4.0;
    blit(d, "summary/summary_stats_tab_marker", [0.0, 0.0, 8.0, 4.0], [mx, y + 140.0, 4.0, 2.0], 0xFFFFFFFF);
}

/// The Ride page: the selected behaviour's RidingStat pentagon (getRideStat: each range's start plus the boost),
/// its style icon with a tooltip, and the labels (stat over range end and boost percent while hovered).
fn draw_ride(host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, ride: usize, x: f32, y: f32, mouse: [f32; 2]) {
    let Some(styles) = m["ride"].as_array().filter(|a| !a.is_empty()) else { return };
    let sel = &styles[ride.min(styles.len() - 1)];
    let style_name = sel["style"].as_str().unwrap_or("land");
    let key = sel["key"].as_str().unwrap_or("horse");
    let switch = styles.len() > 1 && center_hovered(x, y, mouse);
    let tex = if switch { "summary/summary_stats_chart_pentagon_highlight" } else { "summary/summary_stats_chart_pentagon" };
    blit(d, tex, [0.0, 0.0, 186.0, 176.0], [x + 20.5, y + 22.0, 93.0, 88.0], 0xFFFFFFFF);
    // (70, 235/225, 195) clamps to (70, 255, 195).
    let rgb = match (style_name, switch) {
        ("air", true) => 0x46FFC3,
        ("air", false) => 0x28CDA5,
        ("liquid", true) => 0x5FA5FF,
        ("liquid", false) => 0x4187FF,
        (_, true) => 0xFFC31E,
        (_, false) => 0xFFA500,
    };
    let ranges: Vec<[f32; 2]> = (0..5)
        .map(|i| [sel["stats"][i][0].as_f64().unwrap_or(0.0) as f32, sel["stats"][i][1].as_f64().unwrap_or(0.0) as f32])
        .collect();
    // RidingBehaviourSettings.calculate(stat, getRideBoost): the range's start plus the boost, at most its end.
    let boost = |i: usize| m["rideBoosts"][i].as_f64().unwrap_or(0.0) as f32;
    let stat = |i: usize| (ranges[i][0] + boost(i)).min(ranges[i][1]);
    // getMaxRideBoost: the widest range of the stat over all the form's behaviours.
    let max_boost = |i: usize| styles.iter().map(|s| (s["stats"][i][1].as_f64().unwrap_or(0.0) - s["stats"][i][0].as_f64().unwrap_or(0.0)) as f32).fold(0.0, f32::max);
    polygon(d, x, y, &(0..5).map(|i| stat(i) / 100.0).collect::<Vec<_>>(), rgb);
    let icon = [x + 59.0, y + 62.5, RIDE_ICON, RIDE_ICON];
    blit(d, &format!("summary/icon_ride_{style_name}_{key}"), [0.0, 0.0, 32.0, 32.0], icon, 0xFFFFFFFF);
    let hover = labels_hovered(&PENTAGON, x, y, mouse);
    for (i, (ox, oy)) in PENTAGON.into_iter().enumerate() {
        let label = if hover {
            coloured(Text::literal(format!("{}/{}", stat(i).floor(), ranges[i][1])), WHITE, false)
        } else {
            let name = super::RIDE_STATS[i].to_lowercase();
            coloured(Text::translate(format!("cobblemon.ui.stats.ride.{name}"), vec![]), RIDE_COLOURS[i], true)
        };
        centred(host, d, label, x + ox, y + oy, 0.5);
        let value = if hover { format!("+{}%", (boost(i) / max_boost(i) * 100.0).floor()) } else { format!("{}", stat(i).floor()) };
        centred(host, d, Text::literal(value), x + ox, y + oy + 5.5, 0.5);
    }
    if hovered(mouse, icon) {
        let t = Text::translate(format!("cobblemon.ui.ride_style.{style_name}.{key}"), vec![]);
        let line = Text::translate("%s | %s", vec![t, Text::translate(format!("cobblemon.ui.ride_style.{style_name}"), vec![])]);
        let _ = d.gui_tooltip(&[line], mouse);
    }
}

/// FullnessFeatureRenderer.renderBar: green to a third, yellow to two thirds, then red.
fn fullness_rgb(ratio: f32) -> u32 {
    if ratio <= 0.33 {
        0x78C850 // (120, 200, 80)
    } else if ratio <= 0.66 {
        0xF0C841 // (240, 200, 65)
    } else {
        0xE65041 // (230, 80, 65)
    }
}

/// StatWidget.OTHER_STAT_BARS_PER_PAGE.
const OTHER_PER_PAGE: usize = 4;

fn other_bars(m: &Value) -> &[Value] {
    m["featureBars"].as_array().map_or(&[], Vec::as_slice)
}

/// The Other page's page count (switchOtherStatsPage wraps around it).
pub fn other_pages(m: &Value) -> usize {
    other_bars(m).len().div_ceil(OTHER_PER_PAGE).max(1)
}

/// otherStatLeftButton / otherStatRightButton: 14x14 at half scale, at (x - 1, y + 67) and (x + 128, y + 67).
pub fn other_arrow_rect(x: f32, y: f32, right: bool) -> [f32; 4] {
    [if right { x + 128.0 } else { x - 1.0 }, y + 67.0, 7.0, 7.0]
}

/// The Other page's arrow under the mouse (only with more than a page of bars): Some(true) for next.
pub fn other_arrow_at(m: &Value, x: f32, y: f32, mouse: [f32; 2]) -> Option<bool> {
    if other_bars(m).len() <= OTHER_PER_PAGE {
        return None;
    }
    [false, true].into_iter().find(|&r| hovered(mouse, other_arrow_rect(x, y, r)))
}

/// BarSummarySpeciesFeatureRenderer.renderElement from 0 to `max` with the `label` key and `overlay`'s texture; `rgb`
/// colours the bar by its ratio.
fn bar(host: &dyn ClientHost, d: &mut dyn DrawContext, label: &str, overlay: &str, value: u32, max: u32, rgb: impl Fn(f32) -> u32, x: f32, y: f32) {
    let ratio = (value as f32 / max.max(1) as f32).min(1.0);
    blit(d, "summary/summary_stats_other_bar", [0.0, 0.0, 116.0, 24.0], [x, y, 116.0, 24.0], 0xFFFFFFFF);
    d.fill([x + 3.0, y + 13.0, (ratio * 110.0).ceil(), 10.0], argb(rgb(ratio), 1.0));
    blit(d, &format!("summary/summary_stats_{overlay}_overlay"), [0.0, 0.0, 220.0, 20.0], [x + 3.0, y + 13.0, 110.0, 10.0], 0xFFFFFFFF);
    let label = Text::translate(label, vec![]).with_style(style(true, true, None));
    centred(host, d, label, x + 58.0, y + 2.5, 1.0);
    centred(host, d, Text::literal(value.to_string()), x + 9.0, y + 6.0, 0.5);
    centred(host, d, Text::literal(format!("{}%", (ratio * 100.0).floor())), x + 107.0, y + 6.0, 0.5);
}

/// StatWidget.getTabIndexFromPos.
pub fn stat_tab_at(m: &Value, x: f32, y: f32, mouse: [f32; 2]) -> Option<usize> {
    let (start, width) = tab_bar(m);
    let left = x + ((start as i32 + 1) / 2) as f32;
    let top = y + 140.0;
    if !(top..=top + 9.0).contains(&mouse[1]) || mouse[0] < left {
        return None;
    }
    let i = ((mouse[0] - left) / width) as usize;
    (i < stat_options(m).len()).then_some(i)
}

/// MarkingsWidget (x + 29, y + 102 of the summary): six MarkingButtons 7 apart, each a 12-pixel cell of
/// icon_marking_<i> at half scale, its row the state (0 off, 1, 2) and its column lit while hovered.
pub fn marking_rect(x: f32, y: f32, i: usize) -> [f32; 4] {
    [x + 29.0 + 7.0 * i as f32, y + 102.0, 6.0, 6.0]
}

pub fn draw_markings(d: &mut dyn DrawContext, states: [u8; 6], x: f32, y: f32, mouse: [f32; 2]) {
    for (i, st) in states.into_iter().enumerate() {
        let r = marking_rect(x, y, i);
        let u = if hovered(mouse, r) { 12.0 } else { 0.0 };
        blit(d, &format!("summary/icon_marking_{i}"), [u, 12.0 * st as f32, 12.0, 12.0], r, 0xFFFFFFFF);
    }
}

/// The client view's markings.
pub fn markings_of(m: &Value) -> [u8; 6] {
    std::array::from_fn(|i| m["markings"][i].as_u64().unwrap_or(0).min(2) as u8)
}

/// MovesWidget.format: a positive chance as `#.##` rounded up, with a percent sign; else a dash.
pub fn effect_chance(chance: f64) -> String {
    if chance <= 0.0 {
        return "—".into();
    }
    let v = (chance * 100.0).ceil() / 100.0;
    let s = format!("{v:.2}");
    format!("{}%", s.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
#[test]
fn effect_chance_format() {
    assert_eq!(effect_chance(0.0), "—");
    assert_eq!(effect_chance(10.0), "10%");
    assert_eq!(effect_chance(33.333), "33.34%");
}

// ---- Marks ----------------------------------------------------------------------------------------------------

const LIST_X: f32 = 9.0;
const LIST_Y: f32 = 45.0;
const LIST_W: f32 = 119.0;
const LIST_H: f32 = 98.0;
const SLOT: f32 = 16.0;
const SLOT_SPACING: f32 = 3.0;
const ROW_H: f32 = SLOT + SLOT_SPACING;

/// MarksWidget's list: owned marks by sortOrder then id, padded with empty slots to 30 or a whole row of 6.
pub fn mark_slots(m: &Value) -> Vec<Option<&'static super::marks::Mark>> {
    let mut marks: Vec<&super::marks::Mark> =
        m["marks"].as_array().into_iter().flatten().filter_map(|v| super::marks::get(v.as_str()?)).collect();
    marks.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then(a.id.cmp(b.id)));
    let mut out: Vec<Option<&super::marks::Mark>> = marks.into_iter().map(Some).collect();
    while out.len() < 30 || out.len() % 6 != 0 {
        out.push(None);
    }
    out
}

fn rows(slots: usize) -> usize {
    slots.div_ceil(6)
}

/// AbstractSelectionList.getMaxScroll: content height less the list's height and its 4-pixel margin.
pub fn max_scroll(m: &Value) -> f32 {
    (rows(mark_slots(m).len()) as f32 * ROW_H - (LIST_H - 4.0)).max(0.0)
}

/// Each slot's rectangle, its mark, and whether it is in the visible list area.
fn slot_rects(m: &Value, x: f32, y: f32, scroll: f32) -> Vec<([f32; 4], Option<&'static super::marks::Mark>)> {
    let slots = mark_slots(m);
    let scrolling = rows(slots.len()) > 5;
    let left = x + LIST_X + if scrolling { 1.0 } else { 0.0 };
    let spacing = if scrolling { SLOT_SPACING } else { SLOT_SPACING + 1.0 };
    slots
        .chunks(6)
        .enumerate()
        .flat_map(|(r, row)| {
            let top = y + LIST_Y - scroll + r as f32 * ROW_H;
            row.iter().enumerate().map(move |(i, mk)| ([left + (spacing + SLOT) * i as f32, top + SLOT_SPACING, SLOT, SLOT], *mk))
        })
        .collect()
}

/// The mark under the mouse in the list, if any.
pub fn mark_at(m: &Value, x: f32, y: f32, scroll: f32, mouse: [f32; 2]) -> Option<&'static super::marks::Mark> {
    if !hovered(mouse, [x + LIST_X, y + LIST_Y, LIST_W, LIST_H]) {
        return None;
    }
    // getHoveredSlotIndex tests one pixel lower than the slot is drawn.
    slot_rects(m, x, y, scroll).into_iter().find(|(r, _)| hovered(mouse, [r[0], r[1] + 1.0, r[2], r[3]])).and_then(|(_, mk)| mk)
}

/// MarkIcon's big selected-mark slot at the top left.
pub fn selected_icon_hovered(x: f32, y: f32, mouse: [f32; 2]) -> bool {
    hovered(mouse, [x + 12.0, y + 12.0, 16.0, 16.0])
}

pub fn draw_marks(
    host: &dyn ClientHost, d: &mut dyn DrawContext, m: &Value, selected: Option<&str>, scroll: f32, x: f32, y: f32, mouse: [f32; 2],
) {
    blit(d, "summary/summary_marks_base", [0.0, 0.0, 134.0, 148.0], [x, y, 134.0, 148.0], 0xFFFFFFFF);
    let sel = selected.and_then(super::marks::get);
    if let Some(mk) = sel {
        blit(d, mk.texture, [0.0, 0.0, 32.0, 32.0], [x + 12.0, y + 12.0, 16.0, 16.0], 0xFFFFFFFF);
        let desc = Text::translate(mk.description, vec![]);
        for (i, line) in host.text_split(&desc, 170).unwrap_or_default().into_iter().take(4).enumerate() {
            text(d, line, x + 38.0, y + 11.0 + 5.0 * i as f32, 0.5, 1.0, true, None);
        }
    }
    let name = super::client::display_name(m);
    let title = match sel {
        Some(mk) if !mk.title.is_empty() => mk.title(name),
        _ => name,
    };
    centred(host, d, title, x + 67.0, y + 38.0, 0.5);

    let slots = slot_rects(m, x, y, scroll);
    let list = [x + LIST_X, y + LIST_Y, LIST_W, LIST_H];
    let hover = mark_at(m, x, y, scroll, mouse);
    if d.push_clip(list).is_ok() {
        for (r, mk) in &slots {
            if r[1] + r[3] < list[1] || r[1] > list[1] + list[3] {
                continue;
            }
            let lit = mk.is_some() && hover.is_some_and(|h| mk.is_some_and(|k| std::ptr::eq(h, k)));
            blit(d, "summary/summary_mark_slot", [0.0, if lit { SLOT } else { 0.0 }, SLOT, SLOT], *r, 0xFFFFFFFF);
            if let Some(mk) = mk {
                blit(d, mk.texture, [0.0, 0.0, 32.0, 32.0], *r, 0xFFFFFFFF);
            }
        }
        let _ = d.pop_clip();
    }
    // MarksScrollingWidget.renderScrollbar.
    let n = rows(mark_slots(m).len());
    if n > 5 {
        let xl = x + LIST_X + 1.0 + LIST_W - 3.0;
        let max_pos = n as f32 * ROW_H;
        let bar = (LIST_H * LIST_H / max_pos).clamp(32.0, LIST_H - 8.0);
        let max = max_scroll(m).max(1.0);
        let top = (list[1] + scroll * (LIST_H - bar) / max).max(list[1]);
        d.fill([xl, list[1], 3.0, LIST_H], 0xFF4B4B4B);
        d.fill([xl, top, 3.0, bar], 0xFF8D8D8D);
    }
    if let Some(h) = hover {
        let _ = d.gui_tooltip(&[Text::translate(h.name, vec![])], mouse);
    }
}
