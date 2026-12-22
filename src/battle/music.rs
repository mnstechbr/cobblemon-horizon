//! Battle music (BattleMusicPacket, BattleMusicHandler, BattleMusicController, BattleMusicInstance and the
//! SoundEngine/MusicManager mixins). The server picks the theme when a battle starts (or a spectator joins, or a
//! script asks) and sends it; the client plays it looping on the music source, keeps vanilla's music and new ambient,
//! music and record sounds quiet while it plays, and fades it out over 60 ticks when the battle ends.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use mod_api::{
    ClientHost, IPayloadContext, IPayloadHandler, MusicEvent, PayloadBytes, PayloadHandleError, PayloadId, PlaySoundEvent, ServerHost, SoundAttenuation, SoundPlay, SoundRef,
    SoundSource,
};
use serde_json::{json, Value};

pub const MUSIC: &str = "cobblemon:battle_music";
/// CobblemonSounds.PVW_BATTLE / PVP_BATTLE / PVN_BATTLE.
pub const PVW: &str = "cobblemon:battle.pvw.default";
pub const PVP: &str = "cobblemon:battle.pvp.default";
pub const PVN: &str = "cobblemon:battle.pvn.default";
/// BattleMusicInstance.fadeTime.
const FADE_TICKS: u32 = 60;

/// BattleMusicPacket(music, volume, pitch, restartExisting): None fades the current music out.
pub fn send(host: &mut dyn ServerHost, player: u128, music: Option<&str>, volume: f32, pitch: f32, restart: bool) {
    let v = json!({ "music": music, "volume": volume, "pitch": pitch, "restart": restart });
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(MUSIC.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

/// A battle starting for `player` with `theme`.
pub fn start(host: &mut dyn ServerHost, player: u128, theme: &str) {
    send(host, player, Some(theme), 1.0, 1.0, true);
}

/// PlayerBattleActor.battleTheme for a PvP opponent: their GeneralPlayerData.battleTheme, else the PvP default.
pub fn player_theme(host: &mut dyn ServerHost, opponent: u128) -> String {
    crate::starter::battle_theme(host, opponent).unwrap_or_else(|| PVP.into())
}

// ---- client ----

/// The last BattleMusicInstance: its handle, sound id, and fade progress (None while not fading).
struct Music {
    sound: SoundRef,
    id: String,
    fade: Option<u32>,
}

static PENDING: Mutex<Vec<Value>> = Mutex::new(vec![]);
static CURRENT: Mutex<Option<Music>> = Mutex::new(None);
/// SoundManager.isActive(BattleMusicController.music): the mixins filter sounds only while this holds.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static WAS_BATTLING: AtomicBool = AtomicBool::new(false);
static PAUSED_HERE: Mutex<[bool; 2]> = Mutex::new([false; 2]);

fn pause_background(host: &dyn ClientHost, active: bool) {
    let mut ours = PAUSED_HERE.lock().unwrap_or_else(|e| e.into_inner());
    for (paused, source) in ours.iter_mut().zip([SoundSource::Ambient, SoundSource::Records]) {
        if active && !host.sound_source_paused(source) {
            host.sound_source_pause(source, true);
            *paused = true;
        } else if !active && std::mem::take(paused) {
            host.sound_source_pause(source, false);
        }
    }
}

pub struct MusicHandler;

impl IPayloadHandler for MusicHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let Ok(v) = serde_json::from_slice::<Value>(&payload.0) {
            PENDING.lock().unwrap().push(v);
        }
        Ok(())
    }
}

fn trace(msg: &str) {
    crate::sound::trace("cobblemon-music.log", msg);
}

fn play(host: &dyn ClientHost, id: &str, volume: f32, pitch: f32) -> Option<Music> {
    let mut s = SoundPlay::ui(id).looping(0).with_volume(volume).with_pitch(pitch);
    s.source = SoundSource::Music;
    s.attenuation = SoundAttenuation::None;
    s.relative = true;
    let sound = host.play_local_sound(&s, 0)?;
    trace(&format!("play {id} volume={volume} pitch={pitch}"));
    Some(Music { sound, id: id.into(), fade: None })
}

/// What BattleMusicHandler does with a packet, given the current music and whether it is active.
#[derive(Debug, PartialEq)]
enum Step {
    Fade,
    Initialize,
    Ignore,
    Switch,
}

