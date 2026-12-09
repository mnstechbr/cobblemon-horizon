//! Pokémon drops (api/drop: DropTable, ItemDropEntry; PokemonServerDelegate.doDeathDrops): a wild Pokémon that dies
//! (killed, or fainted in a wild battle) drops its held item and a roll of its form's drop table, at the entity
//! (ItemDropMethod.ON_ENTITY, Cobblemon's defaultDropItemMethod).
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mod_api::{Identifier, ItemStack, ServerHost};

use super::{entity_load, rand, Pokemon};

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub item: &'static str,
    pub percentage: f32,
    pub quantity: u32,
    pub range: Option<(u32, u32)>,
    pub max_selectable: u32,
}

pub struct Table {
    pub aspects: Vec<&'static str>,
    pub amount: (u32, u32),
    pub entries: Vec<Entry>,
}

/// One table from its `amount|entries` text (tools/gen_drops.py's format).
pub fn parse(amount: &'static str, entries: &'static str, aspects: Vec<&'static str>) -> Table {
    let pair = |s: &str| s.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    let entries = entries
        .split(';')
        .filter_map(|e| {
            let x: Vec<&'static str> = e.split('*').collect();
            Some(Entry {
                item: x.first()?,
                percentage: x.get(1)?.parse().ok()?,
                quantity: x.get(2)?.parse().ok()?,
                range: pair(x.get(3)?),
                max_selectable: x.get(4)?.parse().ok()?,
            })
        })
        .collect();
    Table { aspects, amount: pair(amount).unwrap_or((1, 1)), entries }
}

fn tables() -> &'static HashMap<&'static str, Vec<Table>> {
    static T: OnceLock<HashMap<&'static str, Vec<Table>>> = OnceLock::new();
    T.get_or_init(|| {
        let mut out: HashMap<&'static str, Vec<Table>> = HashMap::new();
        for l in super::drops_data::DROPS.lines() {
            let f: Vec<&'static str> = l.split('|').collect();
            let Some(&[sp, aspects, amount, entries]) = f.get(..4) else { continue };
            out.entry(sp).or_default().push(parse(amount, entries, aspects.split('+').filter(|a| !a.is_empty()).collect()));
        }
        out
    })
}

/// PokemonEntity.drops: the spawn detail's own table (PokemonSpawnDetail.drops), by entity; not saved, as upstream.
static SPAWN_TABLES: Mutex<Vec<(u32, &'static Table)>> = Mutex::new(vec![]);

/// PokemonSpawnAction.createEntity: `entity.drops = drops`, the detail's `amount|entries` text.
pub fn set_spawn_table(entity: u32, text: &str) {
    // one leaked table per distinct detail table (21 in the data)
    static PARSED: Mutex<Vec<(String, &'static Table)>> = Mutex::new(vec![]);
    let mut parsed = PARSED.lock().unwrap();
    let t = match parsed.iter().find(|(k, _)| k == text) {
        Some((_, t)) => *t,
        None => {
            let text: &'static str = Box::leak(text.to_owned().into_boxed_str());
            let Some((amount, entries)) = text.split_once('|') else { return };
            let t: &'static Table = Box::leak(Box::new(parse(amount, entries, vec![])));
            parsed.push((text.to_owned(), t));
            t
        }
    };
    let mut all = SPAWN_TABLES.lock().unwrap();
    all.retain(|(e, _)| *e != entity);
    // entities that despawn alive leave theirs behind; keep the newest
    if all.len() >= 4096 {
        all.remove(0);
    }
    all.push((entity, t));
}

/// FormData.drops: the last form whose aspects the Pokémon all has and that has its own table, else the species'.
pub fn table(species: &str, aspects: &[String]) -> Option<&'static Table> {
    let ts = tables().get(species)?;
    ts.iter()
        .rev()
        .find(|t| !t.aspects.is_empty() && t.aspects.iter().all(|a| aspects.iter().any(|x| x == a)))
        .or_else(|| ts.iter().find(|t| t.aspects.is_empty()))
}

/// DropTable.getDrops: `chosen` total quantity from the amount range; each pass takes the first entry whose
/// percentage roll passes (a miss still counts one), until the total is reached or nothing is left.
/// `roll(n)` gives 0..n.
pub fn get_drops<'a>(t: &'a Table, roll: &mut dyn FnMut(u32) -> u32) -> Vec<&'a Entry> {
    let chosen = t.amount.0 + roll(t.amount.1.saturating_sub(t.amount.0) + 1);
    let mut possible: Vec<&Entry> = t.entries.iter().filter(|e| e.quantity <= chosen).collect();
    let mut drops: Vec<&Entry> = vec![];
    let mut count = 0;
    while count < chosen && !possible.is_empty() {
        // Random.nextFloat() * 100 < percentage, on a 1/100000 grid.
        let Some(drop) = possible.iter().copied().find(|e| (roll(100_000) as f32 / 1000.0) < e.percentage) else {
            count += 1;
            continue;
        };
        drops.push(drop);
        count += drop.quantity;
        let remaining = chosen.saturating_sub(count);
        let times = drops.iter().filter(|d| std::ptr::eq(**d, drop)).count() as u32;
        possible.retain(|e| !(std::ptr::eq(*e, drop) && e.max_selectable <= times) && e.quantity <= remaining);
    }
    drops
}

