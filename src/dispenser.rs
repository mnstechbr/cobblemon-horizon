//! DispenserBehaviorRegistry.registerDispenserBehaviors and ShearsDispenserBehaviorMixin: what a dispenser does to
//! the block it faces with Cobblemon's behaviours, ahead of vanilla's (ChainedDispenseItemBehavior: an extra that
//! changes the stack wins, otherwise vanilla's behaviour runs).
//! - a potion (upstream's water bottle check is Items.POTION, so any potion) on a slathered saccharine log: the
//!   honey washes off (SaccharineLogSlatheredBlock.createBehavior);
//! - a honey bottle on a saccharine log: it gets slathered (SaccharineLogBlock.createBehavior);
//! - a honey bottle on unfilled saccharine leaves fills them, a potion on honeyed leaves empties them
//!   (SaccharineLeafBlock.createBehavior);
//! - shears on an apricorn, berry bush or root: ShearableBlock.attemptShear before the beehive check.
use mod_api::{BlockState, GameEventContext, HostBlockStates, RandomSource, BlockUpdateFlags, Compound, Direction, Dispensed, ItemStack, LevelRef, ServerHost, Tag};

const LOG: &str = "cobblemon:saccharine_log";
const SLATHERED: &str = "cobblemon:saccharine_log_slathered";
const LEAVES: &str = "cobblemon:saccharine_leaves";

