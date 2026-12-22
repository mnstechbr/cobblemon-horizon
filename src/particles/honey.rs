//! Honey particles: the vanilla drips and falls Cobblemon spawns for honey.
//! - PokemonClientDelegate.spawnAspectParticle (aspectParticleMap): a Pokémon with `honey_drenched` drips falling honey,
//!   one with `has_nectar` falling nectar (7.5%), `poke_snack_crumbed` 3 poke snack crumbs (5%), `alpha_eyes` the
//!   alpha_eyes effect at its visible eye locators (25%); amounts halved / quartered by the particle setting. A particle
//!   somewhere in its box (CobblemonClient's tick
//!   over the Pokémon in the 16-block box around the player, silent ones skipped).
//! - SaccharineLeafBlock.animateTick: leaves of age 1 / 2 drip honey (0-2 tries at 2.5% / 5%) from their underside
//!   when nothing solid is below. The SDK has no animateTick hook, so ClientLevel.animateTick's sampling is done here:
//!   667 random blocks within 16 and 667 within 32 of the player each client tick.
//! - SaccharineLogBlockParticlesHandler: a slathered log a spawn used bursts honey block crumbs and falling honey
//!   from its face, and poofs at the Pokémon.
use std::sync::OnceLock;

use mod_api::{ClientHost, HostBlockStates, ParticleKey, ParticleOptions, Registrar, ServerHost};

use crate::molang::random;

struct Keys {
    dripping_honey: ParticleKey,
    falling_honey: ParticleKey,
    falling_nectar: ParticleKey,
    block: ParticleKey,
    poof: ParticleKey,
}

static KEYS: OnceLock<Keys> = OnceLock::new();

pub fn register(r: &mut dyn Registrar) {
    let _ = KEYS.set(Keys {
        dripping_honey: r.particle_key("minecraft:dripping_honey"),
        falling_honey: r.particle_key("minecraft:falling_honey"),
        falling_nectar: r.particle_key("minecraft:falling_nectar"),
        block: r.particle_key("minecraft:block"),
        poof: r.particle_key("minecraft:poof"),
    });
}

const LEAVES: &str = "cobblemon:saccharine_leaves";