/// The stack size an entry drops: quantityRange rolled, else quantity (0 drops nothing).
pub fn count(e: &Entry, roll: &mut dyn FnMut(u32) -> u32) -> u32 {
    match e.range {
        Some((a, b)) => a + roll(b.saturating_sub(a) + 1),
        None => e.quantity,
    }
}

/// doDeathDrops for a wild Pokémon entity: its held item, then the drop table, at its position.
/// Nothing when the cobblemon:do_pokemon_loot game rule is off.
/// A bait's drops_reroll aspect rolls the table a second time.
/// The table is the spawn detail's when it had one (`entity.drops ?: form.drops`).
pub fn drop_for(host: &mut dyn ServerHost, entity: u32, p: &Pokemon) {
    if !p.ot.is_empty() {
        return; // owned Pokémon drop nothing
    }
    let Some(e) = host.entity(entity) else { return };
    let (Some(at), Some(level)) = (e.position(&*host), e.level(&*host)) else { return };
    if matches!(level.game_rule(&*host, "cobblemon:do_pokemon_loot"), Ok(Some(mod_api::GameRuleValue::Bool(false)))) {
        return;
    }
    if let Some(held) = p.held_stack(&*host) {
        let _ = level.spawn_item(host, at[0], at[1], at[2], held, 10);
    }
    let mut stacks: Vec<(String, u32)> = vec![];
    let spawn_table = {
        let mut all = SPAWN_TABLES.lock().unwrap();
        let t = all.iter().find(|(e, _)| *e == entity).map(|(_, t)| *t);
        all.retain(|(e, _)| *e != entity);
        t
    };
    if let Some(t) = spawn_table.or_else(|| table(&p.species, &p.aspects)) {
        let mut r = |n: u32| rand(n);
        let mut drops = get_drops(t, &mut r);
        if p.aspects.iter().any(|a| a == "drops_reroll") {
            drops.extend(get_drops(t, &mut r));
        }
        for d in drops {
            let n = count(d, &mut r);
            stacks.push((d.item.to_string(), n));
        }
    }
    for (item, n) in stacks.into_iter().filter(|(_, n)| *n > 0) {
        let Some(key) = Identifier::parse(&item).ok().and_then(|id| host.item_key(&id)) else {
            eprintln!("[cobblemon] Unable to load drop item: {item}");
            continue;
        };
        let Some(stack) = ItemStack::new(key, n) else { continue };
        let _ = level.spawn_item(host, at[0], at[1], at[2], stack, 10);
    }
}

/// The living_death hook: a wild `cobblemon:` entity killed outside battle drops as Cobblemon's do.
pub fn living_death(host: &mut dyn ServerHost, entity: u32, kind: &str) {
    if !kind.starts_with("cobblemon:") {
        return;
    }
    if let Some(p) = entity_load(host, entity) {
        drop_for(host, entity, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_detail_table_wins() {
        let ponyta = crate::spawn::spawns::JSON.split("\"r\":\"").nth(1).and_then(|r| r.split('"').next()).expect("a spawn table");
        let (amount, entries) = ponyta.split_once('|').unwrap();
        let t = parse(amount, entries, vec![]);
        assert!(t.entries.len() >= 2 && t.amount.0 <= t.amount.1, "{ponyta}");
    }

    #[test]
    fn tables_and_rolls() {
        let t = table("bulbasaur", &[]).unwrap();
        assert_eq!(t.amount, (2, 2));
        assert_eq!(t.entries[0], Entry { item: "minecraft:melon_seeds", percentage: 100.0, quantity: 1, range: Some((0, 1)), max_selectable: 1 });
        // Rolls of 0 always pass: melon seeds first, then miracle seed (5%), each once.
        let d = get_drops(t, &mut |_| 0);
        assert_eq!(d.iter().map(|e| e.item).collect::<Vec<_>>(), ["minecraft:melon_seeds", "cobblemon:miracle_seed"]);
        // A miss on the 5% entry counts as a drop: only the seeds.
        let mut i = 0;
        let d = get_drops(t, &mut |_| {
            i += 1;
            if i <= 2 { 0 } else { 99_999 }
        });
        assert_eq!(d.len(), 1);
        // Form tables win when the aspects match.
        assert!(table("diglett", &["alolan".into()]).unwrap().aspects == ["alolan"]);
        assert!(table("diglett", &[]).unwrap().aspects.is_empty());
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("party::drops::SPAWN_TABLES", SPAWN_TABLES.lock().map_or(0, |g| g.len())));
}
