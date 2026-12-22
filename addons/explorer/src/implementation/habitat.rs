//! An opt-in view inside the existing Pokédex. Only the server samples the zone.
use cobblemon::battle_api::ui::{style, text};
use cobblemon::explorer_api::{self as api, Panel as PanelApi, enabled};
use mod_api::{ClientHost, DrawContext, Hand, ServerHost, Text};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

fn tr(key: &str) -> Text {
    Text::translate(key, vec![])
}

// The checkspawn command returns opaque detail IDs. Resolve them through the actual
// member table so a mixed herd is never counted as a solitary spawn.
fn herd_key(name: &str) -> Option<String> {
    static KEYS: std::sync::OnceLock<HashMap<&'static str, String>> = std::sync::OnceLock::new();
    let keys = KEYS.get_or_init(|| {
        api::spawn_details()
            .iter()
            .filter_map(|d| {
                let id = d["n"].as_str()?;
                let mut members = Vec::new();
                let mut alpha = false;
                for member in d["h"].as_array()? {
                    let mut props = member[0].as_str()?.split_whitespace();
                    let species = props.next()?;
                    if !members.contains(&species) {
                        members.push(species);
                    }
                    alpha |= props.any(|v| v == "alpha=true");
                }
                if members.is_empty() {
                    return None;
                }
                let kind = if alpha { "alpha" } else { "herd" };
                Some((id, format!("#{kind}:{}", members.join(","))))
            })
            .collect()
    });
    keys.get(name).cloned()
}

fn display_key(key: &str) -> Text {
    if key.is_empty() {
        return tr("cobblemon.explorer.empty");
    }
    let Some(group) = key.strip_prefix('#') else {
        return tr(key);
    };
    let Some((kind, members)) = group.split_once(':') else {
        return tr("cobblemon.explorer.herd");
    };
    let mut names = members.split(',');
    let first = names.next().unwrap_or_default();
    let mut label = tr(&format!("cobblemon.species.{first}.name"));
    if let Some(second) = names.next() {
        label = label
            .append(Text::literal(" / "))
            .append(tr(&format!("cobblemon.species.{second}.name")));
        let rest = names.count();
        if rest > 0 {
            label = label.append(Text::literal(format!(" +{rest}")));
        }
    }
    let suffix = if kind == "alpha" {
        "cobblemon.explorer.alpha"
    } else {
        "cobblemon.explorer.herd"
    };
    label.append(Text::literal(" · ")).append(tr(suffix))
}

fn tier_label(tier: &str) -> Text {
    match tier {
        "common" | "uncommon" | "rare" | "ultra-rare" | "boss" => {
            tr(&format!("cobblemon.explorer.tier.{tier}"))
        }
        _ => Text::literal(tier),
    }
}

fn percentages(rows: Vec<(String, f64)>) -> Vec<(String, f64)> {
    let mut combined = std::collections::BTreeMap::new();
    for (name, weight) in rows {
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let key = name.strip_prefix('#').and_then(herd_key).unwrap_or(name);
        *combined.entry(key).or_insert(0.) += weight;
    }
    let mut rows: Vec<_> = combined.into_iter().collect();
    let total: f64 = rows.iter().map(|(_, w)| w).sum();
    if !total.is_finite() || total <= 0.0 {
        return vec![];
    }
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (_, w) in &mut rows {
        *w = *w / total * 100.0;
    }
    rows
}

fn bearing([x, y, z]: [f64; 3]) -> Option<(f64, String)> {
    let distance = (x * x + y * y + z * z).sqrt();
    if !distance.is_finite() || distance > 32.0 {
        return None;
    }
    let sector = (x.atan2(-z) / std::f64::consts::FRAC_PI_4).round() as i32;
    let dir = if x.hypot(z) < 0.5 {
        "·"
    } else {
        ["N", "NE", "E", "SE", "S", "SW", "W", "NW"][sector.rem_euclid(8) as usize]
    };
    let height = if y > 2.0 {
        "↑"
    } else if y < -2.0 {
        "↓"
    } else {
        ""
    };
    Some((distance, format!("{dir}{height} {distance:.0}m")))
}

