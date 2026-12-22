//! Client sound helpers and SoundTracker (client/sound/SoundTracker.kt) with CancellableSoundInstance: the sounds a
//! block entity (BlockEntitySoundTracker, by block position) or an entity (EntitySoundTracker, by entity id) plays,
//! one per sound id, replaced when played again and stopped by id. The block sounds are CancellableSoundInstances:
//! looping on the blocks source at the block's centre, not started beyond 18 blocks, and dropped once the player is
//! past 18 blocks for 200 ticks or past 18·√2 (their block entity's client tick starts them again in range).
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Mutex;

use mod_api::{ClientHost, SoundPlay, SoundRef, SoundSource, SoundState};

/// SoundManager.isActive: started (or about to) and not over.
pub fn playing(host: &dyn ClientHost, s: SoundRef) -> bool {
    matches!(s.state(host), Some(SoundState::Playing | SoundState::Waiting))
}

/// Debug trace for in-game checks: appended to the temp file `name` only when it already exists.
pub fn trace(name: &str, msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(std::env::temp_dir().join(name)) {
        let _ = writeln!(f, "{msg}");
    }
}

/// CancellableSoundInstance.UNHEARD_TICKS_MAX and ATTENUATION_DISTANCE_MAX_SQUARED.
const UNHEARD_TICKS_MAX: u32 = 200;
const ATTENUATION_DISTANCE_MAX_SQUARED: f64 = 18.0 * 18.0;

struct Tracked {
    sound: SoundRef,
    /// A CancellableSoundInstance's position and unheard ticks; None for an entity's sound.
    at: Option<([f64; 3], u32)>,
}

#[derive(Default)]
struct Trackers {
    blocks: HashMap<[i32; 3], HashMap<String, Tracked>>,
    entities: HashMap<u32, HashMap<String, Tracked>>,
    /// Block entities that ticked since the last client tick: the others were removed (setRemoved).
    ticked: HashSet<[i32; 3]>,
}

static TRACKERS: Mutex<Option<Trackers>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Trackers) -> R) -> R {
    f(TRACKERS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default))
}

fn log(what: &str, id: &str, key: &str) {
    trace("cobblemon-sound.log", &format!("{what} {id} {key}"));
}

fn stop_in(host: &dyn ClientHost, tracks: &mut HashMap<String, Tracked>, id: &str, key: &str) {
    if let Some(t) = tracks.remove(id) {
        t.sound.stop(host);
        log("stop", id, key);
    }
}

fn listener_dist_sqr(host: &dyn ClientHost, at: [f64; 3]) -> Option<f64> {
    let p = host.local_player()?.entity().position(host)?;
    Some((0..3).map(|i| (p[i] - at[i]).powi(2)).sum())
}

// ---- BlockEntitySoundTracker ----

/// The block entity at `pos` ticked this client tick (call from its block_entity_client_tick).
pub fn block_ticked(pos: [i32; 3]) {
    with(|t| t.ticked.insert(pos));
}

pub fn block_active(host: &dyn ClientHost, pos: [i32; 3], id: &str) -> bool {
    with(|t| t.blocks.get(&pos).and_then(|m| m.get(id)).is_some_and(|s| playing(host, s.sound)))
}

/// BlockEntitySoundTracker.play(pos, CancellableSoundInstance(id, pos, repeat = true, volume, pitch)).
pub fn block_play(host: &dyn ClientHost, pos: [i32; 3], id: &str, volume: f32, pitch: f32) {
    let at = pos.map(|c| c as f64 + 0.5);
    // canPlaySound: not beyond 18 blocks.
    if listener_dist_sqr(host, at).is_some_and(|d| d > ATTENUATION_DISTANCE_MAX_SQUARED) {
        return;
    }
    let key = format!("{pos:?}");
    with(|t| {
        let tracks = t.blocks.entry(pos).or_default();
        stop_in(host, tracks, id, &key);
        let s = SoundPlay::at(id, SoundSource::Blocks, at).looping(0).with_volume(volume).with_pitch(pitch);
        if let Some(sound) = host.play_local_sound(&s, 0) {
            tracks.insert(id.into(), Tracked { sound, at: Some((at, 0)) });
            log("play", id, &key);
        }
    });
}

pub fn block_stop(host: &dyn ClientHost, pos: [i32; 3], id: &str) {
    with(|t| {
        if let Some(tracks) = t.blocks.get_mut(&pos) {
            stop_in(host, tracks, id, &format!("{pos:?}"));
        }
    });
}

// ---- EntitySoundTracker ----

/// EntitySoundTracker.play(entity, sound): `relative` plays it at the listener (the local player's own sound).
pub fn entity_play(host: &dyn ClientHost, entity: u32, id: &str, source: SoundSource, at: [f64; 3], relative: bool) {
    let key = format!("entity {entity}");
    with(|t| {
        let tracks = t.entities.entry(entity).or_default();
        stop_in(host, tracks, id, &key);
        let mut s = SoundPlay::at(id, source, at);
        s.relative = relative;
        if relative {
            s.position = [0.0; 3];
        }
        if let Some(sound) = host.play_local_sound(&s, 0) {
            tracks.insert(id.into(), Tracked { sound, at: None });
            log("play", id, &key);
        }
    });
}

/// Reposition only an existing positional sound, without restarting its sample.
pub fn entity_move(host: &dyn ClientHost, entity: u32, id: &str, at: [f64; 3]) {
    let sound = with(|t| t.entities.get(&entity).and_then(|m| m.get(id)).map(|track| track.sound));
    if let Some(sound) = sound {
        let _ = sound.set_position(host, at);
    }
}

pub fn entity_stop(host: &dyn ClientHost, entity: u32, id: &str) {
    with(|t| {
        if let Some(tracks) = t.entities.get_mut(&entity) {
            stop_in(host, tracks, id, &format!("entity {entity}"));
        }
    });
}

/// Each client tick: CancellableSoundInstance.tick for every block sound, and the sounds of block entities that
/// stopped ticking (removed or unloaded) stopped, as their setRemoved does.
pub fn client_tick(host: &mut dyn ClientHost) {
    if host.is_paused() {
        return;
    }
    let host = &*host;
    let player = host.local_player().and_then(|p| p.entity().position(host));
    with(|t| {
        let ticked = std::mem::take(&mut t.ticked);
        for (pos, tracks) in t.blocks.iter_mut() {
            let key = format!("{pos:?}");
            if !ticked.contains(pos) {
                for id in tracks.keys().cloned().collect::<Vec<_>>() {
                    stop_in(host, tracks, &id, &key);
                }
                continue;
            }
            let Some(p) = player else { continue };
            let mut done = vec![];
            for (id, s) in tracks.iter_mut() {
                let Some((at, unheard)) = s.at.as_mut() else { continue };
                let d: f64 = (0..3).map(|i| (p[i] - at[i]).powi(2)).sum();
                if d > ATTENUATION_DISTANCE_MAX_SQUARED * 2.0 {
                    done.push(id.clone());
                } else if d > ATTENUATION_DISTANCE_MAX_SQUARED {
                    // Never reset while a player exists, as upstream (its reset sits in the no-listener branch).
                    *unheard += 1;
                    if *unheard > UNHEARD_TICKS_MAX {
                        done.push(id.clone());
                    }
                }
            }
            for id in done {
                stop_in(host, tracks, &id, &key);
            }
        }
        t.blocks.retain(|_, m| !m.is_empty());
        t.entities.retain(|_, m| !m.is_empty());
    });
}
