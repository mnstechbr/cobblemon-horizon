//! Hold-to-scan: PokedexItem (used over time, TOOT_HORN), PokedexUsageContext (zoom, focus, scan progress, the
//! short click that opens the GUI), PokemonScanner (the ray with inflated hitboxes), PokedexScannerRenderer (the
//! scan overlay) and the Start/FinishScanning handlers with ServerConfirmedRegisterPacket.
//! The client chooses the tracked entity every tick. The server validates new targets and
//! returns the Pokémon details, because the player's full discovery records are server-side.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{
    ClientHost, DrawContext, IPayloadContext, IPayloadHandler, ItemPart, PayloadBytes, PayloadHandleError,
    PayloadId, Registrar, ServerHost, SoundPlay, Text, UseAnimation, UseAnimationEvent, UseDurationEvent,
};
use serde_json::{json, Value};

use super::client::COLORS;
use crate::battle::ui::{argb, blit, style, text};

pub const SCAN: &str = "cobblemon:pokedex_scan";

const ZOOM_MAX_STEP: f32 = 9.0;
const ZOOM_TARGET_FOV: f32 = 10.0;
const ZOOM_BASE_FOV: f32 = 80.0;
const BLOCK_LENGTH_PER_ZOOM_STAGE: f64 = 2.0;
const OPEN_SCANNER_BUFFER_TICKS: i32 = 5;
const VIEW_INFO_BUFFER_TICKS: i32 = 10;
/// SUCCESS_SCAN_SERVER_TICKS (15) in milliseconds.
const SUCCESS_SCAN_MS: u128 = 750;
const MAX_SCAN_PROGRESS: f32 = 100.0;
const TRANSITION_INTERVALS: f32 = 12.0;
const FOCUS_INTERVALS: f32 = 9.0;
const CENTER_INFO_DISPLAY_INTERVALS: f32 = 5.0;
const CENTER_INFO_LINGER_INTERVALS: f32 = 35.0;
const RENDER_UPDATES_PER_SECOND: f32 = 1.0 / 0.0175;
/// CobblemonConfig.maxPokedexScanningDetectionRange.
const RANGE: f64 = 10.0;
const USE_DURATION: i32 = 72000;

// ---- the item ----------------------------------------------------------------------------------------------------

pub(crate) fn register(r: &mut dyn Registrar) {
    for c in COLORS {
        let item = r.item_key(&format!("cobblemon:pokedex_{c}"));
        r.item_part(item, PokedexItem);
    }
}

struct PokedexItem;

#[mod_api::horizon_part]
impl ItemPart for PokedexItem {
    fn use_duration(&self, _: &dyn mod_api::Host, ev: &mut UseDurationEvent<'_>) {
        ev.duration = USE_DURATION;
    }
    fn use_animation(&self, _: &dyn mod_api::Host, ev: &mut UseAnimationEvent<'_>) {
        *ev.animation = UseAnimation::TootHorn;
    }
}

// ---- server ------------------------------------------------------------------------------------------------------

pub struct ScanHandler;

static INBOX: Mutex<Vec<(u128, String)>> = Mutex::new(Vec::new());
/// PlayerScanningDetails: the entity being scanned and when the scan started.
static STARTS: Mutex<Option<HashMap<u128, (u32, Instant)>>> = Mutex::new(None);
/// The entity last reported in focus to each scanning player.
static FOCUS: Mutex<Option<HashMap<u128, Option<u32>>>> = Mutex::new(None);

impl IPayloadHandler for ScanHandler {
    fn handle(&self, payload: PayloadBytes, cx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = cx.player() else { return Ok(()) };
        if payload.0.len() <= 128 {
            INBOX.lock().unwrap().push((player.uuid(), String::from_utf8_lossy(&payload.0).into_owned()));
        }
        Ok(())
    }
}

/// PokemonScanner.detectEntity: the entity whose (small-box-inflated) hitbox the view ray meets first within
/// range + zoom, none when a block hides it.
fn detect(host: &dyn ServerHost, player: u128, zoom: f64) -> Option<u32> {
    let me = host.player(player)?.entity();
    detect_ray(host, me, me.view_vector(host)?, zoom)
}

fn look_vector([yaw, pitch]: [f32; 2]) -> [f64; 3] {
    let (sy, cy) = f64::from(yaw).to_radians().sin_cos();
    let (sp, cp) = f64::from(pitch).to_radians().sin_cos();
    [-sy * cp, -sp, cy * cp]
}

fn local_target(host: &dyn ClientHost, zoom: f32) -> Option<u32> {
    let me = host.local_player()?.entity();
    detect_ray(host, me, look_vector(me.rotation(host)?), f64::from(zoom) * BLOCK_LENGTH_PER_ZOOM_STAGE)
}

