//! "Report a bug": a logo button on the pause menu (and `/cobblemon bugreport`) opens this screen. It says what is
//! sent, and only on Send: uploads the redacted game log to mclo.gs (curl, off the render thread), saves a local copy
//! under <game>/cobblemon-bug-reports/<time>/, and opens a prefilled GitHub issue in the browser.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use mod_api::client::widgets::{Button, Outcome, TextField, WidgetId, Widgets};
use mod_api::{ClientHost, DrawContext, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, RegistrationContext, Text};

use crate::battle::ui::{blit, hovered, style, text};

/// Public bug tracker (issues only; the source lives in the private ports repo).
const ISSUES_URL: &str = "https://github.com/mnstechbr/cobblemon-horizon/issues/new";
const PASTE_URL: &str = "https://api.mclo.gs/1/log";
/// S→C: `/cobblemon bugreport` asks the client to open this screen.
pub const OPEN: &str = "cobblemon:open_bug_report";
const MOD: &str = "cobblemon";
const LOG_LINES: usize = 2000;
const URL_MAX: usize = 7000;
const W: f32 = 300.0;

struct Info {
    game_dir: PathBuf,
    mod_version: String,
    horizon: String,
    minecraft: String,
    started: SystemTime,
}

static INFO: OnceLock<Info> = OnceLock::new();

/// From `register`: the instance folder, the versions and the session start.
pub fn remember(cx: &RegistrationContext) {
    let dir = match cx.instance_dir() {
        #[cfg(unix)]
        Ok(mod_api::InstanceDirectory::Unix(b)) => Some(PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b.clone()))),
        #[cfg(windows)]
        Ok(mod_api::InstanceDirectory::Windows(w)) => Some(PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(w))),
        _ => None,
    };
    let _ = INFO.set(Info {
        game_dir: dir.or_else(|| std::env::current_dir().ok()).unwrap_or_default(),
        mod_version: cx.mods().get(MOD).map_or_else(|| env!("CARGO_PKG_VERSION").to_owned(), |p| p.version().to_owned()),
        horizon: cx.horizon_version().to_owned(),
        minecraft: cx.game_version().to_owned(),
        started: SystemTime::now(),
    });
}

fn info() -> Option<&'static Info> {
    INFO.get()
}

#[derive(Clone)]
enum Status {
    Idle,
    Sending,
    /// The mclo.gs link (None when the upload failed), the local folder, whether a screenshot was attached.
    Done(Option<String>, String, bool),
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);

struct State {
    w: Widgets,
    desc: WidgetId,
    send: WidgetId,
    cancel: WidgetId,
    /// The newest screenshots: file name, path, age in seconds.
    shots: Vec<(String, PathBuf, u64)>,
    picked: Option<usize>,
    crash: Option<PathBuf>,
    size: [f32; 2],
    ticks: u32,
    close: bool,
}

static S: Mutex<Option<State>> = Mutex::new(None);
static OPENING: AtomicBool = AtomicBool::new(false);

pub struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    fn handle(&self, _: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        OPENING.store(true, Ordering::Relaxed);
        Ok(())
    }
}

pub fn is_open() -> bool {
    S.lock().unwrap().is_some()
}

fn age(p: &Path) -> Option<(SystemTime, u64)> {
    let t = std::fs::metadata(p).and_then(|m| m.modified()).ok()?;
    Some((t, SystemTime::now().duration_since(t).map_or(0, |d| d.as_secs())))
}

/// The newest files in `dir` that `keep` accepts, newest first.
fn newest(dir: &Path, n: usize, keep: impl Fn(&str) -> bool) -> Vec<(String, PathBuf, SystemTime, u64)> {
    let mut v: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (t, a) = age(&e.path())?;
            keep(&name).then(|| (name, e.path(), t, a))
        })
        .collect();
    v.sort_by(|a, b| b.2.cmp(&a.2));
    v.truncate(n);
    v
}

