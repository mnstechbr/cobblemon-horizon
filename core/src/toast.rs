//! Cobblemon's toasts: api/toast/Toast (server), ToastPacket, and the client's ToastTracker and CobblemonToast drawn
//! as the vanilla ToastManager slides them in at the top right. The wallpaper-unlocked toast (PCStore.unlockWallpaper)
//! is sent through here. `slot` is the ToastManager's 5 slots and queue, shared with the starter toast
//! (starter/client.rs) and the "New TMs learned" one (items/tm.rs).
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, SoundPlay, Text};
use serde_json::{json, Value};

use crate::battle::ui::text;

pub const TOAST: &str = "cobblemon:toast";

/// Toast.VANILLA_BACKGROUND_SPRITE and VANILLA_PROGRESS_COLOR.
pub const FRAME: &str = "minecraft:toast/advancement";
pub const PROGRESS_COLOR: u32 = 0xFFE6_6EE7;

/// One ToastPacket: title and description as text component JSON (`{"translate": ...}`), item ids to show in turn,
/// the frame sprite, progress (outside 0..1: no bar) and its colour, `duration_ms` after which it hides by itself
/// (CobblemonToast.durationMs), and `expire_s` (Toast.expireAfter: the server's HIDE after that long).
pub struct Toast<'a> {
    pub id: &'a str,
    pub title: Value,
    pub description: Value,
    pub icons: Vec<String>,
    pub frame: &'a str,
    pub progress: f32,
    pub progress_color: u32,
    pub duration_ms: Option<u64>,
    pub expire_s: Option<f32>,
}

/// Server: shows (or updates, by id) the toast for `player`; `hide` is Behaviour.HIDE.
pub fn send(host: &mut dyn ServerHost, player: u128, t: &Toast, hide: bool) {
    let msg = json!({
        "id": t.id, "title": t.title, "desc": t.description, "icons": t.icons, "frame": t.frame,
        "p": t.progress, "c": t.progress_color, "d": t.duration_ms, "x": t.expire_s, "hide": hide,
    });
    // Toast's listeners: one that logs in again before it expires is sent it again.
    if let Some(x) = t.expire_s.filter(|_| !hide) {
        let mut l = LISTENED.lock().unwrap_or_else(|e| e.into_inner());
        l.retain(|e| e.2 > Instant::now() && !(e.0 == player && e.1["id"] == msg["id"]));
        l.push((player, msg.clone(), Instant::now() + std::time::Duration::from_secs_f32(x)));
    }
    send_raw(host, player, &msg);
}

fn send_raw(host: &mut dyn ServerHost, player: u128, msg: &Value) {
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(TOAST.into()), PayloadBytes(msg.to_string().into_bytes()));
    }
}

/// Toasts sent with an expiry, until it: (player, packet, expires).
static LISTENED: Mutex<Vec<(u128, Value, Instant)>> = Mutex::new(Vec::new());

/// Toast's SERVER_PLAYER_LOGIN subscription: the player's live toasts again, with the time they have left.
pub fn resend(host: &mut dyn ServerHost, player: u128) {
    let now = Instant::now();
    let msgs: Vec<Value> = LISTENED.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|e| e.0 == player && e.2 > now)
        .map(|e| { let mut m = e.1.clone(); m["x"] = json!((e.2 - now).as_secs_f32()); m }).collect();
    for m in msgs {
        send_raw(host, player, &m);
    }
}

// ---- client: ToastManager's slots ----

/// ToastManager: the visible toasts' keys, first slot and slot count, then the queue (key, slot count). Each toast's
/// drawer asks for its slot every frame it is alive; one not asked for in a frame is done and frees its slots.
struct Slots {
    visible: Vec<(String, usize, usize, bool)>,
    queued: Vec<(String, usize, bool)>,
}

static SLOTS: Mutex<Slots> = Mutex::new(Slots { visible: Vec::new(), queued: Vec::new() });
const SLOT_COUNT: usize = 5;

/// Start of a frame's toasts: the toasts not drawn last frame leave, then queued ones take free slots in order
/// (ToastManager.render's removeIf over the queue with findFreeIndex).
pub fn frame() {
    let mut s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    s.visible.retain(|v| v.3);
    s.queued.retain(|q| q.2);
    for v in s.visible.iter_mut() { v.3 = false; }
    let mut i = 0;
    while i < s.queued.len() {
        let k = s.queued[i].1.clamp(1, SLOT_COUNT);
        let free = |at: usize, s: &Slots| s.visible.iter().all(|v| at + k <= v.1 || v.1 + v.2 <= at);
        match (0..=SLOT_COUNT - k).find(|&at| free(at, &s)) {
            Some(at) => { let (key, _, _) = s.queued.remove(i); s.visible.push((key, at, k, true)); }
            None => { s.queued[i].2 = false; i += 1; }
        }
    }
    for q in s.queued.iter_mut() { q.2 = false; }
}