fn detect_ray(host: &dyn mod_api::Host, me: mod_api::EntityRef, look: [f64; 3], zoom: f64) -> Option<u32> {
    let (eye, pos, level) = (me.eye_position(host)?, me.position(host)?, me.level(host)?);
    let max = RANGE + zoom;
    let half = 12.0 + zoom;
    let mut closest: Option<u32> = None;
    let mut closest_d = max;
    let ents = level.entities_in(host, [pos[0] - half, pos[1] - half, pos[2] - half], [pos[0] + half, pos[1] + half, pos[2] + half])?;
    for e in ents.into_iter().filter(|e| e.id() != me.id()) {
        let Some([lo, hi]) = e.bounding_box(host) else { continue };
        let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let volume = size[0] * size[1] * size[2];
        let normalized = (volume - 0.2) / (3.0f64 - 0.2).max(0.01);
        let inflation = 1.0 + (2.0 - 1.0) * (-20.0 * normalized).exp();
        let grow: [f64; 3] = std::array::from_fn(|i| (inflation - 1.0) * size[i] / 2.0);
        let (lo, hi): ([f64; 3], [f64; 3]) = (std::array::from_fn(|i| lo[i] - grow[i]), std::array::from_fn(|i| hi[i] + grow[i]));
        let Some(t) = ray_box(eye, look, max, lo, hi) else { continue };
        if t < closest_d {
            closest = Some(e.id());
            closest_d = t;
        }
    }
    // All intersections are on the same ray. Clipping the nearest one once also
    // prevents a farther entity behind a wall from hiding a nearer visible one.
    let id = closest?;
    let hit = std::array::from_fn(|i| eye[i] + look[i] * closest_d);
    level.clip(host, eye, hit, mod_api::ClipBlock::Collider, mod_api::ClipFluid::None)?.miss.then_some(id)
}

/// AABB.clip from `eye` along unit `dir` for `len`: the distance to the entry point (0 when inside).
fn ray_box(eye: [f64; 3], dir: [f64; 3], len: f64, lo: [f64; 3], hi: [f64; 3]) -> Option<f64> {
    let (mut t0, mut t1) = (0.0f64, len);
    for i in 0..3 {
        if dir[i].abs() < 1e-9 {
            if eye[i] < lo[i] || eye[i] > hi[i] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[i] - eye[i]) / dir[i], (hi[i] - eye[i]) / dir[i]);
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
        if t0 > t1 {
            return None;
        }
    }
    Some(t0)
}

/// PokemonScanner.isEntityInRange.
fn in_range(host: &dyn ServerHost, player: u128, entity: u32, zoom: f64) -> bool {
    let (Some(p), Some(e)) = (host.player(player), host.entity(entity)) else { return false };
    let (Some(a), Some(b)) = (p.entity().position(host), e.position(host)) else { return false };
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt() <= RANGE + zoom * BLOCK_LENGTH_PER_ZOOM_STAGE
}

