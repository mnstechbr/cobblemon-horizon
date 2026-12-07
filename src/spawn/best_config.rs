//! BestSpawnerConfig: data/cobblemon/spawning/best-spawner-config.json, or with exportSpawnConfig the external
//! `config/cobblemon/spawning/best-spawner-config.json` (written from the internal one when missing, or when it is
//! older and asks replaceWithNewVersion). Loaded with the main config (Cobblemon.loadConfig/reloadConfig).
use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};

use mod_api::ConfigPath;
use serde_json::Value;

const INTERNAL: &str = include_str!("../../data/cobblemon/spawning/best-spawner-config.json");
const EXTERNAL: &str = "cobblemon/spawning/best-spawner-config.json";

pub type Buckets = Vec<(&'static str, f64)>;

#[derive(Debug, PartialEq)]
pub struct BestConfig {
    version: i64,
    replace_with_new_version: bool,
    /// spawnablePositionTypeWeights (alternate name contextWeights); a missing type weighs 1.
    pub types: Buckets,
    pub world: Buckets,
    pub fishing: Buckets,
    pub snack: Buckets,
    pub habitat: Buckets,
}

/// Bucket and type names live for the whole run (a reload adds only names it has not seen).
fn intern(s: &str) -> &'static str {
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = NAMES.lock().unwrap();
    let set = g.get_or_insert_default();
    if let Some(n) = set.get(s) {
        return n;
    }
    let n: &'static str = Box::leak(s.to_owned().into_boxed_str());
    set.insert(n);
    n
}

/// A Gson `MutableMap<String, Float>` (field `names[0]`, else the alternate `names[1]`) in the file's order, else
/// the class default.
fn map(text: &str, v: &Value, names: &[&str], default: &[(&str, f64)]) -> Buckets {
    let Some((name, o)) = names.iter().find_map(|n| Some((*n, v.get(*n)?))).and_then(|(n, o)| Some((n, o.as_object()?))) else {
        return default.iter().map(|&(k, w)| (intern(k), w as f32 as f64)).collect();
    };
    // serde_json's map is sorted (no preserve_order offline): order the keys by where they first follow the field name.
    let start = text.find(&format!("\"{name}\"")).unwrap_or(0);
    let at = |k: &str| text[start..].find(&format!("\"{k}\"")).unwrap_or(usize::MAX);
    let mut b: Buckets = o.iter().filter_map(|(k, w)| Some((intern(k), w.as_f64()? as f32 as f64))).collect();
    b.sort_by_key(|(k, _)| at(k));
    b
}

const SMALL: [(&str, f64); 4] = [("common", 83.25), ("uncommon", 11.25), ("rare", 4.125), ("ultra-rare", 1.375)];

/// Gson's fromJson onto the class: a field in the file replaces the class default whole.
fn parse(text: &str) -> Option<BestConfig> {
    let v: Value = serde_json::from_str(text).ok()?;
    v.is_object().then_some(())?;
    Some(BestConfig {
        version: v["version"].as_i64().unwrap_or(2),
        replace_with_new_version: v["replaceWithNewVersion"].as_bool().unwrap_or(true),
        types: map(text, &v, &["spawnablePositionTypeWeights", "contextWeights"], &[("grounded", 1.0), ("submerged", 0.99), ("surface", 0.01), ("seafloor", 1.0)]),
        world: map(text, &v, &["worldBuckets"], &[("common", 94.05), ("uncommon", 5.0), ("rare", 0.5), ("ultra-rare", 0.2), ("boss", 0.25)]),
        fishing: map(text, &v, &["fishingBuckets"], &SMALL),
        snack: map(text, &v, &["pokeSnackBuckets"], &SMALL),
        habitat: map(text, &v, &["activatedHabitatBuckets"], &SMALL),
    })
}

static CONFIG: RwLock<Option<Arc<BestConfig>>> = RwLock::new(None);

/// BestSpawner.config (the internal file until the server loads it).
pub fn get() -> Arc<BestConfig> {
    if let Some(c) = CONFIG.read().unwrap().as_ref() {
        return c.clone();
    }
    let c = Arc::new(parse(INTERNAL).expect("internal best-spawner-config"));
    *CONFIG.write().unwrap() = Some(c.clone());
    c
}

/// SpawnablePositionType.getWeight.
pub fn type_weight(t: &str) -> f64 {
    get().types.iter().find(|w| w.0 == t).map_or(1.0, |w| w.1)
}

/// BestSpawnerConfig.load.
pub fn load(files: &dyn mod_api::ConfigFiles) {
    let internal = parse(INTERNAL).expect("internal best-spawner-config");
    let mut c = internal;
    if crate::config::get().exportSpawnConfig {
        if let Ok(path) = ConfigPath::new(EXTERNAL) {
            let external = match files.read(&path) {
                Ok(bytes) => {
                    let e = String::from_utf8(bytes).ok().and_then(|t| parse(&t));
                    if e.is_none() {
                        eprintln!("[cobblemon] Unable to load external Best Spawner configuration");
                    }
                    e
                }
                Err(_) => None,
            };
            match external {
                Some(e) if !(e.replace_with_new_version && c.version > e.version) => c = e,
                // saveExternal: the internal file's bytes.
                _ => {
                    let _ = files.write(&path, INTERNAL.as_bytes());
                }
            }
        }
    }
    *CONFIG.write().unwrap() = Some(Arc::new(c));
}

#[cfg(test)]
#[test]
fn reads_like_gson() {
    let c = parse(INTERNAL).unwrap();
    assert_eq!(c.world, vec![("common", 94.0), ("uncommon", 5.0), ("rare", 0.5), ("ultra-rare", 0.2f32 as f64), ("boss", 0.3f32 as f64)]);
    assert_eq!(c.types.len(), 3);
    assert_eq!(c.fishing[3], ("ultra-rare", 1.375));
    // Absent fields keep the class defaults; contextWeights is the old name.
    let d = parse(r#"{"version":1,"contextWeights":{"grounded":2}}"#).unwrap();
    assert_eq!((d.version, d.types.clone(), d.world[0]), (1, vec![("grounded", 2.0)], ("common", 94.05f32 as f64)));
    assert!(parse("[]").is_none());
    // the file's key order, even where another map names the same buckets first
    let o = parse(r#"{"fishingBuckets":{"rare":1,"common":2},"worldBuckets":{"ultra-rare":3,"common":4,"rare":5}}"#).unwrap();
    assert_eq!((o.fishing, o.world), (vec![("rare", 1.0), ("common", 2.0)], vec![("ultra-rare", 3.0), ("common", 4.0), ("rare", 5.0)]));
}
