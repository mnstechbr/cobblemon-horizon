//! Plates over the fighters in the world, and the experience earned once a battle ends.
use super::*;
use cobblemon::battle_api::ui::text;
use mod_api::{BlockEntityDrawContext, RenderTypeRef};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const FULL: i32 = 1;
const COMPACT: i32 = 2;

/// Each channel of an RGB colour at `percent` of its value.
fn dim(rgb: u32, percent: i32) -> u32 {
    let p = percent.clamp(0, 100) as u32;
    [16, 8, 0].into_iter().fold(0, |out, sh| out | ((((rgb >> sh) & 0xff) * p / 100) << sh))
}

fn ratio(mon: &Value) -> f32 {
    let max = mon["maxhp"].as_f64().unwrap_or(1.).max(1e-6);
    (mon["hp"].as_f64().unwrap_or(0.) / max).clamp(0., 1.) as f32
}

/// The player's own Pokémon show exact HP, every other one the percentage the battle tiles show.
fn amount(mon: &Value) -> String {
    if mon["flat"] == true {
        format!("{}/{}", mon["hp"].as_u64().unwrap_or(0), mon["maxhp"].as_u64().unwrap_or(0))
    } else {
        format!("{}%", (ratio(mon) * 100.).ceil() as u32)
    }
}

fn status(mon: &Value) -> Option<(&'static str, u32)> {
    Some(match mon["status"].as_str()? {
        "brn" => ("BRN", 0xff8a50),
        "par" => ("PAR", 0xffe066),
        "psn" | "tox" => ("PSN", 0xc87bff),
        "slp" => ("SLP", 0xb8c4d6),
        "frz" => ("FRZ", 0x8fe3ff),
        _ => return None,
    })
}

/// Draws one plate in font pixels, y down, centred on x 0 and ending near y 9.
pub(crate) fn plate(
    draw: &mut dyn BlockEntityDrawContext,
    mon: &Value,
    back: Option<RenderTypeRef>,
    white: RenderTypeRef,
) -> Result<(), String> {
    let cfg = cobblemon::battle_api::config::get();
    let light = cfg.battlePlateBrightness;
    let err = |e: mod_api::text::TextFormError| format!("{e:?}");
    let mut name = Text::translate(
        format!("cobblemon.species.{}.name", mon["species"].as_str().unwrap_or("")),
        vec![],
    );
    if cfg.battlePlates != COMPACT {
        name = name.append(Text::literal(" ")).append(Text::translate(
            "cobblemon.label.lv",
            vec![Text::literal(mon["level"].as_u64().unwrap_or(0).to_string())],
        ));
    }
    let (name_w, hp) = (draw.text_width(&name).map_err(err)?, Text::literal(amount(mon)));
    let hp_w = draw.text_width(&hp).map_err(err)?;
    let mark = status(mon).filter(|_| cfg.battlePlates == FULL);
    // Full: name, bar and a row of numbers. Compact: name and number on one row over the bar. Simple: the name.
    let (width, top) = match cfg.battlePlates {
        FULL => (name_w.max(60.), -14.),
        COMPACT => ((name_w + hp_w + 6.).max(60.), -5.),
        _ => (name_w, 0.),
    };
    let left = -width / 2.;
    let mut quad = |ty, [x, y, w, h]: [f32; 4], z: f32, rgb| {
        let corners = [[x, y, z], [x, y + h, z], [x + w, y + h, z], [x + w, y, z]];
        draw.textured_quad(ty, corners, [[0., 0.], [0., 1.], [1., 1.], [1., 0.]], rgb);
    };
    if let Some(ty) = back {
        quad(ty, [left - 2., top - 1., width + 4., 10. - top], -0.01, 0xffffff);
    }
    if matches!(cfg.battlePlates, FULL | COMPACT) {
        let full = ratio(mon);
        let y = top + 10.;
        let color = if full > 0.5 { 0x5ee07a } else if full > 0.2 { 0xffd24a } else { 0xff5a5a };
        quad(white, [left, y, width, 3.], -0.007, dim(0x303036, light));
        if full > 0. {
            quad(white, [left, y, width * full, 3.], -0.004, dim(color, light));
        }
    }
    let mut write = |t: &Text, x: f32, y: f32, rgb| draw.text(t, [x, y], dim(rgb, light), false, None).map(|_| ()).map_err(err);
    match cfg.battlePlates {
        FULL => {
            write(&name, -name_w / 2., top, 0xffffff)?;
            write(&hp, left + width - hp_w, top + 14., 0xffffff)?;
            if let Some((tag, rgb)) = mark {
                write(&Text::literal(tag), left, top + 14., rgb)?;
            }
        }
        COMPACT => {
            write(&name, left, top, 0xffffff)?;
            write(&hp, left + width - hp_w, top, 0xffffff)?;
        }
        _ => write(&name, -name_w / 2., 0., 0xffffff)?,
    }
    Ok(())
}

static GAINS: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
const SHOWN: Duration = Duration::from_secs(6);

pub(crate) fn gained(rows: &Value) {
    if rows.as_array().is_some_and(|r| !r.is_empty()) {
        *GAINS.lock().unwrap() = Some((Instant::now(), rows.clone()));
    }
}

/// One line per Pokémon that earned experience, for a few seconds after the battle.
pub(crate) fn summary(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    let mut gains = GAINS.lock().unwrap();
    if gains.as_ref().is_some_and(|(at, _)| at.elapsed() >= SHOWN) {
        *gains = None;
    }
    let Some((_, rows)) = gains.as_ref() else { return };
    if !cobblemon::battle_api::config::get().battleXpSummary {
        return;
    }
    let mut lines = vec![label("xp.title", vec![])];
    lines.extend(rows.as_array().into_iter().flatten().take(6).map(xp_line));
    let widest = lines.iter().map(|l| host.text_width(l).unwrap_or(1)).max().unwrap_or(1) as f32;
    let [w, h] = d.size();
    let (x, y) = ((w - widest) / 2., h * 0.14);
    metal_box(d, [x - 5., y - 4., widest + 10., lines.len() as f32 * 11. + 6.], panel_background());
    for (i, l) in lines.into_iter().enumerate() {
        text(d, l, x, y + i as f32 * 11., 1., 1., true, None);
    }
}

fn xp_line(row: &Value) -> Text {
    let n = |i: usize| row[i].as_u64().unwrap_or(0);
    let name = Text::translate(format!("cobblemon.species.{}.name", row[0].as_str().unwrap_or("")), vec![]);
    let line = label("xp.row", vec![name, Text::literal(n(1).to_string())]);
    if n(3) > n(2) {
        line.append(Text::literal(" · ")).append(label(
            "xp.level",
            vec![Text::literal(n(2).to_string()), Text::literal(n(3).to_string())],
        ))
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plates_never_show_exact_hp_of_others() {
        assert_eq!(amount(&json!({"hp":12,"maxhp":40,"flat":true})), "12/40");
        assert_eq!(amount(&json!({"hp":0.301,"maxhp":1,"flat":false})), "31%");
        assert_eq!(amount(&json!({"hp":0.001,"maxhp":1,"flat":false})), "1%");
        assert_eq!(ratio(&json!({"hp":0,"maxhp":0})), 0.);
    }

    #[test]
    fn brightness_scales_every_channel() {
        assert_eq!(dim(0xff8040, 100), 0xff8040);
        assert_eq!(dim(0xff8040, 50), 0x7f4020);
        assert_eq!(dim(0xffffff, 0), 0);
    }
}