fn pointer([vx, _, vz]: [f64; 3], [x, _, z]: [f64; 3]) -> &'static str {
    if vx.hypot(vz) < 0.001 || x.hypot(z) < 0.5 {
        return "·";
    }
    let angle = (vx * z - vz * x).atan2(vx * x + vz * z);
    let i = (angle / std::f64::consts::FRAC_PI_4).round() as i32;
    ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"][i.rem_euclid(8) as usize]
}

fn radar(host: &dyn ServerHost, level: mod_api::LevelRef, pos: [f64; 3], view: [f64; 3]) -> Value {
    let mut hits = Vec::new();
    for e in level
        .entities_in(host, pos.map(|v| v - 32.0), pos.map(|v| v + 32.0))
        .unwrap_or_default()
    {
        let Some(kind) = e.kind(host).map(|k| k.id(host)) else {
            continue;
        };
        let Some(id) = kind.strip_prefix("cobblemon:") else {
            continue;
        };
        if e.is_alive(host) != Some(true)
            || !e
                .tags(host)
                .is_some_and(|tags| api::wild_candidate(id, e.id(), &tags))
        {
            continue;
        }
        let Some(target) = e.position(host) else {
            continue;
        };
        let delta = std::array::from_fn(|i| target[i] - pos[i]);
        if let Some((dist, label)) = bearing(delta) {
            let label = format!("{} {label}", pointer(view, delta));
            hits.push((
                dist,
                json!([
                    format!("cobblemon.species.{id}.name"),
                    label,
                    e.id(),
                    target
                ]),
            ));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let rows: Vec<_> = hits.into_iter().take(32).map(|p| p.1).collect();
    json!([["32 m", rows]])
}

pub(super) fn survey(host: &dyn ServerHost, player: u128, mode: &str) -> Option<Value> {
    let entity = host.player(player)?.entity();
    let living = host.living(entity)?;
    if ![Hand::Main, Hand::Off].into_iter().any(|h| {
        living
            .hand_item(host, h)
            .is_some_and(|stack| allowed(&stack.item().id(host), mode))
    }) {
        return None;
    }
    let level = entity.level(host)?;
    let pos = entity.position(host)?;
    static LAST: Mutex<Option<HashMap<(u128, bool), Instant>>> = Mutex::new(None);
    {
        let mut guard = LAST.lock().ok()?;
        let recent = guard.get_or_insert_default();
        recent.retain(|_, t| t.elapsed() < Duration::from_secs(3));
        let key = (player, mode == "radar");
        let delay = if key.1 {
            Duration::from_millis(900)
        } else {
            Duration::from_secs(3)
        };
        if recent.get(&key).is_some_and(|t| t.elapsed() < delay) {
            return None;
        }
        recent.insert(key, Instant::now());
    }
    let decorate = |g| Some(super::explorer::decorate(host, level, pos, g));
    if mode == "radar" {
        return decorate(radar(
            host,
            level,
            pos,
            entity.view_vector(host).unwrap_or_default(),
        ));
    }
    if mode == "fish" {
        let (equipped, forecast) = api::fishing(host, player, level, pos);
        let mut groups: Vec<_> = forecast
            .into_iter()
            .map(|(name, rows)| json!([name, percentages(rows), equipped]))
            .collect();
        if groups.is_empty() {
            groups.push(json!(["4 m", [], equipped]));
        }
        return decorate(Value::Array(groups));
    }
    decorate(Value::Array(
        api::local_weights(host, level, pos)
            .into_iter()
            .map(|(name, rows)| json!([name, percentages(rows)]))
            .collect(),
    ))
}

const RADAR_TTL: Duration = Duration::from_secs(4);
static SERIAL: AtomicU64 = AtomicU64::new(1);

pub(super) struct Panel {
    id: u64,
    mode: &'static str,
    sent: bool,
    started: Instant,
    report: Option<Value>,
    tier: usize,
    offset: usize,
    tracked: Option<(u32, String)>,
    fresh: Instant,
    accent: u32,
}

impl Panel {
    pub(super) fn new(mode: &'static str) -> Self {
        Self {
            id: SERIAL.fetch_add(1, Ordering::Relaxed),
            mode,
            sent: false,
            started: Instant::now(),
            report: None,
            tier: 0,
            offset: 0,
            tracked: None,
            fresh: Instant::now(),
            accent: 0xff116864,
        }
    }
    pub(super) fn colored(mut self, color: &str) -> Self {
        self.accent = match color {
            "black" => 0xff2c3340,
            "white" => 0xff5b6676,
            "green" => 0xff16744d,
            "yellow" => 0xff896318,
            "blue" => 0xff205498,
            "pink" => 0xff9c4077,
            "red" => 0xff9a2938,
            _ => self.accent,
        };
        self
    }

    fn groups(&self) -> &[Value] {
        self.report
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn rows(&self) -> &[Value] {
        self.groups()
            .get(self.tier)
            .and_then(|g| g[1].as_array())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn selected(&self) -> Option<(u32, String)> {
        identity(self.rows().get(self.offset)?)
    }

    fn target(&self) -> Option<&Value> {
        let (id, name) = self.tracked.as_ref()?;
        self.rows()
            .iter()
            .find(|r| r[2].as_u64() == Some(*id as u64) && r[0].as_str() == Some(name.as_str()))
    }
}

impl PanelApi for Panel {
    fn scan(&self) -> (u64, Instant) {
        (self.id, self.started)
    }
    fn tracked(&self) -> Option<&(u32, String)> {
        self.tracked.as_ref()
    }

    fn pending(&mut self) -> Option<Vec<u8>> {
        // A null reply (e.g. no finder in hand) must not leave the last
        // locations selectable forever while the foreground panel is open.
        if self.radar_panel()
            && self.report.as_ref().is_some_and(Value::is_array)
            && self.fresh.elapsed() >= RADAR_TTL
        {
            self.report = Some(Value::Null);
            self.tracked = None;
            self.offset = 0;
        }
        if self.sent {
            if self.mode != "radar" || self.started.elapsed() < Duration::from_millis(1200) {
                return None;
            }
            self.id = SERIAL.fetch_add(1, Ordering::Relaxed);
        }
        self.sent = true;
        self.started = Instant::now();
        Some(
            json!({"op":"habitat","request":self.id,"mode":self.mode})
                .to_string()
                .into_bytes(),
        )
    }
    fn receive(&mut self, id: Option<u64>, v: &Value) {
        if id == Some(self.id) && (self.report.is_none() || self.mode == "radar") {
            if self.mode == "radar" && v.is_null() {
                return;
            }
            let selected = self.selected();
            self.report = Some(v.clone());
            if self.mode == "radar" {
                if let Some(index) = self
                    .rows()
                    .iter()
                    .position(|r| identity(r).is_some_and(|id| Some(id) == selected))
                {
                    self.offset = index;
                }
                if self.tracked.is_some() && self.target().is_none() {
                    self.tracked = None;
                }
                self.fresh = Instant::now();
            }
            self.offset = self.offset.min(self.rows().len().saturating_sub(1));
        }
    }
    fn mirror_scan(&mut self, panel: &dyn PanelApi, request: Option<u64>, response: &Value) {
        // The foreground finder owns the radar channel while open. Keep the
        // previous target alive without issuing a second request.
        let (id, started) = panel.scan();
        if panel.radar_panel() && request == Some(id) && !response.is_null() {
            self.id = id;
            self.started = started;
            self.sent = true;
            self.receive(request, response);
        }
    }

    fn next(&mut self) {
        self.tier = (self.tier + 1) % self.groups().len().max(1);
        self.offset = 0;
    }
    fn step(&mut self, down: bool) {
        self.offset = if down {
            (self.offset + 1).min(self.rows().len().saturating_sub(1))
        } else {
            self.offset.saturating_sub(1)
        };
    }
    fn draw(
        &self,
        host: &dyn ClientHost,
        d: &mut dyn DrawContext,
        records: &serde_json::Map<String, Value>,
    ) {
        let [sw, sh] = d.size();
        let w = 310.0f32.min(sw - 8.0);
        let h = 204.0f32.min(sh - 8.0);
        let (x, y) = ((sw - w) / 2.0, (sh - h) / 2.0);
        d.fill([x, y, w, h], 0xff122630);
        d.fill([x, y, w, 22.0], self.accent);
        let title = tr(&format!("cobblemon.explorer.{}", self.mode));
        let Some(group) = self.groups().get(self.tier) else {
            text(d, title, x + 8.0, y + 7.0, 1.0, 1.0, true, None);
            let key = if self.report.is_none() && self.started.elapsed().as_secs() < 5 {
                "wait"
            } else {
                "retry"
            };
            text(
                d,
                tr(&format!("cobblemon.explorer.{key}")),
                x + 8.0,
                y + 35.0,
                0.85,
                1.0,
                true,
                None,
            );
            return;
        };
        let tier = group[0].as_str().unwrap_or("");
        let title = title
            .append(Text::literal("  ·  "))
            .append(tier_label(tier))
            .append(Text::literal(format!(
                "  ({}/{})",
                self.tier + 1,
                self.groups().len()
            )));
        let title_scale = if group[3].is_array() { 0.73 } else { 0.9 };
        text(d, title, x + 8.0, y + 7.0, title_scale, 1.0, true, None);
        if let (Some(name), Some(rgb)) = (group[3][0].as_str(), group[3][1].as_u64()) {
            if w >= 290. {
                d.fill([x + w - 92., y + 4., 88., 14.], 0xff142834);
                d.fill(
                    [x + w - 92., y + 4., 3., 14.],
                    0xff000000 | (rgb as u32 & 0xffffff),
                );
                text(
                    d,
                    Text::literal(name),
                    x + w - 86.,
                    y + 8.,
                    0.63,
                    1.,
                    true,
                    None,
                );
            }
        }
        let rows = self.rows();
        if rows.is_empty() {
            text(
                d,
                tr("cobblemon.command.checkspawns.nothing"),
                x + 8.0,
                y + 32.0,
                0.85,
                1.0,
                true,
                None,
            );
        }
        for (i, row) in rows
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(((h - 58.0) / 13.0) as usize)
        {
            let cy = y + 28.0 + (i - self.offset) as f32 * 13.0;
            if self.mode == "radar" && i == self.offset {
                d.fill([x + 3., cy - 2., w - 6., 12.], 0xff235763);
            }
            let key = row[0].as_str().unwrap_or("");
            let label = display_key(key);
            let label = if key
                .strip_prefix("cobblemon.species.")
                .and_then(|x| x.strip_suffix(".name"))
                .is_some_and(|id| listed(records, id))
            {
                Text::literal("✓ ").append(label)
            } else {
                label
            };
            let pct = row[1].as_f64().unwrap_or(0.0);
            let number = if let Some(label) = row[1].as_str() {
                label.to_owned()
            } else if pct < 0.01 {
                "<0.01%".into()
            } else {
                format!("{pct:.2}%")
            };
            let width = host.text_width(&label).unwrap_or(1).max(1) as f32;
            text(
                d,
                label,
                x + 9.0,
                cy,
                0.9f32.min((w - 80.).max(1.) / width),
                1.0,
                true,
                None,
            );
            text(
                d,
                Text::literal(number).with_style(style(false, false, Some("aqua"))),
                x + w - 65.0,
                cy,
                0.9,
                1.0,
                true,
                None,
            );
        }
        text(
            d,
            tr(match self.mode {
                "fish" if group[2] == true => "cobblemon.explorer.equipped",
                "fish" => "cobblemon.explorer.rod",
                "radar" => "cobblemon.explorer.range",
                _ => "cobblemon.explorer.relative",
            }),
            x + 9.0,
            y + h - 27.0,
            0.8,
            1.0,
            true,
            None,
        );
        text(
            d,
            tr(if self.mode == "radar" {
                "cobblemon.explorer.track"
            } else {
                "cobblemon.explorer.help"
            }),
            x + 9.0,
            y + h - 14.0,
            0.8,
            1.0,
            true,
            None,
        );
    }
    fn radar_panel(&self) -> bool {
        self.mode == "radar"
    }
    fn track(&mut self, previous: Option<&dyn PanelApi>) -> bool {
        if self.mode != "radar" {
            return false;
        }
        let Some(key) = self.selected() else {
            return false;
        };
        self.tracked = (previous.and_then(|p| p.tracked()) != Some(&key)).then_some(key);
        true
    }

    fn active(&self) -> bool {
        self.tracked.is_some() && self.fresh.elapsed() < RADAR_TTL && enabled()
    }

    fn guide(&self, host: &dyn ClientHost, d: &mut dyn DrawContext) -> Option<()> {
        if !self.active() || host.mod_screen().is_some() || api::battle_active() {
            return None;
        }
        let row = self.target()?;
        let me = host.local_player()?.entity();
        let pos = me.position(host)?;
        let coords = &row[3];
        let delta = [
            coords[0].as_f64()? - pos[0],
            coords[1].as_f64()? - pos[1],
            coords[2].as_f64()? - pos[2],
        ];
        let (distance, label) = bearing(delta)?;
        let [yaw, _] = me.rotation(host)?;
        let [w, h] = d.size();
        if w < 155. || h < 110. {
            return None;
        }
        let x = w - 145.;
        let y = h * 0.36;
        d.fill([x, y, 140., 42.], 0xc4122630);
        if distance >= 0.5 {
            arrow(d, [x + 21., y + 21.], project(delta, yaw as f64)?);
        } else {
            d.fill([x + 18., y + 18., 6., 6.], 0xff80ffd0);
        }
        let species = tr(row[0].as_str()?);
        let width = host.text_width(&species).unwrap_or(1).max(1);
        text(
            d,
            species,
            x + 44.,
            y + 10.,
            0.9f32.min(92. / width as f32),
            1.,
            true,
            None,
        );
        text(
            d,
            Text::literal(label),
            x + 44.,
            y + 24.,
            0.85,
            1.,
            true,
            None,
        );
        Some(())
    }
}

#[test]
fn relative_chances_include_empty_spawns() {
    let rows = percentages(vec![
        ("".into(), 1.0),
        ("first".into(), 3.0),
        ("bad".into(), f64::NAN),
    ]);
    assert_eq!(rows, vec![("first".into(), 75.0), ("".into(), 25.0)]);
    assert!(percentages(vec![("zero".into(), 0.0)]).is_empty());
}
#[test]
fn one_request_per_view_and_ignore_stale_replies() {
    let mut p = Panel::new("title");
    assert!(p.pending().unwrap().len() <= 128);
    assert!(p.pending().is_none());
    p.receive(Some(p.id + 1), &json!([]));
    assert!(p.report.is_none());
    p.receive(
        Some(p.id),
        &json!([["common", [["a", 55], ["b", 45]]], ["rare", []]]),
    );
    p.step(true);
    p.step(true);
    assert_eq!(p.offset, 1);
    p.next();
    assert_eq!(p.offset, 0);
    assert!(p.rows().is_empty());
    p.next();
    assert_eq!(p.rows().len(), 2);
}

#[test]
fn radar_directions_and_range() {
    for (delta, label) in [
        ([0., 0., -6.], "N 6m"),
        ([-3., 0., -3.], "NW 4m"),
        ([0., -3., 4.], "S↓ 5m"),
        ([32., 0., 0.], "E 32m"),
    ] {
        assert_eq!(bearing(delta).unwrap().1, label);
    }
    assert!(bearing([26., 0., 26.]).is_none());
    assert!(bearing([f64::NAN, 0., 0.]).is_none());
}

#[test]
fn fishing_and_radar_requests_are_distinct() {
    for mode in ["fish", "radar", "title"] {
        let mut panel = Panel::new(mode);
        let packet: Value = serde_json::from_slice(&panel.pending().unwrap()).unwrap();
        assert_eq!(packet["mode"], mode);
        assert!(panel.pending().is_none());
    }
}

#[test]
fn radar_tracks_heading_and_rejects_old_scan() {
    assert_eq!(pointer([0., 0., -1.], [1., 0., 0.]), "→");
    assert_eq!(pointer([0., 0., 1.], [1., 0., 0.]), "←");
    assert_eq!(pointer([1., 0., 0.], [1., 0., 0.]), "↑");
    let mut p = Panel::new("radar");
    let first = p.id;
    p.pending().unwrap();
    p.receive(Some(first), &json!([["32 m", [["a", "1m"], ["b", "2m"]]]]));
    p.step(true);
    p.started -= Duration::from_secs(2);
    assert!(p.pending().is_some());
    p.receive(Some(p.id), &json!([["32 m", []]]));
    p.receive(Some(first), &json!([["32 m", [["c", "1m"]]]]));
    assert!(p.rows().is_empty());
    assert_eq!(p.offset, 0);
}

pub(super) fn variant(item: &str) -> Option<(&'static str, &'static str)> {
    let id = item.strip_prefix("cobblemon_explorer:explorer_")?;
    let (kind, custom) = id.split_once('_').map_or((id, None), |(a, b)| (a, Some(b)));
    let (mode, default) = match kind {
        "navigator" => ("title", "green"),
        "finder" => ("radar", "red"),
        "fishing" if custom.is_none() => ("fish", "blue"),
        _ => return None,
    };
    let color = match custom {
        Some(c) if c != default => api::COLORS.iter().copied().find(|&v| v == c)?,
        Some(_) => return None,
        None => default,
    };
    Some((mode, color))
}

fn allowed(item: &str, mode: &str) -> bool {
    matches!(mode, "title" | "fish" | "radar")
        && (api::is_pokedex(item) || variant(item).is_some_and(|v| v.0 == mode))
}

fn identity(row: &Value) -> Option<(u32, String)> {
    Some((
        u32::try_from(row[2].as_u64()?).ok()?,
        row[0].as_str()?.to_owned(),
    ))
}

// Rotate a unit world-space vector into the player's horizontal frame.
// Orthographic projection onto a tilted compass preserves height.
fn project([x, y, z]: [f64; 3], yaw: f64) -> Option<[f32; 3]> {
    let length = x.hypot(y).hypot(z);
    if !length.is_finite() || !yaw.is_finite() || length < 1e-6 {
        return None;
    }
    let (s, c) = yaw.to_radians().sin_cos();
    Some([
        (-(c * x + s * z) / length) as f32,
        ((c * z - s * x) / length) as f32,
        (y / length) as f32,
    ])
}

fn arrow(d: &mut dyn DrawContext, [x, y]: [f32; 2], [r, f, u]: [f32; 3]) {
    let [dx, dy] = [r, -0.8 * f - 0.6 * u];
    let length = dx.hypot(dy);
    let (nx, ny) = if length < 0.001 {
        (1., 0.)
    } else {
        (-dy / length, dx / length)
    };
    let v = |axial: f32, side: f32, lift: f32| {
        [
            x + axial * dx + side * nx,
            y + axial * dy + side * ny - lift,
        ]
    };
    let tip = v(18., 0., 0.);
    let tail = v(-11., 0., 0.);
    let ridge = v(-4., 0., 3.);
    let left = v(-10., -7., 0.);
    let right = v(-10., 7., 0.);
    for (a, b, color) in [
        (tip, left, 0xff31bab1),
        (right, tip, 0xff8bffdb),
        (left, tail, 0xff289a99),
        (tail, right, 0xff51dcc6),
    ] {
        triangle(d, [a, b, ridge], color);
    }
}

fn triangle(d: &mut dyn DrawContext, pts: [[f32; 2]; 3], color: u32) {
    let mut sorted = pts;
    sorted.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let [a, b, c] = sorted;
    for y in a[1].ceil() as i32..c[1].ceil() as i32 {
        let y = y as f32;
        let at = |p: [f32; 2], q: [f32; 2]| p[0] + (q[0] - p[0]) * (y - p[1]) / (q[1] - p[1]);
        let first = at(a, c);
        let second = if y < b[1] { at(a, b) } else { at(b, c) };
        d.fill(
            [first.min(second), y, (first - second).abs().max(1.), 1.],
            color,
        );
    }
}

#[test]
fn explorer_device_permissions() {
    for (id, mode) in [
        ("navigator", "title"),
        ("finder", "radar"),
        ("fishing", "fish"),
    ] {
        let item = format!("cobblemon_explorer:explorer_{id}");
        for request in ["title", "radar", "fish"] {
            assert_eq!(allowed(&item, request), mode == request);
            assert!(allowed("cobblemon:pokedex_red", request));
        }
        assert!(!allowed(&item, "invalid"));
        assert!(!allowed("minecraft:paper", mode));
    }
}

#[test]
fn tracking_preserves_individual_and_expires_on_loss() {
    let mut panel = Panel::new("radar");
    panel.receive(
        Some(panel.id),
        &json!([[
            "32 m",
            [["a", "1m", 21, [1, 0, 0]], ["a", "2m", 42, [2, 0, 0]]]
        ]]),
    );
    panel.step(true);
    assert!(panel.track(None));
    panel.receive(
        Some(panel.id),
        &json!([[
            "32 m",
            [["a", "1m", 42, [1, 0, 0]], ["a", "2m", 21, [2, 0, 0]]]
        ]]),
    );
    assert_eq!(panel.offset, 0);
    assert_eq!(panel.target().unwrap()[2], 42);
    let mut next = Panel::new("radar");
    next.receive(Some(next.id), panel.report.as_ref().unwrap());
    assert!(next.track(Some(&panel)));
    assert!(next.tracked.is_none());
    panel.receive(
        Some(panel.id),
        &json!([["32 m", [["b", "1m", 42, [1, 0, 0]]]]]),
    );
    assert!(panel.tracked.is_none());
}

#[test]
fn explorer_3d_frame_resolves_heading_and_altitude() {
    assert_eq!(project([0., 0., 8.], 0.), Some([0., 1., 0.]));
    assert_eq!(project([0., -4., 0.], 0.), Some([0., 0., -1.]));
    let [right, front, height] = project([-3., 4., 0.], 90.).unwrap();
    assert!(right.abs() < 1e-6 && (front - 0.6).abs() < 1e-6 && (height - 0.8).abs() < 1e-6);
    assert!(project([0.; 3], 0.).is_none());
    assert!(project([f64::NAN; 3], 0.).is_none());
}

fn listed(records: &serde_json::Map<String, Value>, id: &str) -> bool {
    records
        .get(&format!("cobblemon:{id}"))
        .and_then(|rec| rec["explorerListed"].as_bool())
        .unwrap_or_else(|| api::species_knowledge(records, id) > 0)
}

// A catalogue override must never award a capture or alter dex progression.
fn mark(records: &mut serde_json::Map<String, Value>, id: &str, on: bool) {
    let rec = records
        .entry(format!("cobblemon:{id}"))
        .or_insert_with(|| json!({"aspects":[],"formRecords":{}}));
    rec["explorerListed"] = json!(on);
}

pub(super) fn catalogue(
    host: &mut dyn ServerHost,
    records: &mut api::Records,
    verb: &str,
    id: &str,
) -> (Text, bool) {
    let id = id.strip_prefix("cobblemon:").unwrap_or(id);
    let mut ids = api::species();
    if verb == "list" {
        ids.retain(|key| listed(records, key));
        ids.sort_unstable();
        for line in ids.chunks(12) {
            let _ = host.commands().feedback(Text::literal(line.join(", ")));
        }
        return (Text::literal(format!("Explorer · {}", ids.len())), false);
    }
    if id != "all" {
        ids.retain(|&key| key == id);
    }
    if ids.is_empty() || !matches!(verb, "grant" | "revoke") {
        return (Text::literal("Unknown catalogue entry"), false);
    }
    for key in &ids {
        mark(records, key, verb == "grant");
    }
    (
        Text::literal(format!("Explorer · {verb} · {}", ids.len())),
        true,
    )
}

#[test]
fn catalogue_does_not_grant_dex_knowledge() {
    let mut records = serde_json::Map::new();
    mark(&mut records, "pidgey", true);
    assert!(listed(&records, "pidgey"));
    assert_eq!(api::species_knowledge(&records, "pidgey"), 0);
    records.get_mut("cobblemon:pidgey").unwrap()["formRecords"] =
        json!({"normal":{"knowledge":"OWNED"}});
    mark(&mut records, "pidgey", false);
    assert!(!listed(&records, "pidgey"));
    assert_eq!(api::species_knowledge(&records, "pidgey"), 2);
}

#[test]
fn explorer_variants_match_native_devices() {
    for (kind, mode, base) in [("navigator", "title", "green"), ("finder", "radar", "red")] {
        for color in api::COLORS {
            let suffix = if color == base {
                String::new()
            } else {
                format!("_{color}")
            };
            let id = format!("cobblemon_explorer:explorer_{kind}{suffix}");
            assert_eq!(variant(&id), Some((mode, color)));
            assert!(allowed(&id, mode));
        }
    }
    for id in [
        "navigator_green",
        "finder_red",
        "finder_typo",
        "fishing_black",
        "navigator_",
    ] {
        assert!(variant(&format!("cobblemon_explorer:explorer_{id}")).is_none());
    }
}

#[test]
fn foreground_radar_keeps_background_tracking_current() {
    let mut active = Panel::new("radar");
    active.receive(
        Some(active.id),
        &json!([["32 m", [["a", "1m", 3, [1, 0, 0]]]]]),
    );
    assert!(active.track(None));
    let mut visible = Panel::new("radar");
    visible.pending().unwrap();
    let packet = json!([["32 m", [["a", "3m", 3, [3, 0, 0]]]]]);
    active.mirror_scan(&visible, Some(visible.id + 1), &packet);
    assert_eq!(active.target().unwrap()[1], "1m");
    active.mirror_scan(&visible, Some(visible.id), &packet);
    assert_eq!(active.target().unwrap()[1], "3m");
    assert!(active.pending().is_none());
    active.started -= Duration::from_secs(2);
    assert!(active.pending().is_some());
}

#[test]
fn explorer_resolves_herds_and_merges_equal_reports_only() {
    let rows = percentages(vec![
        ("#pidgey-herd-1".into(), 1.),
        ("#pidgey-herd-2".into(), 2.),
        ("cobblemon.species.pidgey.name".into(), 1.),
    ]);
    assert_eq!(
        rows,
        vec![
            ("#herd:pidgey,pidgeotto,pidgeot".into(), 75.),
            ("cobblemon.species.pidgey.name".into(), 25.)
        ]
    );
    assert_eq!(
        herd_key("sentret-herd-1").as_deref(),
        Some("#herd:sentret,furret")
    );
    assert!(
        herd_key("mareep-herd-1")
            .unwrap()
            .starts_with("#herd:mareep")
    );
    for detail in api::spawn_details() {
        if let Some(name) = detail["n"].as_str() {
            assert!(herd_key(name).is_some(), "{name}");
        }
    }
}

#[test]
fn stale_finder_drops_positions_and_recovers_after_new_scan() {
    let mut panel = Panel::new("radar");
    let report = json!([["32 m", [["a", "1m", 1], ["b", "2m", 2]]]]);
    panel.pending().unwrap();
    panel.receive(Some(panel.id), &report);
    panel.step(true);
    assert!(panel.track(None));
    panel.receive(Some(panel.id), &Value::Null);
    assert!(panel.target().is_some());
    panel.fresh -= RADAR_TTL;
    panel.started -= RADAR_TTL;
    panel.pending().unwrap();
    assert!(panel.rows().is_empty());
    assert!(panel.tracked.is_none());
    assert!(!panel.track(None));
    assert_eq!(panel.offset, 0);
    panel.receive(Some(panel.id), &report);
    assert_eq!(panel.rows().len(), 2);
    assert!(panel.tracked.is_none());
}