fn reply(host: &mut dyn ServerHost, player: u128, v: Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(super::SYNC.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

pub fn tick(host: &mut dyn ServerHost) {
    let msgs = std::mem::take(&mut *INBOX.lock().unwrap());
    for (player, msg) in msgs {
        let Ok(v) = serde_json::from_str::<Value>(&msg) else { continue };
        let zoom = v["zoom"].as_f64().unwrap_or(0.0).clamp(0.0, ZOOM_MAX_STEP as f64);
        let entity = v["entity"].as_u64().map(|e| e as u32);
        match v["op"].as_str() {
            Some("habitat") if crate::explorer_api::service().is_some() => {
                if let Some(request) = v["request"].as_u64() {
                    let report = super::habitat::survey(host, player, v["mode"].as_str().unwrap_or("title"));
                    reply(host, player, json!({"habitat": report, "request": request}));
                }
            }
            Some("reset") => {
                FOCUS.lock().unwrap().get_or_insert_default().remove(&player);
                STARTS.lock().unwrap().get_or_insert_default().remove(&player);
            }
            Some("target") => {
                let Some(request) = v["request"].as_u64() else { continue };
                let Some(e) = entity else { continue };
                if detect(host, player, zoom * BLOCK_LENGTH_PER_ZOOM_STAGE) != Some(e) {
                    // The client's movement packet may still be in flight. Retry on the client.
                    continue;
                }
                let info = crate::party::entity_pokemon(host, e).map(|p| focus_info(host, player, e, &p));
                reply(host, player, json!({"request":request,"focus":info}));
            }
            // Older clients ask for an untargeted server scan each tick.
            Some("focus") => {
                let found = detect(host, player, zoom * BLOCK_LENGTH_PER_ZOOM_STAGE);
                let pokemon = found.and_then(|e| crate::party::entity_pokemon(host, e).map(|p| (e, p)));
                let id = pokemon.as_ref().map(|(e, _)| *e);
                let changed = FOCUS.lock().unwrap().get_or_insert_default().insert(player, id) != Some(id);
                if changed {
                    let info = pokemon.map(|(e, p)| focus_info(host, player, e, &p));
                    reply(host, player, json!({ "focus": info.unwrap_or(Value::Null) }));
                }
            }
            Some("start") => {
                if let Some(e) = entity.filter(|e| in_range(host, player, *e, zoom)) {
                    STARTS.lock().unwrap().get_or_insert_default().insert(player, (e, Instant::now()));
                }
            }
            Some("finish") => {
                let Some(e) = entity.filter(|e| in_range(host, player, *e, zoom)) else { continue };
                let started = STARTS.lock().unwrap().get_or_insert_default().get(&player).copied();
                if !started.is_some_and(|(s, at)| s == e && at.elapsed().as_millis() >= SUCCESS_SCAN_MS) {
                    continue;
                }
                STARTS.lock().unwrap().get_or_insert_default().remove(&player);
                let Some(p) = crate::party::entity_pokemon(host, e) else { continue };
                let new = super::new_information(&super::records_of(host, player), &p);
                if crate::party::sendout::owner_by_entity(e).is_some_and(|(o, _)| o == player) {
                    super::obtain(host, player, &[&p]);
                } else {
                    super::encounter(host, player, &p);
                }
                reply(host, player, json!({ "confirm": { "species": p.species, "info": new } }));
            }
            _ => {}
        }
    }
}

/// What the scanner shows of the Pokémon in focus (PokedexEntityData) and the dex's view of it.
fn focus_info(host: &mut dyn ServerHost, player: u128, entity: u32, p: &crate::party::Pokemon) -> Value {
    let records = super::records_of(host, player);
    let aspects = p.all_aspects();
    let types: Vec<&str> = super::data().species.get(p.species.as_str()).map(|s| s.form(&aspects).types.clone()).unwrap_or_default();
    let owned = super::species_knowledge(&records, &p.species) == 2;
    json!({
        "entity": entity, "species": p.species, "level": p.level, "gender": p.gender, "types": types,
        "trainer": crate::party::sendout::owner_by_entity(entity).is_some(), "owned": owned,
        "alpha": p.is_alpha,
        // getSizeCategory reads scaleModifier (not the baby/alpha effective scale).
        "scale": p.scale_modifier,
        "new": super::new_information(&records, p),
    })
}

// ---- client: PokedexUsageContext ---------------------------------------------------------------------------------

#[derive(Clone)]
struct Focus {
    entity: u32,
    species: String,
    level: u32,
    gender: String,
    types: Vec<String>,
    trainer: bool,
    /// IS_ALPHA and Pokemon.scaleModifier.
    alpha: bool,
    scale: f32,
}

#[derive(Default)]
struct Ctx {
    color: &'static str,
    /// The Pokédex was right-clicked and its use has not been seen ending yet.
    armed: bool,
    used_ticks: i32,
    /// The species of the Pokémon right-clicked with it, for a short click (releaseUsing's entity).
    clicked_species: Option<String>,
    scanning_gui_open: bool,
    owned: bool,
    register_completed: bool,
    scanned_species: Option<String>,
    focus: Option<Focus>,
    target: Option<u32>,
    request: u32,
    retry_at: i32,
    answered: bool,
    view_info_ticks: i32,
    scanning_progress: f32,
    display_register_info_intervals: f32,
    transition_intervals: f32,
    usage_intervals: f32,
    focus_intervals: f32,
    inner_ring_rotation: f32,
    zoom_level: f32,
    zoom_modifier: f32,
    new_info: u8,
    frames: [Option<bool>; 4],
    start_sent: bool,
    finish_sent: bool,
    last_frame: Option<u64>,
    outbox: Vec<Value>,
    open_gui: Option<Option<String>>,
}

static C: Mutex<Option<Ctx>> = Mutex::new(None);

/// Never carry local discoveries, open panels or scan targets across worlds.
pub(crate) fn disconnect() {
    *C.lock().unwrap() = None;
}


fn with<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
    f(C.lock().unwrap().get_or_insert_with(|| Ctx { color: "red", zoom_modifier: 1.0, ..Default::default() }))
}

pub(super) fn sound(host: &dyn ClientHost, s: &str) {
    host.play_local_sound(&SoundPlay::ui(&format!("cobblemon:item.pokedex.{s}")), 0);
}

/// PokedexItem.use: remember the type; the use itself starts by the item's use duration.
pub fn arm(color: &'static str) {
    with(|c| {
        c.color = color;
        c.armed = true;
    });
}

/// The Pokémon right-clicked with a Pokédex, opened on a short click.
pub fn clicked(species: &str) {
    with(|c| c.clicked_species = Some(species.to_string()));
}

static PENDING: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// A sync payload with the scanner's answer, handled on the next client tick.
pub fn receive(v: &Value) {
    if v.get("focus").is_some() || v.get("confirm").is_some() {
        PENDING.lock().unwrap().push(v.clone());
    }
}

/// The server's answer about the entity in focus (tryScanPokemon) or a finished register (onServerConfirmedRegister).
fn handle_sync(host: &dyn ClientHost, v: &Value) {
    if let Some(f) = v.get("focus") {
        with(|c| {
            if !c.scanning_gui_open || c.answered || v["request"].as_u64() != Some(u64::from(c.request)) || c.target.is_none() {
                return;
            }
            if !f.is_null() && f["entity"].as_u64() != c.target.map(u64::from) {
                return;
            }
            c.answered = true;
            let Some(entity) = f["entity"].as_u64() else { return reset_focused(c) };
            reset_focused(c);
            c.focus = Some(Focus {
                entity: entity as u32,
                species: f["species"].as_str().unwrap_or("").to_string(),
                level: f["level"].as_u64().unwrap_or(1) as u32,
                gender: f["gender"].as_str().unwrap_or("N").to_string(),
                types: f["types"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect(),
                trainer: f["trainer"] == true,
                alpha: f["alpha"] == true,
                scale: f["scale"].as_f64().unwrap_or(1.0) as f32,
            });
            c.owned = f["owned"] == true;
            if c.focus_intervals == 0.0 {
                // Randomize info frames: four slots, each left or right, filled in random order.
                c.frames = [None; 4];
                for _ in 0..4 {
                    let mut i = crate::party::rand(4) as usize;
                    if c.frames[i].is_some() {
                        i = c.frames.iter().position(Option::is_none).unwrap_or(i);
                    }
                    c.frames[i] = Some(crate::party::rand(2) == 1);
                }
            }
            c.new_info = f["new"].as_u64().unwrap_or(0) as u8;
            if c.new_info == 0 {
                sound(host, "scan_detail");
            } else {
                c.scanned_species = Some(f["species"].as_str().unwrap_or("").to_string());
            }
        });
    }
    if let Some(r) = v.get("confirm") {
        with(|c| {
            if c.scanned_species.as_deref() == r["species"].as_str() {
                c.new_info = r["info"].as_u64().unwrap_or(0) as u8;
                c.register_completed = true;
                c.scanned_species = None;
                c.scanning_progress = 0.0;
                sound(host, if c.new_info == 1 { "scan_register_pokemon" } else { "scan_register_aspect" });
            }
        });
    }
}

fn reset_focused(c: &mut Ctx) {
    c.focus = None;
    c.scanned_species = None;
    c.view_info_ticks = 0;
    c.scanning_progress = 0.0;
    c.display_register_info_intervals = 0.0;
    c.register_completed = false;
    c.owned = false;
    c.new_info = 0;
    c.start_sent = false;
    c.finish_sent = false;
}

fn reset_state(c: &mut Ctx, animations: bool) {
    c.scanning_gui_open = false;
    c.target = None;
    c.answered = false;
    c.zoom_level = 0.0;
    c.zoom_modifier = 1.0;
    c.focus_intervals = 0.0;
    reset_focused(c);
    if animations {
        c.inner_ring_rotation = 0.0;
        c.transition_intervals = 0.0;
        c.usage_intervals = 0.0;
    }
}

fn track_target(c: &mut Ctx, next: Option<u32>) {
    if next != c.target {
        reset_focused(c);
        let had_target = c.target.is_some();
        c.target = next;
        c.request = c.request.wrapping_add(1);
        c.answered = false;
        c.retry_at = 0;
        if had_target {
            c.outbox.push(json!({"op":"reset"}));
        }
    }
    if let Some(entity) = next {
        if !c.answered && c.used_ticks >= c.retry_at {
            c.outbox.push(json!({"op":"target","entity":entity,"zoom":c.zoom_level,"request":c.request}));
            c.retry_at = c.used_ticks.saturating_add(10);
        }
    }
}

/// Each client tick: onUseTick (useTick, attackKeyHeld) while the Pokédex is used, stopUsing when it stops.
pub fn client_tick(host: &mut dyn ClientHost) {
    for v in std::mem::take(&mut *PENDING.lock().unwrap()) {
        handle_sync(&*host, &v);
    }
    let using = host.local_item_use();
    let attack = host.mapping("key.attack").ok().flatten().is_some_and(|k| k.down);
    let (out, open, color) = with(|c| {
        match using {
            Some(u) if c.armed => {
                c.used_ticks = u.ticks_used;
                // tryOpenScanGui
                if u.ticks_used == OPEN_SCANNER_BUFFER_TICKS {
                    c.scanning_gui_open = true;
                    c.outbox.push(json!({ "op": "reset" }));
                    sound(&*host, "scan_open");
                }
                if c.scanning_gui_open {
                    let next = local_target(host, c.zoom_level);
                    track_target(c, next);
                }
                if c.scanned_species.is_some() && c.focus.is_some() {
                    sound(&*host, "scan_loop");
                }
                // attackKeyHeld
                if attack && c.focus.is_some() && c.view_info_ticks < VIEW_INFO_BUFFER_TICKS && c.scanning_progress == 0.0 {
                    c.view_info_ticks += 1;
                    if c.view_info_ticks % 2 == 0 {
                        sound(&*host, "scan_loop");
                    }
                } else if c.view_info_ticks > 0 && c.view_info_ticks < VIEW_INFO_BUFFER_TICKS {
                    c.view_info_ticks -= 1;
                }
            }
            None if c.armed && c.used_ticks > 0 => {
                // stopUsing
                if c.used_ticks < OPEN_SCANNER_BUFFER_TICKS {
                    c.open_gui = Some(c.clicked_species.take());
                }
                c.armed = false;
                c.used_ticks = 0;
                c.clicked_species = None;
                reset_state(c, false);
                c.outbox.push(json!({ "op": "reset" }));
            }
            None if c.armed => {
                // a click that never started a use (the GUI was refused): open on it like a short use
                c.armed = false;
                c.open_gui = Some(c.clicked_species.take());
            }
            _ => {}
        }
        (std::mem::take(&mut c.outbox), c.open_gui.take(), c.color)
    });
    for m in out {
        let _ = host.send_payload_to_server(&PayloadId(SCAN.into()), PayloadBytes(m.to_string().into_bytes()));
    }
    if let Some(species) = open {
        if host.mod_screen().is_none() {
            sound(&*host, "open");
            super::client::open(host, color, species);
        }
    }
}

/// adjustZoom from the wheel while scanning; true when it took the scroll.
pub fn scroll(host: &dyn ClientHost, dy: f64) -> bool {
    with(|c| {
        if !c.scanning_gui_open {
            return false;
        }
        if (c.zoom_level <= 0.0 && dy < 0.0) || (c.zoom_level >= ZOOM_MAX_STEP && dy > 0.0) {
            return true;
        }
        sound(host, "scan_zoom_increment");
        c.zoom_level = (c.zoom_level + dy.signum() as f32).clamp(0.0, ZOOM_MAX_STEP);
        c.inner_ring_rotation = (c.inner_ring_rotation + 15.0) % 360.0;
        let (start, target) = (ZOOM_BASE_FOV.ln(), ZOOM_TARGET_FOV.ln());
        let step = (start - target) / ZOOM_MAX_STEP;
        c.zoom_modifier = (start - c.zoom_level * step).exp() / ZOOM_BASE_FOV;
        true
    })
}

/// getFovMultiplier: the zoom, applied to the player's FOV scale. True while the scanner is open (it then wins over
/// the ride's).
pub fn fov(ev: &mut mod_api::ComputeFovModifierEvent<'_>) -> bool {
    let m = with(|c| c.scanning_gui_open.then_some(c.zoom_modifier));
    if let Some(m) = m.filter(|&m| m != 1.0) {
        ev.modifier *= m;
    }
    m.is_some()
}

// ---- client: renderUpdate and PokedexScannerRenderer --------------------------------------------------------------

/// renderUpdate then onRenderOverlay, once per frame in the HUD.
pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    super::client::draw_tracker(host,d);
    let now = host.millis();
    let paused = host.is_paused();
    let first_person = matches!(host.camera_type(), mod_api::CameraType::FirstPerson);
    with(|c| {
        let ms = c.last_frame.map_or(0, |l| now.saturating_sub(l)).min(250);
        c.last_frame = Some(now);
        let delta_ticks = if paused { 0.0 } else { ms as f32 / 50.0 };
        update(host, c, delta_ticks / 20.0 * RENDER_UPDATES_PER_SECOND);
        if (c.scanning_gui_open || c.transition_intervals > 0.0) && first_person {
            overlay(host, d, c, delta_ticks);
        }
    });
}

fn update(host: &dyn ClientHost, c: &mut Ctx, step: f32) {
    if c.scanning_gui_open && c.view_info_ticks < VIEW_INFO_BUFFER_TICKS {
        if c.transition_intervals < TRANSITION_INTERVALS {
            c.transition_intervals = (c.transition_intervals + step).min(TRANSITION_INTERVALS);
        }
        c.inner_ring_rotation = (c.inner_ring_rotation + if c.focus.is_some() { step * 10.0 } else { step }) % 360.0;
        c.usage_intervals += step;
    } else if c.transition_intervals > 0.0 {
        if c.transition_intervals == TRANSITION_INTERVALS {
            sound(host, "scan_close");
        }
        c.transition_intervals = (c.transition_intervals - step).max(0.0);
        if c.transition_intervals <= 0.0 {
            if c.view_info_ticks >= VIEW_INFO_BUFFER_TICKS {
                c.open_gui = Some(c.focus.as_ref().map(|f| f.species.clone()));
            }
            reset_state(c, true);
        }
    }

    if let (Some(_), Some(f)) = (&c.scanned_species, &c.focus) {
        if c.scanning_progress == 0.0 && !c.start_sent {
            c.start_sent = true;
            c.outbox.push(json!({ "op": "start", "entity": f.entity, "zoom": c.zoom_level as i32 }));
        }
        if c.scanning_progress < MAX_SCAN_PROGRESS + CENTER_INFO_DISPLAY_INTERVALS {
            c.scanning_progress += step;
        }
        if c.scanning_progress >= MAX_SCAN_PROGRESS && !c.finish_sent {
            c.finish_sent = true;
            c.outbox.push(json!({ "op": "finish", "entity": f.entity, "zoom": c.zoom_level as i32 }));
        }
        if c.focus_intervals > 0.0 {
            c.focus_intervals = (c.focus_intervals - step).max(0.0);
        }
    } else if c.focus.is_some() {
        if c.focus_intervals < FOCUS_INTERVALS {
            c.focus_intervals = (c.focus_intervals + step).min(FOCUS_INTERVALS);
        }
    } else if c.focus_intervals > 0.0 {
        c.focus_intervals = (c.focus_intervals - step).max(0.0);
    }

    let full = CENTER_INFO_DISPLAY_INTERVALS + CENTER_INFO_LINGER_INTERVALS;
    if c.register_completed {
        c.display_register_info_intervals = (c.display_register_info_intervals + step).min(full);
        if c.display_register_info_intervals >= full {
            c.register_completed = false;
        }
    } else if c.display_register_info_intervals > 0.0 {
        c.display_register_info_intervals = (c.display_register_info_intervals - step).max(0.0);
    }
}

fn scan_tex(d: &mut dyn DrawContext, tex: &str, src: [f32; 4], dst: [f32; 4], alpha: f32) {
    if alpha > 0.0 {
        blit(d, &format!("pokedex/{tex}"), src, dst, argb(0xFFFFFF, alpha));
    }
}

/// drawScaledText centred, DEFAULT_LARGE bold with shadow.
fn centered(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, x: f32, y: f32) {
    let t = t.with_style(style(true, true, None));
    let w = host.text_width(&t).unwrap_or(0) as f32;
    text(d, t, x, y, 1.0, 1.0, true, Some(w));
}

fn overlay(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Ctx, tick_delta: f32) {
    let [sw, sh] = d.size();
    let (bw, bh) = (345.0, 207.0);
    let effective = (c.transition_intervals + if c.scanning_gui_open { 1.0 } else { -1.0 } * tick_delta).clamp(0.0, 12.0);
    if effective <= TRANSITION_INTERVALS {
        let scale = 1.0 + if effective <= 2.0 { 0.0 } else { (effective - 2.0) * 0.075 };
        let (x, y) = ((sw - bw * scale) / 2.0, (sh - bh * scale) / 2.0);
        let opacity = if effective > 11.0 { 0.0 } else { effective / TRANSITION_INTERVALS };
        let dst = [x, y, bw * scale, bh * scale];
        scan_tex(d, &format!("pokedex_base_{}", c.color), [0.0, 0.0, bw, bh], dst, opacity);
        scan_tex(d, "pokedex_screen_scan", [0.0, 0.0, bw, bh], dst, opacity);
    }
    let opacity = if effective >= 10.0 { 1.0 } else { effective / 10.0 };

    // Scan lines.
    let interlace = ((c.usage_intervals % 14.0) * 0.5).ceil() * 0.5;
    let mut i = 0.0;
    while i < sh {
        scan_tex(d, "scan/overlay_scanlines", [0.0, 0.0, 1.0, 4.0], [0.0, i - interlace, sw, 4.0], opacity);
        i += 4.0;
    }
    // Borders.
    for (u, v, x, y) in [(0.0, 0.0, 0.0, 0.0), (4.0, 0.0, sw - 4.0, 0.0), (0.0, 4.0, 0.0, sh - 4.0), (4.0, 4.0, sw - 4.0, sh - 4.0)] {
        scan_tex(d, "scan/overlay_corners", [u, v, 4.0, 4.0], [x, y, 4.0, 4.0], opacity);
    }
    let notch_x = ((sw - 200.0) / 2.0).floor();
    scan_tex(d, "scan/overlay_border_top", [0.0, 0.0, 1.0, 3.0], [4.0, 0.0, notch_x - 4.0, 3.0], opacity);
    scan_tex(d, "scan/overlay_border_top", [0.0, 0.0, 1.0, 3.0], [notch_x + 200.0, 0.0, sw - (notch_x + 204.0), 3.0], opacity);
    scan_tex(d, "scan/overlay_border_bottom", [0.0, 0.0, 1.0, 3.0], [4.0, sh - 3.0, sw - 8.0, 3.0], opacity);
    scan_tex(d, "scan/overlay_border_left", [0.0, 0.0, 3.0, 1.0], [0.0, 4.0, 3.0, sh - 8.0], opacity);
    scan_tex(d, "scan/overlay_border_right", [0.0, 0.0, 3.0, 1.0], [sw - 3.0, 4.0, 3.0, sh - 8.0], opacity);
    scan_tex(d, "scan/overlay_notch", [0.0, 0.0, 200.0, 12.0], [notch_x, 0.0, 200.0, 12.0], opacity);

    let (cx, cy) = ((sw / 2.0).floor(), (sh / 2.0).floor());
    info_frames(host, d, c, cx, cy, opacity);
    rings(d, c, cx, cy, opacity);

    if c.display_register_info_intervals > 0.0 {
        let v = c.display_register_info_intervals.ceil().min(CENTER_INFO_DISPLAY_INTERVALS) * 16.0;
        scan_tex(d, "scan/scan_info_frame", [0.0, v, 128.0, 16.0], [cx - 64.0, cy - 8.0, 128.0, 16.0], opacity);
        if c.display_register_info_intervals >= CENTER_INFO_DISPLAY_INTERVALS {
            let kind = match c.new_info {
                2 => "cobblemon.ui.pokedex.info.form",
                3 => "cobblemon.ui.pokedex.info.variation",
                _ => "cobblemon.ui.pokemon",
            };
            centered(host, d, Text::translate("cobblemon.ui.pokedex.scan.registered_suffix", vec![Text::translate(kind, vec![])]), cx, cy - 8.0 + 4.0);
        }
    } else if c.scanning_progress > 0.0 {
        let p = c.scanning_progress;
        let center = (if p > MAX_SCAN_PROGRESS - 10.0 { MAX_SCAN_PROGRESS - p } else { p }) * 0.1;
        let a = opacity.min(center).max(0.0);
        scan_tex(d, "scan/scan_unknown", [0.0, 0.0, 34.0, 46.0], [cx - 17.0, cy - 23.0 + 2.0, 34.0, 46.0], a);
        let turn = c.inner_ring_rotation * 0.5;
        turned(d, super::scan_rings::POINTER, (0, 6), [cx, cy], [-36.0, -5.0], turn, a);
        turned(d, super::scan_rings::POINTER, (6, 12), [cx, cy], [24.0, -5.0], turn, a);
    } else if c.view_info_ticks > 0 {
        let a = opacity.min(c.view_info_ticks as f32 * 0.1).max(0.0);
        let t = c.view_info_ticks as f32;
        scan_tex(d, "scan/pointer", [0.0, 0.0, 6.0, 10.0], [cx - 6.0 - 30.0 + t, cy - 5.0, 6.0, 10.0], a);
        scan_tex(d, "scan/pointer", [6.0, 0.0, 6.0, 10.0], [cx + 30.0 - t, cy - 5.0, 6.0, 10.0], a);
    }
}

/// renderScanRings: outer and inner rings, and the 40 tick pairs of the middle ring that the scan's progress eats.
fn rings(d: &mut dyn DrawContext, c: &Ctx, cx: f32, cy: f32, opacity: f32) {
    let rotation = c.usage_intervals % 360.0;
    turned(d, super::scan_rings::OUTER, (0, 116), [cx, cy], [-58.0, -58.0], -rotation * 0.5, opacity);
    let mut alpha = opacity;
    let mut segments = 40;
    if c.scanning_progress > 0.0 {
        if c.scanning_progress < 20.0 {
            alpha -= c.scanning_progress * 0.05;
        } else {
            segments = ((c.scanning_progress - 20.0) / 2.0).floor().max(0.0) as i32;
        }
    }
    // scan_ring_middle: a 100x1 line, opaque (0x27ECFF at 0.8) for 5 pixels at each end.
    let color = argb(0x27ECFF, (alpha * 0.8).clamp(0.0, 1.0));
    for i in 0..segments.max(0) {
        let a = ((i as f32 * 4.5) + rotation * 0.5).to_radians();
        let (cos, sin) = (a.cos(), a.sin());
        for (r0, r1) in [(45.0f32, 50.0f32), (-50.0, -45.0)] {
            let p = |r: f32, o: f32| [cx + r * cos - o * sin, cy + r * sin + o * cos];
            d.quad([p(r0, -0.5), p(r1, -0.5), p(r1, 0.5), p(r0, 0.5)], color);
        }
    }
    turned(d, super::scan_rings::INNER, (0, 84), [cx, cy], [-42.0, -42.0], -c.inner_ring_rotation, opacity);
}

/// A texture blitted under rotateZ(deg) about `pivot`, from its texel runs (scan_rings.rs): GUI drawing has no
/// rotation or textured quad, so each run of equal texels in columns [cols) is one turned solid quad at `origin`.
fn turned(d: &mut dyn DrawContext, runs: &[(u8, u8, u8, u32)], cols: (u8, u8), pivot: [f32; 2], origin: [f32; 2], deg: f32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let (sin, cos) = deg.to_radians().sin_cos();
    let p = |x: f32, y: f32| [pivot[0] + x * cos - y * sin, pivot[1] + x * sin + y * cos];
    for &(x0, x1, y, c) in runs {
        let (x0, x1) = (x0.max(cols.0), x1.min(cols.1));
        if x0 >= x1 {
            continue;
        }
        let a = ((c >> 24) as f32 * alpha.min(1.0)) as u32;
        let (l, r, t) = (origin[0] + (x0 - cols.0) as f32, origin[0] + (x1 - cols.0) as f32, origin[1] + y as f32);
        d.quad([p(l, t), p(r, t), p(r, t + 1.0), p(l, t + 1.0)], a << 24 | (c & 0xFFFFFF));
    }
}

/// renderInfoFrames: up to four frames around the rings (only three for a Pokémon not owned), with level, name
/// and gender, size, and type.
fn info_frames(host: &dyn ClientHost, d: &mut dyn DrawContext, c: &Ctx, cx: f32, cy: f32, opacity: f32) {
    if c.focus_intervals <= 0.0 {
        return;
    }
    let mut shown = 0;
    for (index, left) in c.frames.iter().enumerate() {
        let Some(left) = *left else { continue };
        if shown > 2 && !c.owned {
            continue;
        }
        shown += 1;
        let inner = index == 1 || index == 2;
        let (fw, fh) = if inner { (120.0, 20.0) } else { (92.0, 55.0) };
        let xo = if inner { -177.0 } else { -120.0 } + if left { 0.0 } else if inner { 234.0 } else { 148.0 };
        let yo = match index { 0 => -80.0, 1 => -26.0, 2 => 6.0, _ => 25.0 };
        let side = if left { "left" } else { "right" };
        scan_tex(d, &format!("scan/scan_info_frame_{side}_{index}"), [0.0, c.focus_intervals.ceil() * fh, fw, fh], [cx + xo, cy + yo, fw, fh], opacity);
        let xt = if inner { (120.0 - 28.0) / 2.0 + if left { 0.0 } else { 28.0 } } else { 92.0 / 2.0 };
        let yt = match index { 0 => 5.0, 1 => 4.0, 2 => 8.0, _ => 42.0 };
        if c.focus_intervals != FOCUS_INTERVALS {
            continue;
        }
        let Some(f) = &c.focus else { continue };
        let (tx, ty) = (cx + xo + xt, cy + yo + yt);
        match shown {
            1 => centered(host, d, Text::translate("cobblemon.ui.lv.number", vec![Text::literal(f.level.to_string())]), tx, ty),
            2 => {
                let yn = if f.trainer { 2.0 } else { 0.0 };
                if f.trainer {
                    let t = Text::translate("cobblemon.ui.pokedex.scan.trainer_owned", vec![]);
                    let w = host.text_width(&t).unwrap_or(0) as f32;
                    text(d, t, tx, ty - yn, 0.5, 1.0, true, Some(w));
                }
                let name = Text::translate(format!("cobblemon.species.{}.name", f.species), vec![]).with_style(style(true, true, None));
                let nw = host.text_width(&name).unwrap_or(0) as f32;
                text(d, name, tx, ty + yn, 1.0, 1.0, true, Some(nw));
                if f.gender != "N" {
                    let male = f.gender == "M";
                    let sym = Text::literal(if male { "♂" } else { "♀" }).with_style(style(true, true, Some(if male { "#32CBFF" } else { "#FC5454" })));
                    text(d, sym, tx + 2.0 + (nw / 2.0).floor(), ty + yn, 1.0, 1.0, true, None);
                }
                if c.owned {
                    blit(d, "battle/battle_owned_indicator", [0.0, 0.0, 10.0, 10.0], [tx - 7.0 - (nw / 2.0).floor(), ty + yn + 2.0, 5.0, 5.0], 0xFFFFFFFF);
                }
            }
            3 => {
                let size = if f.alpha {
                    Text::translate("cobblemon.ui.pokemon.alpha", vec![])
                } else {
                    let key = format!("cobblemon.size_category.{}", crate::spawn::alpha::size_category(f.scale as f64).to_lowercase());
                    Text::translate("cobblemon.size_category.prefix", vec![Text::translate(&key, vec![])])
                };
                centered(host, d, size, tx, ty);
            }
            _ => {
                let names: Vec<String> = f.types.iter().map(|t| host.translate(&format!("cobblemon.type.{t}")).unwrap_or_else(|| t.clone())).collect();
                let typ = Text::translate("cobblemon.type.suffix", vec![Text::literal(names.join("/"))]);
                let w = host.text_width(&typ.clone().with_style(style(true, true, None))).unwrap_or(0) as f32;
                if w > 92.0 - 8.0 && names.len() > 1 {
                    let full = host.text_string(&typ).unwrap_or_default();
                    let (a, b) = full.split_once('/').unwrap_or((&full, ""));
                    centered(host, d, Text::literal(format!("{a}/")), tx, ty - 4.0);
                    centered(host, d, Text::literal(b), tx, ty + 3.0);
                } else {
                    centered(host, d, typ, tx, ty);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_focus_invalidates_old_replies_and_does_not_poll_when_answered() {
        let mut c = Ctx { used_ticks: 6, ..Default::default() };
        track_target(&mut c, Some(42));
        let first = c.request;
        assert_eq!(c.outbox.len(), 1);
        c.used_ticks += 9;
        track_target(&mut c, Some(42));
        assert_eq!(c.outbox.len(), 1);
        c.used_ticks += 1;
        track_target(&mut c, Some(42));
        assert_eq!(c.outbox.len(), 2);
        c.answered = true;
        c.used_ticks += 20;
        track_target(&mut c, Some(42));
        assert_eq!(c.outbox.len(), 2);
        c.scanning_progress = 35.0;
        track_target(&mut c, None);
        assert_eq!(c.scanning_progress, 0.0);
        track_target(&mut c, Some(42));
        assert_ne!(c.request, first);
        assert_eq!(c.outbox.len(), 4);
        assert_eq!(look_vector([0.0, 0.0]), [0.0, 0.0, 1.0]);
        assert!((look_vector([90.0, 0.0])[0] + 1.0).abs() < 1e-9);
        assert!((look_vector([0.0, -90.0])[1] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ray_and_zoom() {
        assert_eq!(ray_box([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 10.0, [2.0, -1.0, -1.0], [3.0, 1.0, 1.0]), Some(2.0));
        assert_eq!(ray_box([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 1.5, [2.0, -1.0, -1.0], [3.0, 1.0, 1.0]), None);
        assert_eq!(ray_box([0.0, 5.0, 0.0], [1.0, 0.0, 0.0], 10.0, [2.0, -1.0, -1.0], [3.0, 1.0, 1.0]), None);
        let step = (ZOOM_BASE_FOV.ln() - ZOOM_TARGET_FOV.ln()) / ZOOM_MAX_STEP;
        let max = (ZOOM_BASE_FOV.ln() - ZOOM_MAX_STEP * step).exp() / ZOOM_BASE_FOV;
        assert!((max - 0.125).abs() < 1e-4);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("pokedex::scan::INBOX", INBOX.lock().map_or(0, |g| g.len())));
    out.push(("pokedex::scan::STARTS", STARTS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("pokedex::scan::FOCUS", FOCUS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("pokedex::scan::PENDING", PENDING.lock().map_or(0, |g| g.len())));
}