pub fn client_tick(host: &mut dyn ClientHost) {
    if OPENING.swap(false, Ordering::Relaxed) {
        let Some(i) = info() else { return };
        let mut w = Widgets::new();
        let desc = w.add_text_field(TextField::new([0.0, 0.0, W, 20.0], 256));
        let send = w.add_button(Button::new([0.0; 4], Text::translate("cobblemon.bug_report.send", vec![])));
        let cancel = w.add_button(Button::new([0.0; 4], Text::translate("gui.cancel", vec![])));
        w.set_focus(&*host, Some(desc));
        let shots = newest(&i.game_dir.join("screenshots"), 5, |n| n.ends_with(".png") && !n.ends_with("-hdr.png"))
            .into_iter().map(|(n, p, _, a)| (n, p, a)).collect();
        let crash = newest(&i.game_dir.join("crash-reports"), 1, |n| n.ends_with(".txt"))
            .into_iter().find(|c| c.2 > i.started).map(|c| c.1);
        *STATUS.lock().unwrap() = Status::Idle;
        *S.lock().unwrap() = Some(State { w, desc, send, cancel, shots, picked: None, crash, size: [0.0; 2], ticks: 0, close: false });
        host.mod_screen_open(MOD);
        return;
    }
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    s.ticks += 1;
    if s.close {
        *g = None;
        drop(g);
        host.mod_screen_close(MOD);
    } else if s.ticks > 2 && host.mod_screen() != Some(MOD) {
        *g = None;
    }
}

// ---- the pause menu's button -----------------------------------------------------------------------------------

/// Where the last frame drew it: the click hook's event has no GUI size of its own.
static PAUSE_BUTTON: Mutex<[f32; 4]> = Mutex::new([0.0; 4]);

/// screen_render_post on `paused`: the logo button in the bottom-left corner, clear of vanilla's centred grid.
pub fn draw_pause_button(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let size = d.size();
    let r = [4.0, size[1] - 24.0, 20.0, 20.0];
    *PAUSE_BUTTON.lock().unwrap() = r;
    let over = hovered(mouse, r);
    let sprite = if over { "widget/button_highlighted" } else { "widget/button" };
    let _ = d.gui_paint(&[mod_api::GuiDraw::Sprite { sprite: sprite.into(), x: r[0] as i32, y: r[1] as i32, w: 20, h: 20, region: None, color: 0xFFFFFFFF, blend: mod_api::client::hud_layout::Blend::Textured }]);
    blit(d, "bug_report/logo", [0.0, 0.0, 32.0, 32.0], [r[0] + 2.0, r[1] + 2.0, 16.0, 16.0], 0xFFFFFFFF);
    text(d, Text::translate("cobblemon.bug_report.button", vec![]), r[0] + r[2] + 4.0, r[1] + 6.0, 1.0, 1.0, true, None);
    if over {
        let lines = host.text_split(&Text::translate("cobblemon.bug_report.tooltip", vec![]), 200).unwrap_or_default();
        let _ = d.gui_tooltip(&lines, mouse);
    }
}

/// screen_mouse_button_pressed_pre on `paused`: true when the button took the click (the screen opens next tick).
pub fn click_pause_button(mouse: [f32; 2]) -> bool {
    let hit = hovered(mouse, *PAUSE_BUTTON.lock().unwrap());
    if hit {
        OPENING.store(true, Ordering::Relaxed);
    }
    hit
}

// ---- the report screen -----------------------------------------------------------------------------------------

fn row_rect(s: &State, i: usize) -> [f32; 4] {
    [(s.size[0] / 2.0).floor() - W / 2.0, 146.0 + i as f32 * 11.0, W, 11.0]
}

fn ago(secs: u64) -> Text {
    let (n, unit) = match secs {
        s if s < 3600 => ((s / 60).max(1), "m"),
        s if s < 86400 => (s / 3600, "h"),
        s => (s / 86400, "d"),
    };
    Text::translate(format!("cobblemon.bug_report.age.{unit}"), vec![Text::literal(n.to_string())])
}