/// The y of the toast `key` (`slots` 32-pixel slots tall), or None while it waits in the queue (addToast on first ask).
pub fn slot(key: &str, slots: usize) -> Option<f32> {
    let mut s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = s.visible.iter_mut().find(|v| v.0 == key) {
        v.3 = true;
        return Some(v.1 as f32 * 32.0);
    }
    match s.queued.iter_mut().find(|q| q.0 == key) {
        Some(q) => q.2 = true,
        None => s.queued.push((key.to_owned(), slots, true)),
    }
    None
}

/// PCStore.unlockWallpaper's notification: "Wallpaper unlocked" with the wallpaper's quoted name (or "unknown
/// wallpaper"), the PC as icon, gone after 5 s.
pub fn wallpaper_unlocked(host: &mut dyn ServerHost, player: u128, display_name: Option<&str>) {
    let description = match display_name {
        Some(name) => json!(["\"", {"translate": name}, "\""]),
        None => json!({"translate": "cobblemon.unknown_wallpaper"}),
    };
    let id = format!("wallpaper:{}", display_name.unwrap_or(""));
    let t = Toast {
        id: &id,
        title: json!({"translate": "cobblemon.wallpaper_unlocked"}),
        description,
        icons: vec!["cobblemon:pc".into()],
        frame: FRAME,
        progress: -1.0,
        progress_color: PROGRESS_COLOR,
        duration_ms: None,
        expire_s: Some(5.0),
    };
    send(host, player, &t, false);
}

// ---- client: ToastTracker / CobblemonToast ----

struct Shown {
    id: String,
    icons: Vec<String>,
    /// Text component JSON, read as Text when drawn.
    title: Value,
    desc: Value,
    frame: String,
    progress: f32,
    color: u32,
    duration: Option<u64>,
    /// When it was first drawn (ms) and when it is to hide (expireAfter).
    start: Option<u64>,
    expire_at: Option<u64>,
    expire_s: Option<f32>,
    /// nextVisibility is SHOW.
    show: bool,
    /// The slide: showing, when it started (ms), portion at the last frame.
    slide: Option<(bool, u64, f32)>,
    last_progress: f32,
    last_time: u64,
}

static TOASTS: Mutex<Vec<Shown>> = Mutex::new(Vec::new());

pub struct ToastHandler;

impl IPayloadHandler for ToastHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let Ok(v) = serde_json::from_slice::<Value>(&payload.0) {
            show(&v);
        }
        Ok(())
    }
}

/// ToastTracker.handle for a ToastPacket in its JSON form; client-made toasts (PartyTutorialToasts) come in here too.
pub fn show(v: &Value) {
    let (title, desc) = (v["title"].clone(), v["desc"].clone());
    let id = v["id"].as_str().unwrap_or_default().to_string();
    let icons: Vec<String> = v["icons"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(String::from)).collect();
    let mut all = TOASTS.lock().unwrap_or_else(|e| e.into_inner());
    // ToastTracker.handle: a new id makes a toast, a known one is updated (CobblemonToast.updateFrom)
    let i = match all.iter().position(|t| t.id == id) {
        Some(i) => i,
        None => {
            all.push(Shown {
                id, icons: vec![], title: Value::Null, desc: Value::Null, frame: String::new(), progress: -1.0,
                color: 0, duration: v["d"].as_u64(), start: None, expire_at: None, expire_s: None, show: true, slide: None,
                last_progress: 0.0, last_time: 0,
            });
            all.len() - 1
        }
    };
    let t = &mut all[i];
    t.icons.extend(icons);
    t.title = title;
    t.desc = desc;
    t.frame = v["frame"].as_str().unwrap_or(FRAME).to_string();
    t.progress = v["p"].as_f64().unwrap_or(-1.0) as f32;
    t.color = v["c"].as_u64().unwrap_or(0) as u32;
    t.last_progress = t.last_progress.min(t.progress);
    t.show = v["hide"] != true;
    t.expire_s = v["x"].as_f64().map(|x| x as f32).or(t.expire_s);
}

/// ToastInstance.SLIDE_ANIMATION_DURATION_MS.
const SLIDE_MS: u64 = 600;

