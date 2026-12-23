//! Enemy details share BattleOverlay coordinates. Only publicly announced information is shown.
use super::label;
use cobblemon::battle_api::ui::{TYPES, blit, hovered, text};
use mod_api::{ClientHost, DrawContext, Text};
use serde_json::Value;

fn icon(d: &mut dyn DrawContext, i: usize, x: f32, y: f32, size: f32) {
    blit(
        d,
        "types",
        [36.0 * i as f32, 0., 36., 36.],
        [x, y, size, size],
        0xffffffff,
    );
}

fn chart_types(mon: &Value, slot: &Value) -> Vec<usize> {
    kinds(mon, slot)
        .into_iter()
        .filter_map(|ty| TYPES.iter().position(|(kind, _)| *kind == ty))
        .collect()
}

/// The types a Pokémon defends with: those the battle announced, else its form's.
pub(super) fn kinds<'a>(mon: &Value, slot: &'a Value) -> Vec<&'a str> {
    let mut current: Vec<_> = slot["types"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if current.is_empty() {
        let aspects = mon["aspects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if let Some(form) = cobblemon::battle_api::party::form_data(mon["species"].as_str().unwrap_or(""), &aspects)
        {
            current.extend(form.types.iter().map(String::as_str));
        }
    }
    current
}

fn multiplier(attack: &str, defending: &[usize]) -> f64 {
    defending
        .iter()
        .map(|&i| cobblemon::battle_api::strong_ai::mult(attack, TYPES[i].0))
        .product()
}

fn centered(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    t: Text,
    x: f32,
    y: f32,
    w: f32,
    limit: f32,
) {
    let width = host.text_width(&t).unwrap_or(1).max(1) as f32;
    let scale = limit.min((w - 2.) / width);
    text(
        d,
        t,
        (x + (w - width * scale) * 0.5).round(),
        y,
        scale,
        1.,
        true,
        None,
    );
}

fn layout([w, h]: [f32; 2], tile: [f32; 4], mouse: [f32; 2], bottom: f32) -> Option<[f32; 4]> {
    if !hovered(mouse, tile) || h < 115. || w < 150. {
        return None;
    }
    let [x, y, tw, th] = tile;
    let top = bottom.max(y + th) + 1.;
    // Tile and mouse coordinates are already in scaled GUI units.
    let width = tw;
    if width < 120. || width + 4. > w {
        return None;
    }
    let height = (h - 3. - top).min(79.);
    if height < 60. {
        return None;
    }
    Some([
        (x + tw - width).clamp(2., w - width - 2.),
        top,
        width,
        height,
    ])
}

pub(crate) fn draw(
    host: &dyn ClientHost,
    d: &mut dyn DrawContext,
    mon: &Value,
    state: &Value,
    tile: [f32; 4],
    mouse: [f32; 2],
    bottom: f32,
) {
    let Some([x, y, w, h]) = layout(d.size(), tile, mouse, bottom) else {
        return;
    };
    let slot = &state["extras"]["slots"][mon["pnx"].as_str().unwrap_or("")];
    let types = chart_types(mon, slot);
    if types.is_empty() {
        return;
    }
    // Tuck the defensive types into the recess below HP beside the portrait.
    if mon["status"].as_str().unwrap_or("").is_empty() {
        for (i, ty) in types.iter().rev().enumerate() {
            let size = if tile[3] > 30. { 10. } else { 7. };
            icon(
                d,
                *ty,
                tile[0] + 103. - (i + 1) as f32 * size,
                tile[1] + tile[3] - size - 1.,
                size,
            );
        }
    }
    // Pixel bevel and inset cells match the native dark-grey battle frame.
    d.fill([x, y + 1., w, h - 2.], 0xff272729);
    d.fill([x + 1., y, w - 2., h], 0xff272729);
    d.fill([x + 1., y + 1., w - 2., h - 2.], 0xff89898a);
    d.fill([x + 2., y + 2., w - 4., h - 4.], 0xff5e5e61);
    d.fill([x + 3., y + 3., w - 6., 9.], 0xff37373a);
    let has_weakness = TYPES.iter().any(|(kind, _)| multiplier(kind, &types) > 1.);
    let mut head = label("weaknesses", vec![]);
    if !has_weakness {
        head = head.append(Text::literal("  —"));
    }
    text(d, head, x + 6., y + 4., 0.75, 1., true, None);
    let pitch = (w - 6.) / 18.;
    let size = pitch.floor().min(7.);
    for (i, (kind, _)) in TYPES.iter().enumerate() {
        let factor = multiplier(kind, &types);
        let cx = x + 3. + (i as f32 * pitch).floor();
        let cy = y + 13.;
        if factor > 1. {
            let color = if factor > 2. { 0xffff9865 } else { 0xffffde83 };
            d.fill([cx, cy - 1., size, 1.], color);
            let t = Text::literal(if factor > 2. { "4×" } else { "2×" });
            centered(host, d, t, cx - 1., cy + 7., 9., 0.52);
        }
        icon(d, i, cx, cy, size);
        if factor <= 1. {
            d.fill([cx, cy, size, size], 0xc22b2b2e);
        }
    }
    if let Some((line, color)) = super::speed::row(state, mon).filter(|_| y + h + 11. <= d.size()[1]) {
        d.fill([x, y + h + 1., w, 10.], 0xff37373a);
        let line = line.with_style(cobblemon::battle_api::ui::style(false, false, Some(color)));
        centered(host, d, line, x, y + h + 3., w, 0.75);
    }
    let col = (w - 8.) / 2.;
    let left = x + 3.;
    let right = x + 5. + col;
    let top = y + 26.;
    let row = (h - 37.) / 4.;
    let half = (h - 29.) / 2.;
    for (i, k) in ["ability", "item"].iter().enumerate() {
        let sy = top + i as f32 * half;
        d.fill([left, sy, col, 8.], 0xff343437);
        let heading = if *k == "ability" {
            Text::translate("cobblemon.ui.info.ability", vec![])
        } else {
            label("held", vec![])
        };
        centered(host, d, heading, left, sy + 1., col, 0.7);
        d.fill([left, sy + 8., col, half - 9.], 0xff464649);
        let value = slot[*k].as_str().filter(|s| !s.is_empty());
        let name = match value {
            Some(s) if *k == "ability" => Text::translate(
                format!("cobblemon.ability.{}", super::super::wild::effect(s).1),
                vec![],
            ),
            Some(s) => Text::literal(s.to_owned()),
            None => Text::literal("???"),
        };
        centered(
            host,
            d,
            name,
            left,
            sy + 8. + ((half - 15.) / 2.).max(0.),
            col,
            0.74,
        );
    }
    d.fill([right, top, col, 8.], 0xff343437);
    centered(
        host,
        d,
        Text::translate("cobblemon.ui.moves", vec![]),
        right,
        top + 1.,
        col,
        0.7,
    );
    for i in 0..4 {
        let sy = top + 8. + i as f32 * row;
        d.fill([right, sy, col, row - 1.], 0xff464649);
        let id = slot["moves"][i].as_str();
        let mv = id.and_then(cobblemon::battle_api::party::move_data);
        let pad = if let Some(idx) = mv.and_then(|m| TYPES.iter().position(|t| t.0 == m.kind)) {
            icon(d, idx, right + 1., sy + 0.5, (row - 2.).min(9.));
            row
        } else {
            0.
        };
        let name = id.map_or_else(
            || Text::literal("???"),
            |id| Text::translate(format!("cobblemon.move.{id}"), vec![]),
        );
        centered(
            host,
            d,
            name,
            right + pad,
            sy + 1.,
            col - pad,
            ((row - 2.) / 9.).min(0.72),
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icon_strip_keeps_every_type_and_respects_portraits() {
        for (w, h) in [(530., 298.), (320., 180.), (480., 270.)] {
            let tile = [w - 152., 10., 140., 40.];
            assert!(layout([w, h], tile, [15., 20.], 0.).is_none());
            let [x, y, width, height] = layout([w, h], tile, [w - 22., 30.], 0.).unwrap();
            assert_eq!(y, 51.);
            assert_eq!(x + width, w - 12.);
            assert!(y + height <= h);
            assert!(layout([w, h], tile, [x + 4., y + 2.], 0.).is_none());
        }
    }
    #[test]
    fn card_matches_enemy_at_each_resolution_and_gui_scale() {
        for (px, py, zoom) in [
            (1280., 720., 1.),
            (1280., 720., 4.),
            (1920., 1080., 2.),
            (2560., 1440., 3.),
            (3840., 2160., 6.),
        ] {
            let screen = [px / zoom, py / zoom];
            for (tw, th) in [(128., 28.), (140., 40.)] {
                let tile = [screen[0] - tw - 12., 10., tw, th];
                let [x, y, w, h] = layout(screen, tile, [tile[0] + tw - 5., 22.], 0.).unwrap();
                assert_eq!([x, y, w, h], [tile[0], tile[1] + th + 1., tw, 79.]);
                assert_eq!(w * zoom, tile[2] * zoom);
            }
        }
    }
    #[test]
    fn upper_enemy_card_clears_the_lower_enemy_without_moving_its_hitbox() {
        let upper = [386., 10., 128., 28.];
        let bottom = 68.;
        let card = layout([530., 298.], upper, [495., 25.], bottom).unwrap();
        assert_eq!(card, [386., 69., 128., 79.]);
        assert!(layout([530., 298.], upper, [495., 54.], bottom).is_none());
    }

    #[test]
    fn chart_uses_defender_types_and_public_overrides() {
        let mon = serde_json::json!({"species":"pidgey","aspects":[]});
        let types = chart_types(&mon, &Value::Null);
        assert_eq!(multiplier("electric", &types), 2.);
        assert_eq!(multiplier("ground", &types), 0.);
        assert_eq!(multiplier("grass", &types), 0.5);
        let water = chart_types(&mon, &serde_json::json!({"types":["water"]}));
        assert_eq!(multiplier("grass", &water), 2.);
        assert_eq!(multiplier("rock", &water), 1.);
    }
}