fn gray(t: Text) -> Text {
    t.with_style(style(false, false, Some("gray")))
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    let Some(i) = info() else { return };
    let size = d.size();
    s.size = size;
    let (w, h) = (size[0], size[1]);
    let cx = (w / 2.0).floor();
    let x = cx - W / 2.0;
    let status = STATUS.lock().unwrap().clone();
    let empty = s.w.text_field(s.desc).is_none_or(|t| t.value().trim().is_empty());
    if let Some(t) = s.w.text_field_mut(s.desc) {
        t.rect = [x, 32.0, W, 20.0];
    }
    if let Some(b) = s.w.button_mut(s.send) {
        b.rect = [cx - 152.0, h - 26.0, 150.0, 20.0];
        b.active = !empty && matches!(status, Status::Idle | Status::Failed(_));
    }
    if let Some(b) = s.w.button_mut(s.cancel) {
        b.rect = [cx + 2.0, h - 26.0, 150.0, 20.0];
        b.label = Text::translate(if matches!(status, Status::Done(..)) { "gui.done" } else { "gui.cancel" }, vec![]);
    }
    host.apply_screen_blur();
    d.draw_menu_background([0.0, 0.0, w, h], true);
    let title = Text::translate("cobblemon.bug_report.title", vec![]);
    let tw = host.text_width(&title).unwrap_or(0) as f32;
    text(d, title, cx, 8.0, 1.0, 1.0, true, Some(tw));
    text(d, Text::translate("cobblemon.bug_report.description", vec![]), x, 22.0, 1.0, 1.0, true, None);
    // What is sent, said before sending.
    text(d, Text::translate("cobblemon.bug_report.sent_automatically", vec![]), x, 60.0, 1.0, 1.0, true, None);
    let crash = s.crash.as_ref().and_then(|p| p.file_name()).map_or_else(
        || Text::translate("cobblemon.bug_report.crash.none", vec![]),
        |n| Text::literal(n.to_string_lossy().into_owned()),
    );
    let lit = |v: &str| Text::literal(v.to_owned());
    let items = [
        Text::translate("cobblemon.bug_report.item.log", vec![]),
        Text::translate("cobblemon.bug_report.item.crash", vec![crash]),
        Text::translate("cobblemon.bug_report.item.versions", vec![lit(&i.mod_version), lit(&i.horizon), lit(&i.minecraft), lit(&os())]),
        Text::translate("cobblemon.bug_report.item.where", vec![]),
    ];
    for (k, t) in items.into_iter().enumerate() {
        text(d, gray(t), x + 4.0, 72.0 + k as f32 * 10.0, 1.0, 1.0, false, None);
    }
    text(d, Text::translate("cobblemon.bug_report.screenshot", vec![]), x, 120.0, 1.0, 1.0, true, None);
    text(d, gray(Text::translate("cobblemon.bug_report.screenshot.hint", vec![])), x + 4.0, 132.0, 1.0, 1.0, false, None);
    if s.shots.is_empty() {
        text(d, gray(Text::translate("cobblemon.bug_report.screenshot.none", vec![])), x + 4.0, 148.0, 1.0, 1.0, false, None);
    }
    for k in 0..s.shots.len() {
        let r = row_rect(s, k);
        let on = s.picked == Some(k);
        if on || hovered(mouse, r) {
            d.fill(r, if on { 0x6000AA00 } else { 0x40FFFFFF });
        }
        let (name, _, a) = &s.shots[k];
        let t = lit(&format!("{} {name}  ", if on { "[x]" } else { "[ ]" })).append(gray(ago(*a)));
        text(d, t, r[0] + 4.0, r[1] + 2.0, 1.0, 1.0, false, None);
    }
    let line = match &status {
        Status::Idle => None,
        Status::Sending => Some(Text::translate("cobblemon.bug_report.sending", vec![])),
        Status::Done(link, folder, shot) => {
            let mut t = match link {
                Some(_) => Text::translate("cobblemon.bug_report.sent", vec![lit(folder)]),
                None => Text::translate("cobblemon.bug_report.upload_failed", vec![lit(folder)]),
            };
            if *shot {
                t = t.append(Text::literal(" ")).append(Text::translate("cobblemon.bug_report.drag_screenshot", vec![]).with_style(style(true, false, Some("yellow"))));
            }
            Some(t)
        }
        Status::Failed(e) => Some(Text::translate("cobblemon.bug_report.failed", vec![lit(e)]).with_style(style(false, false, Some("red")))),
    };
    if let Some(t) = line {
        let lines = host.text_split(&t, (w - 20.0) as i32).unwrap_or_default();
        let top = h - 30.0 - lines.len() as f32 * 10.0;
        for (k, l) in lines.into_iter().enumerate() {
            let lw = host.text_width(&l).unwrap_or(0) as f32;
            text(d, l, cx, top + k as f32 * 10.0, 1.0, 1.0, true, Some(lw));
        }
    }
    let _ = s.w.draw(d, host, mouse);
}

