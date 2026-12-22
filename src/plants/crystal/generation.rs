//! Native TypeGemFeature. Placement modifiers, biome selection and the decoration RNG belong to Horizon.
use std::collections::HashMap;
use mod_api::{BlockKey, BlockState, BlockUpdateFlags, FeatureContext, FeatureError, FeatureType, LegacyRandom, RandomSource, Registrar};

use super::{add, connected_from, dir_vec, growth_type, neg, CORE, DIRS, GEMS, GROWTH_CHANCE, INITIAL_EXPANSION_CYCLES};

type Pos = [i32; 3];

struct TypeGems {
    core: BlockKey,
    air: BlockKey,
    blocks: [BlockKey; GEMS.len()],
    clusters: [BlockKey; GEMS.len()],
}

pub(super) fn register(r: &mut dyn Registrar) {
    let gems = TypeGems {
        core: r.block_key(CORE),
        air: r.block_key("minecraft:air"),
        blocks: GEMS.map(|name| r.block_key(&format!("cobblemon:{name}_gem_block"))),
        clusters: GEMS.map(|name| r.block_key(&format!("cobblemon:{name}_gem_cluster"))),
    };
    r.register_feature_type("type_gem", Vec::new(), gems);
}

// The generator may accept a write to a completed chunk without changing it.
// Read back both blocks, and undo an orphan gem if the core could not be placed.
fn place_pair<S: Copy>(origin: Pos, at: Pos, air: S, gem: S, core: S, mut write: impl FnMut(Pos, S) -> bool) -> bool {
    if !write(at, gem) {
        return false;
    }
    if !write(origin, core) {
        write(at, air);
        return false;
    }
    true
}

fn write(ctx: &mut dyn FeatureContext, p: Pos, state: BlockState) -> bool {
    ctx.ensure_can_write(p)
        && ctx.set_block(p, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS)
        && ctx.block(p) == Some(state)
}

impl FeatureType for TypeGems {
    fn place(&self, ctx: &mut dyn FeatureContext, origin: Pos) -> Result<bool, FeatureError> {
        // The configured feature applies the deepslate_ore_replaceables predicate to this
        // origin before calling us, even for /place feature. Never decorate an existing core twice.
        if !ctx.ensure_can_write(origin) || ctx.block(origin).is_none_or(|s| s.block() == self.core) {
            return Ok(false);
        }
        let mut air = Vec::with_capacity(6);
        for (_, offset) in DIRS {
            let p = add(origin, offset);
            if ctx.ensure_can_write(p) && let Some(state) = ctx.block(p) && ctx.is_air(state) {
                air.push((p, state));
            }
        }
        if air.is_empty() {
            return Ok(false);
        }
        let (at, old) = air[ctx.random().next_int_bound(air.len() as i32) as usize];
        let kind = ctx.random().next_int_bound(GEMS.len() as i32) as usize;
        let gem = ctx.state(self.blocks[kind]);
        let core = ctx.state(self.core);
        if !place_pair(origin, at, old, gem, core, |p, state| write(ctx, p, state)) {
            return Ok(false);
        }

        // Kotlin's decideClusterGrowthType creates a separate random. Keep it independent
        // of placement draws but reproducible on parallel worldgen workers.
        let seed = growth_seed(ctx.seed().unwrap_or_default(), origin);
        let mut patch = Patch {
            ctx, gems: self, growth: LegacyRandom::new(seed), states: HashMap::new(), sizes: HashMap::new(),
        };
        patch.expand(origin);
        Ok(true)
    }
}

fn growth_seed(seed: i64, [x, y, z]: Pos) -> i64 {
    seed ^ i64::from(x).wrapping_mul(341873128712) ^ i64::from(z).wrapping_mul(132897987541) ^ i64::from(y)
}

/// This cache belongs to one placement. Writes go through to the region immediately.
/// Recompute connected components only after a cluster becomes a block.
struct Patch<'a> {
    ctx: &'a mut dyn FeatureContext,
    gems: &'a TypeGems,
    growth: LegacyRandom,
    states: HashMap<Pos, BlockState>,
    sizes: HashMap<Pos, usize>,
}