fn step(music: Option<&str>, current: Option<&str>, active: bool, restart: bool) -> Step {
    match music {
        None => Step::Fade,
        Some(_) if !active => Step::Initialize,
        Some(m) if current == Some(m) && !restart => Step::Ignore,
        Some(_) => Step::Switch,
    }
}

fn is_active(host: &dyn ClientHost, m: &Music) -> bool {
    // A sound the resources don't have (the default themes' empty events) reads Stopped once tried.
    crate::sound::playing(host, m.sound)
}

/// BattleMusicInstance.setFade: looping off, volume lerped to 0 over 60 ticks.
fn fade(host: &dyn ClientHost, m: &mut Music) {
    if m.fade.is_none() {
        m.fade = Some(0);
        m.sound.fade(host, 0.0, FADE_TICKS);
        trace(&format!("fade {}", m.id));
    }
}

/// Every client tick: packets, the end of the battle (CobblemonClient.endBattle ends the music), the active flag.
pub fn client_tick(host: &mut dyn ClientHost) {
    let mut cur = CURRENT.lock().unwrap();
    for v in std::mem::take(&mut *PENDING.lock().unwrap()) {
        let music = v["music"].as_str();
        let active = cur.as_ref().is_some_and(|m| is_active(host, m));
        let (volume, pitch) = (v["volume"].as_f64().unwrap_or(1.0) as f32, v["pitch"].as_f64().unwrap_or(1.0) as f32);
        match step(music, cur.as_ref().map(|m| m.id.as_str()), active, v["restart"] != false) {
            Step::Fade => {
                if let Some(m) = cur.as_mut() {
                    fade(host, m);
                }
            }
            Step::Initialize => *cur = play(host, music.unwrap_or_default(), volume, pitch),
            Step::Ignore => {}
            Step::Switch => {
                if let Some(m) = cur.take() {
                    m.sound.stop(host);
                    trace(&format!("stop {}", m.id));
                }
                *cur = play(host, music.unwrap_or_default(), volume, pitch);
            }
        }
    }
    let battling = super::ui::battle_active();
    if WAS_BATTLING.swap(battling, Ordering::Relaxed) && !battling {
        if let Some(m) = cur.as_mut() {
            fade(host, m);
        }
    }
    if let Some(m) = cur.as_mut() {
        if let Some(t) = m.fade.as_mut() {
            *t += 1;
        }
    }
    let active = cur.as_ref().is_some_and(|m| is_active(host, m));
    if ACTIVE.swap(active, Ordering::Relaxed) != active {
        pause_background(host, active);
        trace(&format!("active={active} {}", cur.as_ref().map_or("", |m| m.id.as_str())));
    }
    if !active && cur.as_ref().is_some_and(|m| m.fade.is_some_and(|t| t >= FADE_TICKS) || !is_active(host, m)) {
        *cur = None;
    }
}

/// MusicManagerMixin: no situational music while the battle music plays.
pub fn music(ev: &mut MusicEvent<'_>) {
    if ACTIVE.load(Ordering::Relaxed) {
        *ev.music = None;
    }
}

/// SoundEngineMixin: while the battle music plays, new ambient, music and record sounds are kept out (the battle
/// music itself aside).
// shortcut: engine-blocked: existing Music is muted on refresh. Pausing that source would pause the battle
// track too. Ambient and Records pause at the source, preserving playback position.
pub fn play_sound(ev: &mut PlaySoundEvent<'_>) {
    if !ACTIVE.load(Ordering::Relaxed) || !matches!(ev.original.source, SoundSource::Ambient | SoundSource::Music | SoundSource::Records) {
        return;
    }
    let ours = CURRENT.try_lock().ok().and_then(|c| c.as_ref().map(|m| m.id == ev.original.identifier)).unwrap_or(true);
    if ours {
        return;
    }
    if ev.starting {
        *ev.sound = None;
    } else if let Some(s) = ev.sound.as_mut() {
        s.volume = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_steps() {
        assert_eq!(step(None, Some("a"), true, true), Step::Fade);
        assert_eq!(step(Some("a"), Some("a"), false, false), Step::Initialize);
        assert_eq!(step(Some("a"), Some("a"), true, false), Step::Ignore);
        assert_eq!(step(Some("a"), Some("a"), true, true), Step::Switch);
        assert_eq!(step(Some("b"), Some("a"), true, false), Step::Switch);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("battle::music::PENDING", PENDING.lock().map_or(0, |g| g.len())));
}
