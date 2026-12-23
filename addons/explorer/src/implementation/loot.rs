//! The worn-out navigator turns up in ancient cities and, rarely, as fishing treasure.
use mod_api::LootTableLoadEvent;
use mod_api::serde_json::{Value, json};

/// Table and one-in-how-many chance.
const TABLES: [(&str, u32); 2] = [
    ("minecraft:chests/ancient_city", 8),
    ("minecraft:gameplay/fishing/treasure", 20),
];

fn inject(id: &str, table: &mut Value) {
    let Some((_, odds)) = TABLES.iter().find(|(t, _)| *t == id) else {
        return;
    };
    if !table.is_object() {
        return;
    }
    let pool = json!({"rolls": 1, "entries": [
        {"type": "minecraft:item", "name": "cobblemon_explorer:explorer_navigator_old", "weight": 1},
        {"type": "minecraft:empty", "weight": odds - 1}
    ]});
    match table["pools"].as_array_mut() {
        Some(pools) => pools.push(pool),
        None => table["pools"] = json!([pool]),
    }
}

pub(crate) fn load(ev: &mut LootTableLoadEvent<'_>) {
    let id = ev.id.to_string();
    inject(&id, ev.table);
}

#[test]
fn only_the_two_tables_gain_one_pool() {
    let mut table = json!({"pools": [{}]});
    inject("minecraft:chests/ancient_city", &mut table);
    assert_eq!(table["pools"].as_array().unwrap().len(), 2);
    assert_eq!(table["pools"][1]["entries"][1]["weight"], 7);
    inject("minecraft:chests/igloo_chest", &mut table);
    assert_eq!(table["pools"].as_array().unwrap().len(), 2);
    let mut empty = json!({});
    inject("minecraft:gameplay/fishing/treasure", &mut empty);
    assert_eq!(empty["pools"][0]["entries"][1]["weight"], 19);
}