/// Client tick: the aspect particles and the leaves' drips.
pub fn client_tick(host: &mut dyn ClientHost) {
    let Some(k) = KEYS.get() else { return };
    let Some(player) = host.local_player().map(|p| p.entity()) else { return };
    let Some(me) = player.position(&*host) else { return };
    let setting = host.graphics_options().particles;
    for (id, aspects) in crate::render::drawn_aspects() {
        let Some(e) = host.entity(id) else { continue };
        if e.is_silent(&*host).unwrap_or(false) {
            continue;
        }
        let (Some(pos), Some(bb)) = (e.position(&*host), e.bounding_box(&*host)) else { continue };
        if (0..3).any(|i| (pos[i] - me[i]).abs() > 8.0) {
            continue;
        }
        for a in &aspects {
            // aspectParticleMap: particle, chance, amount
            let (key, chance, amount) = match a.as_str() {
                "honey_drenched" => (Some(k.falling_honey), 0.075, 1),
                "poke_snack_crumbed" => (None, 0.05, 3),
                "has_nectar" => (Some(k.falling_nectar), 0.075, 1),
                "alpha_eyes" => {
                    if 0.25 > random() {
                        for _ in 0..super::setting_amount(1, setting) {
                            super::play_containing(id, "cobblemon:alpha_eyes", "eye");
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if chance > random() {
                let opt = match key {
                    Some(key) => ParticleOptions::simple(key),
                    None => ParticleOptions::block(k.block, "cobblemon:block/food/poke_snack_particle".into(), 0xFFFFFF),
                };
                for _ in 0..super::setting_amount(amount, setting) {
                    let at = [0, 1, 2].map(|i| bb[0][i] + (bb[1][i] - bb[0][i]) * random());
                    host.add_particle(&opt, at, [0.0; 3]);
                }
            }
        }
    }
    leaves(host, k, me);
}

/// ClientLevel.animateTick around the player, for saccharine leaves only.
fn leaves(host: &mut dyn ClientHost, k: &Keys, me: [f64; 3]) {
    let Some(level) = host.local_player().and_then(|p| p.entity().level(&*host)) else { return };
    let base = me.map(|x| x.floor() as i32);
    let meta = host.block_states();
    let mut drips = vec![];
    for radius in [16, 32] {
        for _ in 0..667 {
            let p = [0, 1, 2].map(|i| base[i] + (random() * radius as f64) as i32 - (random() * radius as f64) as i32);
            let Some(state) = level.block_state(&*host, p) else { continue };
            let Some(id) = level.block(&*host, p).map(|b| b.id(&*host)) else { continue };
            if id != LEAVES {
                continue;
            }
            let prop = |key: &str| state.property(&meta, key).ok().flatten().map(str::to_owned);
            let rate = match prop("age").as_deref() {
                Some("1") => 0.025,
                Some("2") => 0.05,
                _ => continue,
            };
            if prop("waterlogged").as_deref() == Some("true") {
                continue;
            }
            // random.nextInt(3) tries
            for _ in 0..(random() * 3.0) as u32 {
                if random() < rate {
                    drips.push(p);
                }
            }
        }
    }
    drop(meta);
    for p in drips {
        // SaccharineLeafBlock.spawnHoneyParticles allows drips above transparent full blocks such as glass.
        let below = [p[0], p[1] - 1, p[2]];
        let bb = [below[0] as f64, below[1] as f64, below[2] as f64, below[0] as f64 + 1.0, below[1] as f64 + 1.0, below[2] as f64 + 1.0];
        let solid = level.block_state(&*host, below).and_then(|s| host.block_states().is_solid_render(s)) == Some(true);
        let full = solid && level.collision_boxes(&*host, bb).is_some_and(|b| b.iter().any(|b| b[4] >= below[1] as f64 + 1.0));
        let wet = level.fluid_state(&*host, below).is_some_and(|f| f.amount > 0);
        if full || wet {
            continue;
        }
        let at = [p[0] as f64 + random(), p[1] as f64 - 0.05, p[2] as f64 + random()];
        host.add_particle(&ParticleOptions::simple(k.dripping_honey), at, [0.0; 3]);
    }
}

/// Server: SaccharineLogBlockParticlesPacket for the slathered log at `log` facing `facing` (sent before the log goes
/// back to a plain one), with the Pokémon moved to `safe`: spawnParticlesAtBlockFace's 15 honey block crumbs and 15
/// falling honey uniform on the face, and 5 poofs at `safe` + [0, 1) each axis; one still particle each.
pub fn log_burst(host: &mut dyn ServerHost, level: mod_api::LevelRef, log: [i32; 3], facing: &str, safe: Option<[i32; 3]>) {
    let Some(k) = KEYS.get() else { return };
    let honey = host.block_state_id("minecraft:honey_block");
    let one = |host: &mut dyn ServerHost, key: ParticleKey, state, base: [i32; 3], off: [f64; 3]| {
        let at = [base[0] as f64 + off[0], base[1] as f64 + off[1], base[2] as f64 + off[2]];
        let _ = level.send_particles(host, &ParticleOptions::simple(key), state, at, [0.0; 3], 0.0, 1);
    };
    for (key, state) in [(k.block, honey), (k.falling_honey, None)] {
        for _ in 0..15 {
            one(host, key, state, log, face_point(facing, [random(), random()]));
        }
    }
    if let Some(s) = safe {
        for _ in 0..5 {
            one(host, k.poof, None, s, [random(), random(), random()]);
        }
    }
}

/// spawnParticlesAtBlockFace's point on the `facing` face for two uniform rolls.
fn face_point(facing: &str, [a, b]: [f64; 2]) -> [f64; 3] {
    match facing {
        "up" => [a, 1.0, b],
        "down" => [a, 0.0, b],
        "south" => [a, b, 1.0],
        "east" => [1.0, a, b],
        "west" => [0.0, a, b],
        _ => [a, b, 0.0],
    }
}
