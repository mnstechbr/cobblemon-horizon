//! The fishing spawner (BestSpawner.fishingSpawner): FishingSpawnablePosition at the bobber, FishingSpawningCondition,
//! BucketNormalizingInfluence for bait and Luck of the Sea, PlayerLevelRangeInfluence, the habitat blocks
//! FishingSpawnerFactory.findHabitatInfluences finds (natural habitats with fishing spawns), over the "fishing" details.
//! The bobber (fishing/mod.rs) plans at the bite and times its hook window from the chosen bucket's weight.
use std::collections::HashSet;

use mod_api::{BlockKey, Host, LevelRef, LightLayer};
use serde_json::Value;

use super::{allowed, fits, influence, pool, spawn_level, weight, weighted, Ctx, Spawner, Spot};
use crate::party::rand;

/// The fishing spawner's spawn_buckets.

/// The rod as FishingSpawningCondition reads it.
pub struct Rod<'a> {
    /// The rod's item id ("cobblemon:poke_rod").
    pub id: &'a str,
    /// The bait's item id.
    pub bait: Option<&'a str>,
    pub lure: i32,
    /// stackedLureTier (the bait's rarity_bucket values) + Luck of the Sea.
    pub tier: i32,
}

pub struct Plan {
    /// The chosen spawn bucket (SpawnAction.bucket).
    pub bucket: &'static str,
    pub species: String,
    /// PokemonProperties from the detail plus its level.
    pub props: String,
}

/// BestSpawner.fishingSpawner.buckets[bucket]: the bucket's configured weight, 50 for an unknown one.
pub fn bucket_weight(bucket: &str) -> f32 {
    super::best_config::get().fishing.iter().find(|b| b.0 == bucket).map_or(50.0, |b| b.1 as f32)
}

/// BucketNormalizingInfluence: with a tier, weights flatten toward each other (w^(1/factor)).
fn normalized(w: f64, tier: i32) -> f64 {
    if tier <= 0 { w } else { w.powf(1.0 / (1.29 + 0.2 * (tier - 1) as f64)) }
}

/// FishingSpawningCondition's own fields, which `fits` does not read.
/// shortcut: the `rod` item condition is not checked, no spawn file uses it; add with one.
fn rod_fits(c: &Value, rod: &Rod) -> bool {
    if let Some(min) = c.get("minLureLevel").and_then(Value::as_i64) {
        if (rod.lure as i64) < min || c.get("maxLureLevel").and_then(Value::as_i64).is_some_and(|m| rod.lure as i64 > m) {
            return false;
        }
    }
    if c.get("bait").and_then(Value::as_str).is_some_and(|b| rod.bait != Some(b)) {
        return false;
    }
    !c.get("rodType").and_then(Value::as_str).is_some_and(|t| t != rod.id)
}

/// FishingSpawner.calculateSpawnActionForPosition at the bobber; `bait_weight` is SpawnBaitInfluence.affectWeight per
/// species. None when nothing fits (no bite).
pub fn plan(host: &dyn Host, level: LevelRef, pos: [f64; 3], party_max: Option<u32>, rod: &Rod, bait_weight: impl Fn(&str) -> f64) -> Option<Plan> {
    evaluate(host, level, pos, party_max, rod, bait_weight, None)
}