fn offset(d: Direction) -> [i32; 3] {
    match d {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}

fn prop(host: &dyn ServerHost, state: BlockState, key: &str) -> Option<String> {
    let meta = host.block_states();
    state.property(&meta, key).ok().flatten().map(str::to_owned)
}

/// Hooks::dispenser_acts.
pub fn acts(host: &mut dyn ServerHost, dimension: &str, pos: [i32; 3], facing: Direction, stack: &ItemStack) -> Option<Dispensed> {
    let item = stack.item().id(&*host);
    if !matches!(item.as_str(), "minecraft:potion" | "minecraft:honey_bottle" | "minecraft:shears") {
        return None;
    }
    let level = host.level(dimension)?;
    let o = offset(facing);
    let at = [pos[0] + o[0], pos[1] + o[1], pos[2] + o[2]];
    let state = level.block_state(&*host, at)?;
    let block = host.block_state_string(state)?;
    let block = block.split('[').next().unwrap_or("").to_owned();
    if item == "minecraft:shears" {
        // ShearsDispenseItemBehavior: on success the shears take one damage.
        if !crate::plants::attempt_shear(host, level, at, state) {
            return None;
        }
        return Some((damaged(host, level, stack.clone()), 1000));
    }
    let honey = item == "minecraft:honey_bottle";
    let new = match block.as_str() {
        SLATHERED if !honey => {
            let axis = prop(&*host, state, "axis").unwrap_or_else(|| "y".into());
            host.block_state_id(&format!("{LOG}[axis={axis}]"))?
        }
        // The slathered log's defaultBlockState with the log's axis: facing north, honey type 0.
        LOG if honey => {
            let axis = prop(&*host, state, "axis").unwrap_or_else(|| "y".into());
            host.block_state_id(&format!("{SLATHERED}[axis={axis}]"))?
        }
        LEAVES => {
            let age: i32 = prop(&*host, state, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
            let to = if honey && age < 2 { (age + 2).min(2) } else if !honey && age > 0 { (age - 2).max(0) } else { age };
            if to == age {
                return None;
            }
            let meta = host.block_states();
            state.with(&meta, "age", &to.to_string()).ok()?
        }
        _ => return None,
    };
    let _ = level.set_block(host, at, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    let _ = level.game_event(host, "minecraft:block_change", at.map(|c| c as f64 + 0.5), GameEventContext::default());
    Some((bottle_back(host, level, pos, stack.clone()), 1000))
}

/// stack.hurtAndBreak(1): None once it breaks. Unbreaking (enchantment/unbreaking.json, non-armour entry) removes
/// the point with remove_binomial chance level / (level + 1).
fn damaged(host: &mut dyn ServerHost, level: LevelRef, mut stack: ItemStack) -> Option<ItemStack> {
    let lvl = crate::fishing::enchantment(&stack, "minecraft:unbreaking");
    if lvl > 0 && level.with_random(host, |r| r.next_float()).unwrap_or(1.0) < lvl as f32 / (lvl + 1) as f32 {
        return Some(stack);
    }
    let max = host.max_damage(stack.item()).unwrap_or(0);
    let d = stack.damage() + 1;
    if max > 0 && d >= max {
        return None;
    }
    stack.set_damage(d);
    Some(stack)
}

/// changeLogTypeDispenser / the leaves' bottle: the stack shrinks by one and a glass bottle goes into the first
/// empty slot or glass bottle stack with room, else drops at the dispenser. The remainder for the dispensed slot.
/// shortcut: when the dispensed stack empties its own slot takes the bottle, ahead of the scan (upstream's scan
/// would find an earlier empty slot or bottle stack first); the slots are written through the block entity's data.
fn bottle_back(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], stack: ItemStack) -> Option<ItemStack> {
    let bottle = mod_api::Identifier::parse("minecraft:glass_bottle").ok().and_then(|i| host.item_key(&i)).map(ItemStack::of);
    let rest = stack.shrink(1);
    if rest.is_none() {
        return bottle;
    }
    if !into_slots(host, level, pos) {
        if let Some(b) = bottle {
            let _ = level.spawn_item(host, pos[0] as f64, pos[1] as f64, pos[2] as f64, b, 10);
        }
    }
    rest
}

/// The dispenser's nine slots (its `Items` list): a glass bottle into the first empty slot or bottle stack below 64.
fn into_slots(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    let Some(be) = host.block_entity(level, pos) else { return false };
    let Some(data) = be.data(&*host) else { return false };
    let mut items = match data.get(&"Items".into()) {
        Some(Tag::List(l)) => l.clone(),
        _ => vec![],
    };
    let Some(i) = slot_for(&items) else { return false };
    match i {
        Slot::Grow(i) => {
            if let Tag::Compound(c) = &mut items[i] {
                let n = match c.get(&"count".into()) { Some(Tag::Int(n)) => *n, _ => 1 };
                c.insert("count".into(), Tag::Int(n + 1));
            }
        }
        Slot::Empty(slot) => {
            let mut c = Compound::new();
            c.insert("Slot".into(), Tag::Byte(slot as i8));
            c.insert("id".into(), Tag::String("minecraft:glass_bottle".into()));
            c.insert("count".into(), Tag::Int(1));
            items.push(Tag::Compound(c));
        }
    }
    let mut c = Compound::new();
    c.insert("Items".into(), Tag::List(items));
    be.merge_data(host, c).is_ok()
}

enum Slot {
    /// The index in `Items` of a bottle stack with room.
    Grow(usize),
    /// A free slot number.
    Empty(u8),
}

/// The first slot, in slot order, that is empty or holds glass bottles below a full stack.
fn slot_for(items: &[Tag]) -> Option<Slot> {
    let entry = |slot: u8| {
        items.iter().position(|t| matches!(t, Tag::Compound(c) if matches!(c.get(&"Slot".into()), Some(Tag::Byte(s)) if *s as u8 == slot)))
    };
    for slot in 0..9u8 {
        match entry(slot) {
            None => return Some(Slot::Empty(slot)),
            Some(i) => {
                let Tag::Compound(c) = &items[i] else { continue };
                let bottle = matches!(c.get(&"id".into()), Some(Tag::String(s)) if s.to_string_lossy() == "minecraft:glass_bottle");
                let n = match c.get(&"count".into()) { Some(Tag::Int(n)) => *n, _ => 1 };
                if bottle && n < 64 {
                    return Some(Slot::Grow(i));
                }
            }
        }
    }
    None
}

#[cfg(test)]
#[test]
fn slots() {
    let mut c = Compound::new();
    c.insert("Slot".into(), Tag::Byte(0));
    c.insert("id".into(), Tag::String("minecraft:honey_bottle".into()));
    c.insert("count".into(), Tag::Int(3));
    let mut b = Compound::new();
    b.insert("Slot".into(), Tag::Byte(1));
    b.insert("id".into(), Tag::String("minecraft:glass_bottle".into()));
    b.insert("count".into(), Tag::Int(5));
    assert!(matches!(slot_for(&[Tag::Compound(c.clone()), Tag::Compound(b)]), Some(Slot::Grow(1))));
    assert!(matches!(slot_for(&[Tag::Compound(c)]), Some(Slot::Empty(1))));
}
