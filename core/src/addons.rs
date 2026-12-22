//! Only linked addons register. No dependency from the Core back to a plugin.
use std::sync::atomic::{AtomicU8, Ordering};
use crate::config::Config;

pub const ESSENTIALS: u8 = 1;
pub const BATTLE: u8 = 2;
pub const EXPLORER: u8 = 4;
pub const LEAGUE: u8 = 8;
static ACTIVE: AtomicU8 = AtomicU8::new(0);

pub fn activate(bit: u8) {
    ACTIVE.fetch_or(bit, Ordering::Release);
}
pub fn installed(bit: u8) -> bool {
    ACTIVE.load(Ordering::Acquire) & bit != 0
}
pub(crate) fn visible(category: &str) -> bool {
    match category {
        "addon_essentials" | "addon_essentials_detail" => installed(ESSENTIALS),
        "addon_battle" | "addon_battle_detail" => installed(BATTLE),
        "addon_explorer" => installed(EXPLORER),
        "addon_league" => installed(LEAGUE),
        _ => true,
    }
}
pub(crate) fn runtime(config: Config) -> Config {
    mask(config, ACTIVE.load(Ordering::Acquire))
}
fn mask(mut c: Config, bits: u8) -> Config {
    if bits & ESSENTIALS == 0 {
        c.captureTeamXp = false;
        c.safePastures = false;
        c.catchIndicator = false;
    }
    if bits & BATTLE == 0 {
        c.battleExtras = false;
        c.catchRateDisplay = false;
        c.moveInspector = false;
    }
    if bits & EXPLORER == 0 { c.localHabitat = false; }
    if bits & LEAGUE == 0 { c.trainerLeague = false; }
    c
}

#[test]
fn sixteen_install_sets_respect_all_256_saved_preferences() {
    let keys = ["captureTeamXp","safePastures","catchIndicator","battleExtras",
        "catchRateDisplay","moveInspector","localHabitat","trainerLeague"];
    let owners = [ESSENTIALS,ESSENTIALS,ESSENTIALS,BATTLE,BATTLE,BATTLE,EXPLORER,LEAGUE];
    for value in 0..256 {
        let mut json = serde_json::json!({});
        for (i,key) in keys.iter().enumerate() { json[*key] = (value & (1 << i) != 0).into(); }
        let saved = Config::from_json(&json);
        for bits in 0..16 {
            let actual = mask(saved.clone(), bits).to_json();
            for (i,key) in keys.iter().enumerate() {
                assert_eq!(actual[*key], bits & owners[i] != 0 && json[*key] == true);
            }
        }
    }
}
