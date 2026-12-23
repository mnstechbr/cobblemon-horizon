//! Copies of the battle log for the player who asked: in their own chat, or in a file once the battle ends.
use super::{ClientHost, Value, log_text};
use std::sync::Mutex;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) fn record(host: &mut dyn ClientHost, entries: &[Value], over: bool) {
    let cfg = cobblemon::battle_api::config::get();
    for entry in entries {
        let line = log_text(entry, None);
        if cfg.battleLogFile
            && let Ok(plain) = host.text_string(&line)
        {
            LINES.lock().unwrap().push(plain);
        }
        if cfg.battleLogChat {
            let _ = host.chat_line(line);
        }
    }
    if !over {
        return;
    }
    super::extras::overlay_reset();
    let lines = std::mem::take(&mut *LINES.lock().unwrap());
    if lines.is_empty() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let saved = mod_api::ConfigPath::new(&format!("battle-logs/{}.txt", stamp(now))).and_then(|p| {
        host.data_files()
            .write(&p, (lines.join("\n") + "\n").as_bytes())
    });
    if let Err(e) = saved {
        eprintln!("[cobblemon_battle_plus] Could not save the battle log: {e}");
    }
}

/// UTC date and time of a Unix second, safe in file names and sorted by age.
fn stamp(secs: u64) -> String {
    let (mut days, rest) = (secs / 86_400, secs % 86_400);
    let mut year = 1970;
    let leap = |y: u64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    for len in [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < len {
            break;
        }
        days -= len;
        month += 1;
    }
    format!(
        "{year}-{month:02}-{:02}_{:02}-{:02}-{:02}",
        days + 1,
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

#[test]
fn log_files_are_named_by_utc_time() {
    assert_eq!(stamp(0), "1970-01-01_00-00-00");
    assert_eq!(stamp(951_782_399), "2000-02-28_23-59-59");
    assert_eq!(stamp(951_782_400), "2000-02-29_00-00-00");
    assert_eq!(stamp(1_798_675_199), "2026-12-30_23-59-59");
}
