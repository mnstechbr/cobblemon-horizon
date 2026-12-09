//! HabitatBlockRenderer: the habitat block (RenderShape.INVISIBLE in its block file) draws the block it mimics
//! (HabitatBlockEntity.mimickedState: MimicId's default state, stone when unknown), or its own model while the
//! viewer holds a habitat block in the main hand. Called from crate::spawn::habitat's block entity part.
//! renderSpawnerVisuals: while held, the pool's species (DisplaySpecies) spin in the cage in turn, with smoke and
//! flame inside it.
//! shortcut: engine-blocked: the mimicked block's sound type (HabitatBlock.getSoundType) and break particles stay the
//! template's: BlockPart::sound_type gets no Host (cannot read the block entity's MimicId) and there is no
//! destroy-particles hook; upgrade when either exists.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{BlockEntityClientTickEvent, BlockEntitySubmitEvent, BlockEntityUpdateTagEvent, ClientHost, Compound, Hand, ParticleKey, ParticleOptions, Registrar, Tag};

use super::str_of;

const BLOCK: &str = "cobblemon:habitat_block";
const MIMIC: &str = "MimicId";
const DISPLAY: &str = "DisplaySpecies";
const SPECIES_CYCLE_TICKS: i64 = 60;
const VISUAL_Y_OFFSET: f32 = 0.22;
const BASE_SPAWN_DELAY: i32 = 20;
const MODEL_Y_ADJUST: f32 = 0.3;
const MODEL_SCALE_MULTIPLIER: f32 = 0.6;
const SPAWNER_X_TILT_DEGREES: f32 = -30.0;
const FIT_PADDING: f32 = 0.95;
const CAGE_XZ: (f32, f32) = (0.05, 0.95);
const CAGE_Y: (f32, f32) = (0.50, 0.98);
const PARTICLE_EMIT_INTERVAL_TICKS: i64 = 2;

/// SpawnerSpinState by position: spin, oSpin, spawnDelay, lastTick; and the game time of the last frame drawn.
#[derive(Clone, Copy)]
struct Spin {
    spin: f64,
    o_spin: f64,
    delay: i32,
    last: i64,
    drawn: i64,
}

static PARTICLES: OnceLock<[ParticleKey; 2]> = OnceLock::new();

pub(crate) fn register(r: &mut dyn Registrar) {
    let _ = PARTICLES.set([r.particle_key("minecraft:smoke"), r.particle_key("minecraft:flame")]);
}

static SPINS: Mutex<Option<HashMap<[i32; 3], Spin>>> = Mutex::new(None);

