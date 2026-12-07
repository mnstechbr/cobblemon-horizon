//! ItemStackMoLangFunctions (ItemStack.asMoLangValue) on an [`ItemRef`]: the stack is read where it lives each call,
//! and shrink/grow write it back there (the inventory slot, the Pokémon's held or cosmetic item, or the script's own).
use mod_api::{Host, Identifier, ItemStack, RegistryEntry, ServerHost, Tag};

use super::molang::{ItemRef, Obj, Shared, Val, ZERO};
use crate::fishing::Nbt;

pub fn slot(player: u128, slot: u32) -> Val {
    Val::Obj(Obj::Item(ItemRef::Slot(player, slot)))
}

pub fn held(pokemon: Obj, cosmetic: bool) -> Val {
    Val::Obj(Obj::Item(ItemRef::Held(Box::new(pokemon), cosmetic)))
}

pub fn owned(stack: Option<ItemStack>) -> Val {
    Val::Obj(Obj::Item(ItemRef::Owned(Shared::new(stack))))
}

/// A one-item stack of `id` (None for "" and unknown ids: ItemStack.EMPTY).
pub fn of_id(host: &dyn Host, id: &str) -> Option<ItemStack> {
    Identifier::parse(&super::res(id)).ok().filter(|_| !id.is_empty()).and_then(|i| host.item_key(&i)).map(ItemStack::of)
}

pub fn stack(host: &mut dyn ServerHost, r: &ItemRef) -> Option<ItemStack> {
    match r {
        ItemRef::Slot(p, i) => host.player(*p)?.inventory_slots(&*host)?.into_iter().find(|(s, _)| s == i).map(|(_, s)| s),
        ItemRef::Held(o, cosmetic) => super::pokemon_fns::with_mon(host, o, |h, p| if *cosmetic { of_id(&*h, &p.cosmetic_item) } else { p.held_stack(&*h) }).flatten(),
        ItemRef::Owned(s) => s.0.lock().unwrap().clone(),
    }
}

fn put(host: &mut dyn ServerHost, r: &ItemRef, stack: Option<ItemStack>) {
    match r {
        ItemRef::Slot(p, i) => {
            if let Some(pr) = host.player(*p) {
                let _ = pr.set_inventory_slot(host, *i, stack);
            }
        }
        ItemRef::Held(o, cosmetic) => {
            super::pokemon_fns::with_mon(host, o, |h, p| match cosmetic {
                true => p.cosmetic_item = stack.map(|s| s.item().id(&*h).to_string()).unwrap_or_default(),
                false => {
                    let drop = p.can_drop_held_item();
                    p.hold_stack(&*h, stack.as_ref(), drop)
                }
            });
        }
        ItemRef::Owned(s) => *s.0.lock().unwrap() = stack,
    }
}

/// A component's value on the stack: its patch, else the item's default.
fn component(host: &dyn Host, s: &ItemStack, id: &'static str) -> Option<Tag> {
    s.get(&Nbt(id)).or_else(|| host.item_default_component(s.item(), id))
}

fn in_tag(host: &dyn Host, id: &str, tag: &str) -> bool {
    let (Ok(reg), Ok(id)) = (Identifier::parse("minecraft:item"), Identifier::parse(id)) else { return false };
    host.registry_entry_in_tag(&RegistryEntry::new(reg, id), &super::res(tag.trim_start_matches('#'))).unwrap_or(false)
}

fn num(t: Option<Tag>) -> f64 {
    match t {
        Some(Tag::Int(v)) => v as f64,
        Some(Tag::Long(v)) => v as f64,
        Some(Tag::Double(v)) => f64::from_bits(v),
        Some(Tag::Byte(v)) => v as f64,
        _ => 0.0,
    }
}

/// ItemStackMoLangFunctions.
pub fn call(host: &mut dyn ServerHost, r: &ItemRef, name: &str, args: &[Val]) -> Val {
    let st = stack(host, r);
    let id = st.as_ref().map_or_else(|| "minecraft:air".to_string(), |s| s.item().id(&*host).to_string());
    let n = args.first().map_or(0.0, Val::num) as i64;
    match name {
        "item" => Val::Obj(Obj::ItemHolder(id)),
        "count" => Val::Num(st.as_ref().map_or(0, ItemStack::count) as f64),
        "damage_value" => Val::Num(st.as_ref().map_or(0, ItemStack::damage) as f64),
        "max_damage" => Val::Num(st.as_ref().map_or(0.0, |s| num(component(&*host, s, "minecraft:max_damage")))),
        "is_empty" => Val::bool(st.is_none()),
        // ItemStack.shrink/grow: setCount(count -/+ n); 0 or less empties it, the empty stack stays empty.
        "shrink" | "grow" => {
            if let Some(s) = st {
                let count = s.count() as i64 + if name == "grow" { n } else { -n };
                let mut s = s;
                let next = (count > 0 && s.set_count(count as u32).is_ok()).then_some(s);
                put(host, r, next);
            }
            ZERO
        }
        "is_of" | "is_in" => holder_call(&*host, &id, name, args),
        "is_food" => Val::bool(st.is_some_and(|s| component(&*host, &s, "minecraft:food").is_some())),
        // ItemStack.hasFoil: the glint override, else enchanted.
        "is_enchanted" => Val::bool(st.is_some_and(|s| match component(&*host, &s, "minecraft:enchantment_glint_override") {
            Some(Tag::Byte(b)) => b != 0,
            _ => matches!(component(&*host, &s, "minecraft:enchantments"), Some(Tag::Compound(c)) if !enchantments(c.clone()).is_empty()),
        })),
        "has_enchantment" => {
            let want = super::res(&args.first().map(Val::string).unwrap_or_default());
            let min = args.get(1).map_or(1, |v| v.num() as i32);
            let level = match st.and_then(|s| s.get(&Nbt("minecraft:enchantments"))) {
                Some(Tag::Compound(c)) => enchantments(c).into_iter().find(|(k, _)| *k == want).map_or(0, |e| e.1),
                _ => 0,
            };
            Val::bool(level >= min)
        }
        _ => ZERO,
    }
}

/// ItemEnchantments as (id, level): the 26.x map, or the older `levels` compound.
fn enchantments(c: mod_api::Compound) -> Vec<(String, i32)> {
    let c = match c.get(&"levels".into()) {
        Some(Tag::Compound(l)) => l.clone(),
        _ => c,
    };
    c.iter().filter_map(|(k, v)| Some((k.to_string_lossy().to_string(), match v { Tag::Int(v) => *v, Tag::Short(v) => *v as i32, Tag::Byte(v) => *v as i32, _ => return None }))).filter(|e| e.1 > 0).collect()
}

/// Holder.asMoLangValue(Registries.ITEM): is_of (an id) and is_in (a tag); it stringifies to the id.
pub fn holder_call(host: &dyn Host, id: &str, name: &str, args: &[Val]) -> Val {
    let arg = args.first().map(Val::string).unwrap_or_default();
    match name {
        "is_of" => Val::bool(id == super::res(&arg)),
        "is_in" => Val::bool(in_tag(host, id, &arg)),
        _ => ZERO,
    }
}