pub fn click(host: &dyn ClientHost, mouse: [f32; 2], mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if let Some(k) = (0..s.shots.len()).find(|&k| hovered(mouse, row_rect(s, k))) {
        s.picked = if s.picked == Some(k) { None } else { Some(k) };
        return true;
    }
    let o = s.w.mouse_pressed(host, mouse, 0, mods);
    outcome(s, o);
    true
}

pub fn release() {
    if let Some(s) = S.lock().unwrap().as_mut() {
        s.w.mouse_released(0);
    }
}

pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if key == "key.keyboard.escape" {
        return false;
    }
    let o = s.w.key_pressed(host, key, mods);
    outcome(s, o);
    true
}

pub fn char_typed(host: &dyn ClientHost, ch: char) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    let o = s.w.char_typed(host, ch);
    outcome(s, o);
    true
}

fn outcome(s: &mut State, o: Outcome) {
    match o {
        Outcome::Pressed(id) if id == s.cancel => s.close = true,
        Outcome::Pressed(id) if id == s.send && s.w.button(id).is_some_and(|b| b.active) => {
            let desc = s.w.text_field(s.desc).map(|t| t.value().trim().to_owned()).unwrap_or_default();
            let shot = s.picked.and_then(|k| s.shots.get(k)).map(|x| x.1.clone());
            let crash = s.crash.clone();
            *STATUS.lock().unwrap() = Status::Sending;
            std::thread::spawn(move || {
                let st = send(&desc, shot, crash).unwrap_or_else(|e| Status::Failed(e.to_string()));
                *STATUS.lock().unwrap() = st;
            });
        }
        _ => {}
    }
}

// ---- sending (worker thread) -----------------------------------------------------------------------------------

fn os() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The user's home folder becomes `~` and their OS user name `<user>`.
fn redact(t: &str, home: &str, user: &str) -> String {
    let mut t = t.to_owned();
    if !home.is_empty() {
        t = t.replace(home, "~").replace(&home.replace('\\', "/"), "~");
    }
    // A name this short would rewrite ordinary words.
    if user.chars().count() >= 3 {
        t = t.replace(user, "<user>");
    }
    t
}