fn display_species(nbt: &Compound) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    if let Some(Tag::List(l)) = nbt.get(&DISPLAY.into()) {
        for t in l {
            if let Tag::String(s) = t {
                let id = s.to_string_lossy().to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}

/// tickSpinState: catches up one step per game tick since the last frame.
fn tick_spin(s: &mut Spin, game_time: i64) {
    if s.last == i64::MIN {
        s.last = game_time - 1;
    }
    while s.last < game_time {
        s.last += 1;
        s.o_spin = s.spin;
        if s.delay > 0 {
            s.delay -= 1;
        }
        s.spin = (s.spin + 1000.0 / (s.delay as f64 + 200.0)) % 360.0;
    }
}

/// computeFittedModelScale for a hitbox `w` x `h` (bbWidth, bbHeight).
fn fitted_scale(w: f32, h: f32) -> f32 {
    let (w, d, h) = (w.max(0.05), w.max(0.05), h.max(0.05));
    let mut vanilla = 0.53125f32;
    let volume = w * d * h;
    if volume > 1.0 {
        vanilla /= volume.powf(1.0 / 3.0);
    }
    let avail_xz = CAGE_XZ.1 - CAGE_XZ.0;
    let avail_y = CAGE_Y.1 - CAGE_Y.0;
    let t = SPAWNER_X_TILT_DEGREES.abs().to_radians();
    let (c, s) = (t.cos(), t.sin());
    let tilted_depth = d * c + h * s;
    let tilted_height = h * c + d * s;
    let fit = (avail_xz / w).min(avail_xz / tilted_depth.max(0.05)).min(avail_y / tilted_height.max(0.05)) * FIT_PADDING;
    (vanilla.min(fit) * MODEL_SCALE_MULTIPLIER).max(0.01)
}

/// Mth.rotLerp.
fn rot_lerp(t: f32, a: f32, b: f32) -> f32 {
    a + t * ((b - a + 180.0).rem_euclid(360.0) - 180.0)
}

fn holding_habitat(host: &dyn ClientHost) -> bool {
    host.local_player()
        .and_then(|p| host.living(p.entity()))
        .and_then(|l| l.hand_item(host, Hand::Main))
        .is_some_and(|s| s.item().id(host) == BLOCK)
}

fn spawner_visuals(ev: &mut BlockEntitySubmitEvent<'_>) {
    let species = display_species(&ev.entity.nbt);
    let mut spins = SPINS.lock().unwrap();
    let spins = spins.get_or_insert_default();
    if species.is_empty() {
        spins.remove(&ev.pos);
        return;
    }
    let d = &mut *ev.draw;
    let now = d.game_time();
    let id = &species[((now / SPECIES_CYCLE_TICKS).rem_euclid(species.len() as i64)) as usize];
    let name = id.strip_prefix("cobblemon:").unwrap_or(id);
    let s = spins.entry(ev.pos).or_insert(Spin { spin: 0.0, o_spin: 0.0, delay: BASE_SPAWN_DELAY, last: i64::MIN, drawn: 0 });
    tick_spin(s, now);
    s.drawn = now;
    let spin = rot_lerp(d.partial(), s.o_spin as f32, s.spin as f32) * 10.0;
    let (base, hitbox) = crate::aspects::form(name, &[]).map_or((1.0, [0.5, 0.5]), |f| (f.base_scale, f.hitbox));
    // PokemonEntity.getDimensions: the form's hitbox at its scale.
    let scale = fitted_scale(hitbox[0] * base, hitbox[1] * base);
    // shortcut: engine-blocked: the light is the block's own (or full), not LevelRenderer.getLightColor at the block
    // above; BlockEntityDrawContext has no level-light read. Upgrade when it does.
    let light = d.light();
    if light == 0 {
        d.set_light(crate::FULL_BRIGHT);
    }
    d.push();
    d.translate([0.5, VISUAL_Y_OFFSET + MODEL_Y_ADJUST + 0.4, 0.5]);
    d.rotate_about([0.0, 1.0, 0.0], spin, [0.0; 3]);
    d.translate([0.0, -0.2, 0.0]);
    d.rotate_about([1.0, 0.0, 0.0], SPAWNER_X_TILT_DEGREES, [0.0; 3]);
    d.scale([scale; 3]);
    // EntityRenderDispatcher → LivingEntityRenderer at body yaw 0: baseScale, scale(-1, -1, 1) turned 180, down 1.501.
    d.scale([base; 3]);
    d.scale([1.0, -1.0, -1.0]);
    d.translate([0.0, -1.501, 0.0]);
    let age = (now & i32::MAX as i64) as f32 + d.partial();
    crate::render::draw_floating(d, name, &[], &["STAND", "NONE"], age, "");
    d.pop();
    d.set_light(light);
}

/// emitSpawnerParticles: every other game tick while the visuals were drawn, a smoke and a flame at one random point
/// of the cage (here in the client tick, as particles need the mutable host).
pub(crate) fn client_tick(host: &mut dyn ClientHost, ev: &mut BlockEntityClientTickEvent<'_>) {
    let drawn = SPINS.lock().unwrap().get_or_insert_default().get(&ev.pos).map(|s| s.drawn);
    let Some(t) = drawn else { return };
    if !holding_habitat(host) || t % PARTICLE_EMIT_INTERVAL_TICKS != 0 || display_species(&ev.entity.nbt).is_empty() {
        return;
    }
    let r = |a: f32, b: f32| (a + (b - a) * crate::party::rand(1_000_000) as f32 / 1_000_000.0) as f64;
    let [x, y, z] = ev.pos;
    let at = [x as f64 + r(CAGE_XZ.0, CAGE_XZ.1), y as f64 + r(CAGE_Y.0, CAGE_Y.1), z as f64 + r(CAGE_XZ.0, CAGE_XZ.1)];
    for &k in PARTICLES.get().into_iter().flatten() {
        host.add_particle(&ParticleOptions::simple(k), at, [0.0; 3]);
    }
}

/// getUpdateTag: what the renderer needs, the mimicked block.
pub(crate) fn update_tag(ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
    let mut tag = Compound::new();
    for k in [MIMIC, DISPLAY] {
        if let Some(v) = ev.entity.nbt.get(&k.into()) {
            tag.insert(k.into(), v.clone());
        }
    }
    Some(tag)
}

pub(crate) fn submit(host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
    if holding_habitat(host) {
        spawner_visuals(ev);
        let text = host.block_state_string(ev.state).unwrap_or_default();
        let props: Vec<(String, String)> = text
            .trim_end_matches(']')
            .split_once('[')
            .map(|(_, p)| p.split(',').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect())
            .unwrap_or_default();
        let props: Vec<(&str, &str)> = props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        if let Some(k) = host.block_key(BLOCK) {
            ev.draw.block(k, &props);
        }
        return;
    }
    let mimic = str_of(&ev.entity.nbt, MIMIC).unwrap_or_else(|| "minecraft:stone".to_owned());
    let key = host.block_key(&mimic).or_else(|| host.block_key("minecraft:stone"));
    if let Some(k) = key {
        if !ev.draw.block(k, &[]) {
            if let Some(stone) = host.block_key("minecraft:stone") {
                ev.draw.block(stone, &[]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_and_scale() {
        let mut s = Spin { spin: 0.0, o_spin: 0.0, delay: BASE_SPAWN_DELAY, last: i64::MIN, drawn: 0 };
        tick_spin(&mut s, 100);
        assert!((s.spin - 1000.0 / 219.0).abs() < 1e-9 && s.delay == 19);
        tick_spin(&mut s, 102);
        assert_eq!(s.delay, 17);
        // A small mon is vanilla-sized (0.53125 * 0.6), a big one fits the cage.
        assert!((fitted_scale(0.3, 0.3) - 0.53125 * 0.6).abs() < 1e-6);
        assert!(fitted_scale(3.0, 4.0) < 0.1);
        assert!((rot_lerp(0.5, 350.0, 10.0) - 360.0).abs() < 1e-4);
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("blocks::habitat::SPINS", SPINS.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
}
