//! Declarative Explorer extensions. Only the server reads the optional file.
//! No client-side file, command or executable is accepted in a survey response.
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::RwLock;

const FILE: &str = "cobblemon/explorer.json";
static REGISTRY: RwLock<Option<Registry>> = RwLock::new(None);

#[derive(Default)]
struct Registry {
    plates: HashMap<String, (String, u32)>,
    tiers: HashMap<String, String>,
}

fn clean(label: &str, limit: usize) -> bool {
    !label.trim().is_empty()
        && label.chars().count() <= limit
        && !label.chars().any(|c| c.is_control() || c == '§')
}

fn parse(bytes: &[u8]) -> Option<Registry> {
    if bytes.len() > 131072 {
        return None;
    }
    let data: Value = serde_json::from_slice(bytes).ok()?;
    if data["version"] != 1 {
        return None;
    }
    let mut registry = Registry::default();
    for group in ["biomes", "dimensions", "tiers"] {
        let Some(entries) = data.get(group) else {
            continue;
        };
        let entries = entries.as_object()?;
        if entries.len() > 512 {
            return None;
        }
        for (id, entry) in entries {
            if !clean(id, 128) {
                return None;
            }
            if group == "tiers" {
                let label = entry.as_str()?;
                if !clean(label, 18) {
                    return None;
                }
                registry.tiers.insert(id.clone(), label.to_owned());
                continue;
            }
            let label = entry["label"].as_str()?;
            let rgb = entry["color"].as_str()?.strip_prefix('#')?;
            if !clean(label, 20) || rgb.len() != 6 || !rgb.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let color = u32::from_str_radix(rgb, 16).ok()?;
            registry
                .plates
                .insert(format!("{group}/{id}"), (label.to_owned(), color));
        }
    }
    Some(registry)
}

pub(crate) fn load_explorer(files: &dyn mod_api::ConfigFiles) {
    let Ok(path) = mod_api::ConfigPath::new(FILE) else {
        return;
    };
    let registry = files.read(&path).ok().and_then(|bytes| {
        let parsed = parse(&bytes);
        if parsed.is_none() {
            eprintln!("[cobblemon] Invalid {FILE}, using built-in Explorer registry");
        }
        parsed
    });
    *REGISTRY.write().unwrap() = registry;
}

impl Registry {
    fn apply(&self, groups: &mut Value, biome: &str, dimension: &str) {
        let Some(groups) = groups.as_array_mut() else {
            return;
        };
        let plate = self
            .plates
            .get(&format!("biomes/{biome}"))
            .or_else(|| self.plates.get(&format!("dimensions/{dimension}")));
        for group in groups {
            if let Some(label) = group[0].as_str().and_then(|id| self.tiers.get(id)) {
                group[0] = json!(label);
            }
            if let Some((name, color)) = plate {
                if let Some(fields) = group.as_array_mut() {
                    fields.resize(4, Value::Null);
                    fields[3] = json!([name, color]);
                }
            }
        }
    }
}

pub(super) fn decorate(
    host: &dyn mod_api::ServerHost,
    level: mod_api::LevelRef,
    pos: [f64; 3],
    mut groups: Value,
) -> Value {
    if let Some(reg) = REGISTRY.read().unwrap().as_ref() {
        let biome = level
            .biome_at(host, pos.map(|v| v.floor() as i32))
            .unwrap_or_default();
        let dimension = level
            .dimension()
            .id(host)
            .map(|d| d.as_str().to_owned())
            .unwrap_or_default();
        reg.apply(&mut groups, &biome, &dimension);
    }
    groups
}

#[test]
fn explorer_plate_precedence_preserves_weights_and_gear() {
    let data=br##"{"version":1,"biomes":{"forest":{"label":"Woods","color":"#173E09"}},"dimensions":{"land":{"label":"Valley","color":"#11B900"}},"tiers":{"common":"Local"}} "##;
    let registry = parse(data).unwrap();
    for (biome, label) in [("forest", "Woods"), ("other", "Valley")] {
        let mut rows = json!([["common", [["a", 100]], true]]);
        registry.apply(&mut rows, biome, "land");
        assert_eq!(rows[0][0], "Local");
        assert_eq!(rows[0][1], json!([["a", 100]]));
        assert_eq!(rows[0][2], true);
        assert_eq!(rows[0][3][0], label);
    }
    assert!(parse(br#"{"version":1,"tiers":{"common":" "}}"#).is_none());
    assert!(parse(br#"{"version":1,"biomes":{"a":{"label":"bad","color":"00"}}}"#).is_none());
}