/// The vanilla ToastManager: each toast slides in from the right in its slot of 32 pixels, its frame grown
/// by 10 pixels a description line past the first (CobblemonToast.render).
pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    if !host.playing() {
        return;
    }
    let now = host.millis();
    let [w, _] = d.size();
    let mut all = TOASTS.lock().unwrap_or_else(|e| e.into_inner());
    let sound = |s: &str| { host.play_local_sound(&SoundPlay::ui(s), 0); };
    all.retain_mut(|t| {
        if t.icons.is_empty() || (t.start.is_none() && !t.show) {
            return false;
        }
        let text_of = |v: &Value| host.text_from_json(&v.to_string()).ok().flatten().unwrap_or_else(|| Text::literal(""));
        let (title, desc) = (text_of(&t.title), text_of(&t.desc));
        let lines = host.text_split(&desc, 125).unwrap_or_default();
        let h = 32.0 + lines.len().saturating_sub(1) as f32 * 10.0;
        let Some(y) = slot(&format!("toast:{}", t.id), (h / 32.0).ceil() as usize) else { return true };
        let start = *t.start.get_or_insert(now);
        if let (Some(x), None) = (t.expire_s, t.expire_at) {
            t.expire_at = Some(start + (x * 1000.0) as u64);
        }
        let elapsed = now.saturating_sub(start);
        let want = t.show && t.duration.is_none_or(|dur| elapsed < dur) && t.expire_at.is_none_or(|at| now < at);
        // ToastInstance.update: a visibility change restarts the slide from where it is, with its sound
        match t.slide {
            None => { t.slide = Some((true, now, 0.0)); sound("minecraft:ui.toast.in"); }
            Some((showing, _, portion)) if showing != want => {
                t.slide = Some((want, now.saturating_sub(((1.0 - portion) * SLIDE_MS as f32) as u64), portion));
                sound(if want { "minecraft:ui.toast.in" } else { "minecraft:ui.toast.out" });
            }
            _ => {}
        }
        let Some((showing, s0, _)) = t.slide else { return false };
        let f = (now.saturating_sub(s0) as f32 / SLIDE_MS as f32).clamp(0.0, 1.0);
        if !showing && f >= 1.0 {
            return false;
        }
        let portion = if showing { f * f } else { 1.0 - f * f };
        t.slide = Some((showing, s0, portion));
        let x = w - 160.0 * portion;
        // blitSprite(frameTexture): the GUI sprite at textures/gui/sprites/<path> of its namespace.
        let frame = match t.frame.split_once(':') {
            Some(("minecraft", p)) => format!("gui/sprites/{p}"),
            Some((ns, p)) => format!("{ns}:gui/sprites/{p}"),
            None => format!("gui/sprites/{}", t.frame),
        };
        d.sprite(&frame, [0.0, 0.0, 160.0, 32.0], [x, y, 160.0, h], None);
        text(d, title, x + 30.0, y + 7.0, 1.0, 1.0, false, None);
        for (i, line) in lines.into_iter().enumerate() {
            text(d, line, x + 30.0, y + 18.0 + 9.0 * i as f32, 1.0, 1.0, false, None);
        }
        // each icon twice over the duration, else every 500 ms
        let n = t.icons.len() as u64;
        let icon = match t.duration.filter(|d| *d > 0) {
            Some(dur) => {
                let per = (dur / (n * 2)).max(1);
                ((elapsed / per).min(n * 2 - 1) / 2) as usize
            }
            None => ((elapsed / 500) % n) as usize,
        };
        if let Some((species, form)) = t.icons[icon].strip_prefix("dex_portrait:").and_then(|s| s.split_once(':')) {
            if let Some(f) = crate::pokedex::data().species.get(species).and_then(|sp| sp.form_named(form)) {
                crate::pokedex::client::slot_model(d, species, &f.aspects, x + 2.0, y + 4.0,
                    [x + 2.0, y + 4.0, x + 27.0, y + 28.0]);
            }
        } else {
            crate::items::client::item_icon(host, d, &t.icons[icon], [x + 8.0, y + 8.0], 16.0);
        }
        if (0.0..=1.0).contains(&t.progress) {
            d.fill([x + 3.0, y + 28.0, 154.0, 1.0], 0xFFFF_FFFF);
            let k = (now.saturating_sub(t.last_time) as f32 / 100.0).clamp(0.0, 1.0);
            let p = t.last_progress + (t.progress - t.last_progress) * k;
            d.fill([x + 3.0, y + 28.0, (154.0 * p).floor(), 1.0], t.color | 0xFF00_0000);
            t.last_progress = p;
        }
        t.last_time = now;
        true
    });
}

#[cfg(test)]
#[test]
fn queues_into_free_slots() {
    // Four one-slot toasts and a two-slot one: the fifth waits until one of the first leaves.
    let draw = |keys: &[(&str, usize)]| { frame(); keys.iter().map(|&(k, n)| slot(k, n)).collect::<Vec<_>>() };
    let all = [("a", 1), ("b", 1), ("c", 1), ("d", 1), ("e", 2)];
    assert_eq!(draw(&all), vec![None; 5]);
    assert_eq!(draw(&all), vec![Some(0.0), Some(32.0), Some(64.0), Some(96.0), None]);
    assert_eq!(draw(&all[1..]), vec![Some(32.0), Some(64.0), Some(96.0), None]);
    // "a" left: slot 0 is free but only one slot, so "e" still waits until "b" goes too.
    assert_eq!(draw(&all[2..]), vec![Some(64.0), Some(96.0), None]);
    assert_eq!(draw(&all[2..]), vec![Some(64.0), Some(96.0), Some(0.0)]);
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("toast::LISTENED", LISTENED.lock().map_or(0, |g| g.len())));
    out.push(("toast::TOASTS", TOASTS.lock().map_or(0, |g| g.len())));
}