impl Patch<'_> {
    fn get(&mut self, p: Pos) -> Option<BlockState> {
        if let Some(&s) = self.states.get(&p) {
            return Some(s);
        }
        if !self.ctx.ensure_can_write(p) {
            return None;
        }
        let state = self.ctx.block(p)?;
        self.states.insert(p, state);
        Some(state)
    }

    fn set(&mut self, p: Pos, state: BlockState) -> bool {
        if !write(self.ctx, p, state) {
            return false;
        }
        self.states.insert(p, state);
        true
    }

    fn connected(&mut self, pos: Pos) -> Vec<Pos> {
        connected_from(pos, |p| self.get(p).is_some_and(|s| self.gems.blocks.contains(&s.block())))
    }

    fn add_clusters(&mut self, pos: Pos, state: BlockState) {
        for (name, d) in DIRS {
            if self.ctx.random().next_float() >= GROWTH_CHANCE {
                continue;
            }
            let roll = self.growth.next_double();
            // The core itself and just-converted cluster states have no BLOCK_TO_CLUSTER entry.
            let Some(i) = self.gems.blocks.iter().position(|&b| b == state.block()) else { return };
            let at = add(pos, d);
            if self.get(at).map(|s| s.block()) != Some(self.gems.air) {
                continue;
            }
            let size = if let Some(&size) = self.sizes.get(&pos) {
                size
            } else {
                let component = self.connected(pos);
                let size = component.len();
                self.sizes.extend(component.into_iter().map(|p| (p, size)));
                size
            };
            let cluster = self.ctx.state_with(self.gems.clusters[i], &[
                ("facing", name), ("growth_type", growth_type(size, roll)), ("stage", "0"),
            ]);
            self.set(at, cluster);
        }
    }

    fn grow_clusters(&mut self, pos: Pos) -> bool {
        let mut changed = false;
        for (name, d) in DIRS {
            let p = add(pos, d);
            let Some(state) = self.get(p) else { continue };
            let Some(i) = self.gems.clusters.iter().position(|&b| b == state.block()) else { continue };
            let meta = self.ctx.metadata();
            let Some(facing) = state.property(meta, "facing").ok().flatten() else { continue };
            let support = add(p, neg(dir_vec(facing)));
            let aligned = facing == name;
            let stage = state.property(meta, "stage").ok().flatten().and_then(|s| s.parse::<usize>().ok());
            let growth = state.property(meta, "growth_type").ok().flatten();
            let grows = growth == Some("full") || (growth == Some("stunted") && stage.is_some_and(|s| s < 3));
            // Kotlin evaluates the facing/chance test before OR-ing it with forceGrow.
            if aligned {
                let _ = self.ctx.random().next_float();
            }
            let Some(stage) = stage else { continue };
            if !grows || !self.get(support).is_some_and(|s| s.block() == self.gems.core || self.gems.blocks.contains(&s.block())) {
                continue;
            }
            if stage < 3 {
                if let Ok(next) = state.with(self.ctx.metadata(), "stage", ["1", "2", "3"][stage]) {
                    self.set(p, next);
                }
            } else {
                let gem = self.ctx.state(self.gems.blocks[i]);
                if self.set(p, gem) {
                    changed = true;
                    self.sizes.clear();
                    self.add_clusters(p, state);
                }
            }
        }
        changed
    }

    fn expand(&mut self, origin: Pos) {
        let mut blocks = self.connected(origin);
        for _ in 0..INITIAL_EXPANSION_CYCLES {
            // Kotlin snapshots the connected list once per expansion, not once per face.
            let mut changed = false;
            for &p in &blocks {
                let Some(state) = self.get(p) else { continue };
                self.add_clusters(p, state);
                changed |= self.grow_clusters(p);
            }
            if changed {
                blocks = self.connected(origin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gem_pair_writes_once_or_rolls_back() {
        let (origin, at) = ([0, -32, 0], [1, -32, 0]);
        let mut calls = Vec::new();
        assert!(place_pair(origin, at, "air", "gem", "core", |p, s| { calls.push((p, s)); true }));
        assert_eq!(calls, vec![(at, "gem"), (origin, "core")]);
        calls.clear();
        assert!(!place_pair(origin, at, "air", "gem", "core", |p, s| { calls.push((p, s)); p != origin }));
        assert_eq!(calls, vec![(at, "gem"), (origin, "core"), (at, "air")]);
        calls.clear();
        assert!(!place_pair(origin, at, "air", "gem", "core", |p, s| { calls.push((p, s)); false }));
        assert_eq!(calls, vec![(at, "gem")]);
    }

    #[test]
    fn gem_expansion_visits_shared_faces_once() {
        let origin = [0, -20, 0];
        let gems = [[1, -20, 0], [0, -20, 1], [1, -20, 1], [3, -20, 0]];
        let positions = connected_from(origin, |pos| gems.contains(&pos));
        assert_eq!(positions, vec![origin, gems[1], gems[0], gems[2]]);
        assert_eq!(growth_type(16, 0.6), "full");
        assert_eq!(growth_type(17, 0.6), "stunted");
        assert_ne!(growth_seed(0, origin), growth_seed(0, gems[0]));
    }
}