pub(crate) type Forecast = Vec<(&'static str, Vec<(String, f64)>)>;

/// Preview at the nearest water block using the same rod and bait weights as a bite. Never roll a catch.
pub(crate) fn forecast(host: &dyn Host, level: LevelRef, pos: [f64; 3], rod: &Rod, bait_weight: impl Fn(&str) -> f64) -> Forecast {
    let [x,y,z] = pos.map(|v| v.floor() as i32);
    let mut points = Vec::new();
    for i in -4..=4 {
        for j in -3..=1 {
            for k in -4..=4 {
                let d = i*i + j*j + k*k;
                if d <= 16 { points.push((d, [x+i,y+j,z+k])); }
            }
        }
    }
    points.sort_unstable();
    let mut result = Vec::new();
    if let Some((_,p)) = points.into_iter().find(|(_,p)| level.fluid_state(host,*p)
        .is_some_and(|f| f.amount > 0 && f.fluid.id(host) == "minecraft:water")) {
        evaluate(host, level, p.map(|v| v as f64), None, rod, bait_weight, Some(&mut result));
    }
    result
}

fn evaluate(host: &dyn Host, level: LevelRef, pos: [f64; 3], party_max: Option<u32>, rod: &Rod,
            bait_weight: impl Fn(&str) -> f64, mut preview: Option<&mut Forecast>) -> Option<Plan> {
    let p = pos.map(|v| v.floor() as i32);
    let up = [p[0], p[1] + 1, p[2]];
    let dark = level.get_sky_darken(host).unwrap_or(0);
    let raw = |q: [i32; 3]| {
        let block = level.brightness(host, LightLayer::Block, q).unwrap_or(0);
        block.max(level.brightness(host, LightLayer::Sky, q).unwrap_or(0) - dark)
    };
    // AABB.ofSize(pos, 10, 10, 10): every distinct block within 5.
    let mut nearby: Vec<BlockKey> = vec![];
    for x in p[0] - 5..=p[0] + 5 {
        for y in p[1] - 5..=p[1] + 5 {
            for z in p[2] - 5..=p[2] + 5 {
                if let Some(b) = level.block(host, [x, y, z]) {
                    if !nearby.contains(&b) {
                        nearby.push(b);
                    }
                }
            }
        }
    }
    let spot = Spot {
        p,
        kind: 0,
        light: raw(p),
        sky: raw(up),
        see_sky: level.can_see_sky_from_below_water(host, p).unwrap_or(false),
        biome: level.biome_at(host, p).unwrap_or_default(),
        base: level.block(host, p)?,
        fluid: level.fluid_state(host, p).filter(|f| f.amount > 0).map(|f| f.fluid.id(host)),
        source: level.fluid_state(host, p).is_some_and(|f| f.source),
        nearby,
        height: 0,
        depth: 0,
        markers: vec![],
        on: vec![],
    };
    let infl = influence::detect(host, level, p, [1, 1, 1], Spawner::Fishing);
    let spot = Spot { on: (0..infl.len()).collect(), ..spot };
    let mut cx = Ctx::new(host, level);
    let entries = pool(None, &infl);
    let fishing: Vec<&super::Entry> = entries.iter().filter(|e| e.d["p"].as_str() == Some("fishing") && allowed(e, &spot, &infl, Spawner::Fishing)).collect();
    let used: HashSet<&str> = fishing.iter().filter_map(|e| e.d["b"].as_str()).collect();
    let buckets: Vec<(&'static str, f64)> = super::best_config::get().fishing.iter().filter(|b| used.contains(b.0)).map(|&(b, w)| (b, normalized(w, rod.tier))).collect();
    let selected = if preview.is_none() { Some(weighted(&buckets, |b| b.1)?) } else { None };
    for (index, &(bucket, value)) in buckets.iter().enumerate() {
        if selected.is_some_and(|i| i != index) || value <= 0.0 { continue; }
        let ok = |c: &Value, cx: &mut Ctx| rod_fits(c, rod) && fits(c, &spot, cx);
        let mut options: Vec<(&Value, f64)> = vec![];
        for d in fishing.iter().map(|e| e.d).filter(|d| d["b"].as_str() == Some(bucket)) {
            let conds = d["c"].as_array().map(Vec::as_slice).unwrap_or_default();
            let antis = d["a"].as_array().map(Vec::as_slice).unwrap_or_default();
            if (conds.is_empty() || conds.iter().any(|c| ok(c, &mut cx))) && !antis.iter().any(|c| ok(c, &mut cx)) {
                let w = weight(d, &spot, &mut cx) * d["s"].as_str().map_or(1.0, &bait_weight);
                options.push((d, w));
            }
        }
        if let Some(report) = preview.as_mut() {
            let mut totals = std::collections::BTreeMap::new();
            for (d, w) in options {
                let key = d["s"].as_str().map(|s| format!("cobblemon.species.{s}.name")).unwrap_or_default();
                *totals.entry(key).or_insert(0.0) += w;
            }
            report.push((bucket, totals.into_iter().collect()));
            continue;
        }
        let d = options[weighted(&options, |o| o.1)?].0;
        let (species, lo, hi) = (d["s"].as_str()?, d["l"][0].as_u64()?, d["l"][1].as_u64()?);
        let lvl = spawn_level(lo as u32, hi as u32, party_max, rand);
        return Some(Plan { bucket, species: species.into(), props: format!("{} level={lvl}", d["q"].as_str().unwrap_or(species)) })
    }
    None
}

#[cfg(test)]
#[test]
fn fishing_rules() {
    assert_eq!(normalized(83.25, 0), 83.25);
    assert!((normalized(83.25, 1) - 83.25f64.powf(1.0 / 1.29)).abs() < 1e-9);
    let rod = Rod { id: "cobblemon:poke_rod", bait: None, lure: 0, tier: 0 };
    assert!(rod_fits(&serde_json::json!({}), &rod));
    assert!(!rod_fits(&serde_json::json!({"rodType": "cobblemon:love_rod"}), &rod));
    assert!(!rod_fits(&serde_json::json!({"minLureLevel": 1}), &rod));
    assert!(!rod_fits(&serde_json::json!({"bait": "cobblemon:oran_berry"}), &rod));
    assert!(super::details().iter().any(|d| d["p"] == "fishing" && d["s"] == "magikarp"));
}
