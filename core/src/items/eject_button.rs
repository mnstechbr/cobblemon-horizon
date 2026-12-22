//! EjectButtonBlock uses the stone button's press, sounds, neighbours and scheduled release.
//! Delay that release once for both interaction and explosion-triggered presses.
use std::sync::{Mutex, atomic::{AtomicBool, Ordering}};
use mod_api::{ConfigPath, ServerHost};
use mod_api::{BlockPart, Flow, LevelSide, LevelWriteHost, OnBlockStateChangeEvent, Registrar, TickBlockEvent};

pub const BLOCK: &str = "cobblemon:eject_button";
const TEMPLATE_TICKS: i32 = 20;
const PRESS_TICKS: i32 = 40;
type Key = (String, [i32; 3]);
static PRESSED: Mutex<Vec<Key>> = Mutex::new(Vec::new());

// The scheduled tick is saved by Horizon. Save only which presses still need the extra delay.
const FILE: &str = "eject_button_presses.json";
static LOADED: AtomicBool = AtomicBool::new(false);
static DIRTY: AtomicBool = AtomicBool::new(false);

pub(crate) fn load(host: &dyn ServerHost) {
    if LOADED.load(Ordering::Acquire) || LOADED.swap(true, Ordering::AcqRel) { return; }
    let Ok(path) = ConfigPath::new(FILE) else { return };
    let Ok(bytes) = host.world_data_files().read(&path) else { return };
    let Ok(saved) = serde_json::from_slice::<Vec<Key>>(&bytes) else {
        eprintln!("[cobblemon] invalid saved button presses");
        return;
    };
    let mut pending = PRESSED.lock().unwrap();
    for key in saved {
        if !pending.contains(&key) { pending.push(key); }
    }
}

pub(crate) fn flush(host: &dyn ServerHost) {
    if !LOADED.load(Ordering::Acquire) || !DIRTY.swap(false, Ordering::AcqRel) { return; }
    let Ok(path) = ConfigPath::new(FILE) else { return };
    let Ok(bytes) = serde_json::to_vec(&*PRESSED.lock().unwrap()) else { return };
    if let Err(e) = host.world_data_files().write(&path, &bytes) {
        DIRTY.store(true, Ordering::Release);
        eprintln!("[cobblemon] button presses not saved: {e}");
    }
}

pub(crate) fn register(r: &mut dyn Registrar) {
    let b = r.block_key(BLOCK);
    r.block_part(b, EjectButton);
}

fn pressed(state: &str) -> bool {
    state.strip_prefix(BLOCK).and_then(|s| s.strip_prefix('['))
        .is_some_and(|props| props.trim_end_matches(']').split(',').any(|p| p == "powered=true"))
}

fn take_press(pending: &mut Vec<Key>, key: &Key) -> bool {
    let Some(i) = pending.iter().position(|x| x == key) else { return false };
    pending.swap_remove(i);
    true
}

fn wall_backing([x, y, z]: [i32; 3], facing: &str) -> Option<[i32; 3]> {
    match facing {
        "north" => Some([x, y, z + 1]),
        "south" => Some([x, y, z - 1]),
        "west" => Some([x + 1, y, z]),
        "east" => Some([x - 1, y, z]),
        _ => None,
    }
}

#[test]
fn wall_button_checks_the_block_opposite_its_facing() {
    let p = [-1, 3, 4];
    for (dir, at) in [("north", [-1, 3, 5]), ("south", [-1, 3, 3]), ("east", [-2, 3, 4]), ("west", [0, 3, 4])] {
        assert_eq!(wall_backing(p, dir), Some(at));
    }
    assert_eq!(wall_backing(p, "up"), None);
    // A slab is solid by calculateSolid even though its side is not a full face.
    assert_eq!(crate::spawn::block_solidity("minecraft:stone_slab", || Some(vec![[0., 0., 0., 1., 0.5, 1.]])), Some(true));
}

struct EjectButton;

#[mod_api::horizon_part]
impl BlockPart for EjectButton {
    // EjectButtonBlock.canSurvive uses canSupportCenter for the horizontal panels.
    // The template rechecks this hook on support updates and schedules water ticks.
    fn can_survive(&self, level: &dyn mod_api::LevelHost, ev: &mut mod_api::CanSurviveEvent) -> Option<bool> {
        use mod_api::{BlockFace, SupportType};
        let p = ev.pos;
        let (support, face) = match level.state_property(ev.state, "face")? {
            "floor" => ([p.x, p.y - 1, p.z], BlockFace::Up),
            "ceiling" => {
                let above = [p.x, p.y + 1, p.z];
                if level.block_in_tag(level.block_state(above)?.block(), "minecraft:unstable_bottom_center") == Some(true) {
                    return Some(false);
                }
                (above, BlockFace::Down)
            }
            "wall" => {
                let at = wall_backing([p.x, p.y, p.z], level.state_property(ev.state, "facing")?)?;
                let state = level.block_state(at)?;
                let id = level.state_block(state)?;
                // Use the live isSolid flag, falling back to collision when the probe is unavailable.
                return crate::spawn::state_solidity(id, state, || level.state_string(state), || level.collision_shape(at));
            }
            _ => return None,
        };
        level.face_sturdy(support, face, SupportType::Center)
    }

    fn on_block_state_change(&self, side: LevelSide, ev: &mut OnBlockStateChangeEvent) {
        let LevelSide::Server(level) = side else { return };
        if ev.predicted { return; }
        let was = level.state_string(ev.old).is_some_and(|s| pressed(&s));
        let now = level.state_string(ev.new).is_some_and(|s| pressed(&s));
        if was == now { return; }
        let key = (ev.dimension.key().id().to_string(), [ev.pos.x, ev.pos.y, ev.pos.z]);
        let mut pending = PRESSED.lock().unwrap();
        let removed = take_press(&mut pending, &key);
        let add = now && ev.old.block() == ev.new.block();
        if add { pending.push(key); }
        if removed || add { DIRTY.store(true, Ordering::Release); }
    }

    fn tick_block(&self, level: &mut dyn LevelWriteHost, ev: &mut TickBlockEvent) -> Flow {
        let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
        let key = (ev.dimension.key().id().to_string(), pos);
        let first = take_press(&mut PRESSED.lock().unwrap(), &key);
        if first { DIRTY.store(true, Ordering::Release); }
        // Never suppress the native release if the replacement tick cannot be queued.
        if first && level.schedule_block_tick(pos, ev.state.block(), PRESS_TICKS - TEMPLATE_TICKS) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

pub(crate) fn stop(host: &dyn ServerHost) {
    flush(host);
    PRESSED.lock().unwrap().clear();
    LOADED.store(false, Ordering::Release);
    DIRTY.store(false, Ordering::Release);
}

pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("items::eject_button::PRESSED", PRESSED.lock().map_or(0, |g| g.len())));
}

#[test]
fn extend_only_first_release_in_same_dimension() {
    assert!(pressed("cobblemon:eject_button[face=floor,powered=true]"));
    assert!(!pressed("minecraft:stone_button[powered=true]"));
    assert!(!pressed("cobblemon:eject_button[powered=false]"));
    let k = ("overworld".into(), [0; 3]);
    let saved = serde_json::to_vec(&[k.clone()]).unwrap();
    let mut pending: Vec<Key> = serde_json::from_slice(&saved).unwrap();
    assert!(!take_press(&mut pending, &("nether".into(), [0; 3])));
    assert!(take_press(&mut pending, &k));
    assert!(!take_press(&mut pending, &k));
}