/// RFC 3986 percent-encoding of everything but the unreserved characters.
fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `YYYY-MM-DD_HH-MM-SS` in UTC (Hinnant's civil_from_days).
fn stamp(secs: u64) -> String {
    let (days, rem) = ((secs / 86400) as i64, secs % 86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

/// The new-issue link: title and body prefilled, the error lines dropped from the oldest until it fits URL_MAX.
fn issue_url(desc: &str, facts: &str, errors: &[String]) -> String {
    let title: String = desc.chars().take(60).collect();
    let head = format!("{ISSUES_URL}?title={}&body=", percent_encode(&format!("[Bug] {title}")));
    let body = |errs: &[String]| {
        let mut b = format!("**O que aconteceu? / What happened?**\n{desc}\n\n{facts}");
        if !errs.is_empty() {
            b += &format!("\n\n**Erros no log / Log errors**\n```\n{}\n```", errs.join("\n"));
        }
        percent_encode(&b)
    };
    let mut k = 0;
    while k < errors.len() && head.len() + body(&errors[k..]).len() > URL_MAX {
        k += 1;
    }
    let mut url = head + &body(&errors[k..]);
    if url.len() > URL_MAX {
        // Only a description far past the field's 256 chars gets here; never cut inside a %XX.
        let mut cut = URL_MAX;
        while url.as_bytes().get(cut.saturating_sub(2)) == Some(&b'%') || url.as_bytes().get(cut.saturating_sub(1)) == Some(&b'%') {
            cut -= 1;
        }
        url.truncate(cut);
    }
    url
}

fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// The default browser or file manager on `target`; reaped on its own thread (xdg-open may wait on the browser).
fn open(target: &str) {
    #[cfg(windows)]
    let mut c = {
        // `cmd /c start` would split the URL at its `&`s.
        let mut c = command("rundll32");
        c.args(["url.dll,FileProtocolHandler", target]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut c = {
        let mut c = command("open");
        c.arg(target);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut c = {
        let mut c = command("xdg-open");
        c.arg(target);
        c
    };
    match c.spawn() {
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => eprintln!("[cobblemon] could not open {target}: {e}"),
    }
}

/// mclo.gs's `url` for the file's text, or None.
fn upload(file: &Path) -> Option<String> {
    let mut arg = std::ffi::OsString::from("content@");
    arg.push(file);
    let out = command("curl").args(["-sS", "--max-time", "20", "--data-urlencode"]).arg(arg).arg(PASTE_URL).output().ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v["url"].as_str().map(str::to_owned)
}

fn send(desc: &str, shot: Option<PathBuf>, crash: Option<PathBuf>) -> std::io::Result<Status> {
    let i = info().ok_or_else(|| std::io::Error::other("no game folder"))?;
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    let read = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let log = read(&i.game_dir.join("logs/latest.log"));
    let lines: Vec<&str> = log.lines().collect();
    let mut text = lines[lines.len().saturating_sub(LOG_LINES)..].join("\n");
    if let Some(c) = &crash {
        text += &format!("\n\n---- {} ----\n{}", c.file_name().unwrap_or_default().to_string_lossy(), read(c));
    }
    let text = redact(&text, &home, &user);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = i.game_dir.join("cobblemon-bug-reports").join(stamp(now));
    std::fs::create_dir_all(&dir)?;
    let log_file = dir.join("latest.log");
    std::fs::write(&log_file, &text)?;
    if let Some(p) = &shot {
        if let Err(e) = std::fs::copy(p, dir.join(p.file_name().unwrap_or_default())) {
            eprintln!("[cobblemon] bug report: screenshot not copied: {e}");
        }
    }
    let link = upload(&log_file);
    let facts = format!(
        "**Versões / Versions**\n- Cobblemon (Horizon): {}\n- Horizon: {}\n- Minecraft: {}\n- OS: {}\n\n**Log:** {}",
        i.mod_version, i.horizon, i.minecraft, os(),
        link.as_deref().unwrap_or("(upload falhou; o log está na pasta local / upload failed, log saved locally)"),
    );
    std::fs::write(dir.join("report.md"), format!("# [Bug] {desc}\n\n{desc}\n\n{facts}\n"))?;
    let errors: Vec<String> = text.lines()
        .filter(|l| ["ERROR", "WARN", "panic", "crashed"].iter().any(|k| l.contains(k)))
        .map(|l| l.chars().take(200).collect())
        .collect();
    open(&issue_url(desc, &facts, &errors[errors.len().saturating_sub(30)..]));
    if shot.is_some() {
        open(&dir.to_string_lossy());
    }
    Ok(Status::Done(link, redact(&dir.to_string_lossy(), &home, &user), shot.is_some()))
}

#[cfg(test)]
#[test]
fn redacts_and_encodes() {
    assert_eq!(redact("at /home/ana/.mc/logs by ana", "/home/ana", "ana"), "at ~/.mc/logs by <user>");
    assert_eq!(redact(r"C:\Users\bob\x C:/Users/bob/y", r"C:\Users\bob", "bo"), "~\\x ~/y");
    assert_eq!(percent_encode("a b&c=d/é~"), "a%20b%26c%3Dd%2F%C3%A9~");
    assert_eq!(stamp(0), "1970-01-01_00-00-00");
    assert_eq!(stamp(951782400), "2000-02-29_00-00-00");
    assert_eq!(stamp(1765112645), "2025-12-07_13-04-05");
    let errs: Vec<String> = (0..30).map(|i| format!("[ERROR] {i} {}", "x".repeat(190))).collect();
    let url = issue_url("crash ao abrir o PC", "facts", &errs);
    assert!(url.len() <= URL_MAX && url.starts_with(ISSUES_URL) && url.contains("%5BBug%5D%20crash"));
    assert!(url.contains("29%20xxx"), "keeps the newest errors");
}
