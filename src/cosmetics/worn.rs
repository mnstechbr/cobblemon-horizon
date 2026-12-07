//! HeldItemRenderer: a Pokémon's shown item (PokemonServerDelegate.updateShownItem: its held item, none when tagged
//! cobblemon:held/visibility/hidden) drawn at its model's `item` locator, or `item_face` / `item_hat` for items
//! tagged held/visibility/face or hat when the model has that locator. Locators become empty child parts named
//! `internal_locator__<name>` (TexturedModel.createWithUvOverride), so they follow the bones' animation.
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{
    AttachmentCodec, AttachmentType, BlockEntityDrawContext, ClientHost, Compound, Holder, Identifier, ItemDisplayContext,
    ItemKey, ItemStack, ModelPart, PartPose, ServerHost, Tag,
};
use serde_json::Value;

pub(crate) const PREFIX: &str = "internal_locator__";
const HIDDEN: &str = "minecraft:barrier"; // data/cobblemon/tags/item/held/visibility/hidden.json

/// The shown item of each Pokémon entity, for its watchers.
static WORN: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "shown_item",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: false,
    sync: true,
};

// ---- model side: locators as empty parts -----------------------------------------------------------------------

/// The locators of a Bedrock bone (items, particles) as child parts, posed from the bone's pivot `piv` as render.rs poses bones.
/// A locator is `[x, y, z]` or `{"offset": [...], "rotation": [...]}`.
pub(crate) fn locator_parts(bone: &Value, piv: [f32; 3]) -> Vec<(String, ModelPart)> {
    let v3 = |v: &Value| {
        let a = |i: usize| v.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
        [a(0), a(1), a(2)]
    };
    let Some(locs) = bone["locators"].as_object() else { return vec![] };
    locs.iter()
        .map(|(name, l)| {
            let (o, r) = if l.is_array() { (v3(l), [0.0; 3]) } else { (v3(&l["offset"]), v3(&l["rotation"])) };
            let pose = PartPose::offset_and_rotation(
                o[0] - piv[0], piv[1] - o[1], o[2] - piv[2],
                r[0].to_radians(), r[1].to_radians(), r[2].to_radians(),
            );
            (format!("{PREFIX}{name}"), ModelPart::new(Vec::new(), Vec::new(), pose))
        })
        .collect()
}

/// The parts from `m` down to the locator part `name`, when the model has it.
fn locator_path<'a>(m: &'a ModelPart, name: &str) -> Option<Vec<&'a ModelPart>> {
    if let Some(l) = m.get_child(name) {
        return Some(vec![m, l]);
    }
    m.children().find_map(|(_, c)| {
        let mut rest = locator_path(c, name)?;
        rest.insert(0, m);
        Some(rest)
    })
}

/// ModelPart.translateAndRotate.
fn transform(draw: &mut dyn BlockEntityDrawContext, p: &ModelPart) {
    draw.translate([p.x / 16.0, p.y / 16.0, p.z / 16.0]);
    if p.z_rot != 0.0 {
        draw.rotate_about([0.0, 0.0, 1.0], p.z_rot.to_degrees(), [0.0; 3]);
    }
    if p.y_rot != 0.0 {
        draw.rotate_about([0.0, 1.0, 0.0], p.y_rot.to_degrees(), [0.0; 3]);
    }
    if p.x_rot != 0.0 {
        draw.rotate_about([1.0, 0.0, 0.0], p.x_rot.to_degrees(), [0.0; 3]);
    }
    if (p.x_scale, p.y_scale, p.z_scale) != (1.0, 1.0, 1.0) {
        draw.scale([p.x_scale, p.y_scale, p.z_scale]);
    }
}

// ---- server: what each entity shows ------------------------------------------------------------------------------

/// updateShownItem, from render::publish: the held item unless the Summary hid it, it is tagged hidden or a wild
/// alpha holds it.
pub fn publish(host: &mut dyn ServerHost, entity: u32, p: &crate::party::Pokemon, owned: bool) {
    let hidden = !p.held_item_visible || p.held_item == HIDDEN || (p.is_alpha && !owned);
    let shown = if hidden { "" } else { p.held_item.as_str() };
    let mut c = Compound::new();
    c.insert("h".into(), Tag::String(shown.into()));
    if let Err(e) = WORN.set(host, Holder::Entity(entity), c) {
        eprintln!("[cobblemon] shown item not saved: {e:?}");
    }
}

// ---- client ------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Wear {
    Item,
    Face,
    Hat,
}

#[derive(Default)]
struct Client {
    /// Entities drawn lately, and their shown item id.
    seen: HashMap<u32, (Instant, String)>,
    /// Item ids drawn: their key and visibility tag; None when unknown.
    keys: HashMap<String, Option<(ItemKey, Wear)>>,
    wanted: HashSet<String>,
}

static C: Mutex<Option<Client>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Client) -> R) -> R {
    f(C.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

/// Every client tick: the drawn entities' shown items, and the keys of new item ids.
pub fn client_tick(host: &mut dyn ClientHost) {
    let (ids, wanted) = with(|c| {
        c.seen.retain(|_, (t, _)| t.elapsed().as_secs() < 5);
        (c.seen.keys().copied().collect::<Vec<_>>(), std::mem::take(&mut c.wanted))
    });
    let mut shown = vec![];
    for id in ids {
        let c = WORN.get_existing(host.attachments(), Holder::Entity(id)).ok().flatten();
        let item = match c.as_ref().and_then(|c| c.get(&"h".into())) {
            Some(Tag::String(s)) => s.to_string_lossy().to_string(),
            _ => String::new(),
        };
        shown.push((id, item));
    }
    let mut keys = vec![];
    {
        let fits = crate::cooking::host_fits(&*host);
        for id in wanted {
            let key = Identifier::parse(&id).ok().and_then(|i| host.item_key(&i));
            let wear = if fits(&id, "#cobblemon:held/visibility/face") {
                Wear::Face
            } else if fits(&id, "#cobblemon:held/visibility/hat") {
                Wear::Hat
            } else {
                Wear::Item
            };
            keys.push((id, key.map(|k| (k, wear))));
        }
    }
    with(|c| {
        for (id, item) in shown {
            if let Some(s) = c.seen.get_mut(&id) {
                s.1 = item;
            }
        }
        c.keys.extend(keys);
    });
}

/// PokemonRenderer: the entity's shown item, under `draw` in model space (before `m`'s own transform).
pub fn draw_entity(draw: &mut dyn BlockEntityDrawContext, m: &ModelPart, entity: u32) {
    let item = with(|c| {
        let e = c.seen.entry(entity).or_insert_with(|| (Instant::now(), String::new()));
        e.0 = Instant::now();
        e.1.clone()
    });
    draw_item(draw, m, &item);
}

/// HeldItemRenderer.renderOnModel for item id `item` (nothing for "" or an item not yet known).
pub fn draw_item(draw: &mut dyn BlockEntityDrawContext, m: &ModelPart, item: &str) {
    if item.is_empty() || item == "minecraft:air" || item == HIDDEN {
        return;
    }
    let Some((key, wear)) = with(|c| match c.keys.get(item) {
        Some(k) => *k,
        None => {
            c.wanted.insert(item.to_string());
            None
        }
    }) else {
        return;
    };
    let target = |l: &str| locator_path(m, &format!("{PREFIX}{l}"));
    let (path, head) = match wear {
        Wear::Face => target("item_face").map(|p| (p, Some(Wear::Face))),
        Wear::Hat => target("item_hat").map(|p| (p, Some(Wear::Hat))),
        Wear::Item => None,
    }
    .or_else(|| target("item").map(|p| (p, None)))
    .unzip();
    let Some(path) = path else { return };
    draw.push();
    for p in path {
        transform(draw, p);
    }
    // LocatorAccess: undo the model flip.
    draw.rotate_about([0.0, 0.0, 1.0], 180.0, [0.0; 3]);
    // setOriginAndScale(x, y, z, scale): translate by x/16·scale, then scale.
    let origin = |draw: &mut dyn BlockEntityDrawContext, o: [f32; 3], s: f32| {
        draw.translate([o[0] * 0.0625 * s, o[1] * 0.0625 * s, o[2] * 0.0625 * s]);
        draw.scale([s; 3]);
    };
    // shortcut: a model's `<locator>_display_context` property (two posers set THIRD_PERSON_RIGHT_HAND) is not read;
    // those draw as FIXED. Read poser properties if those two look wrong.
    let ctx = match head.flatten() {
        Some(Wear::Face) => {
            origin(draw, [0.0, 1.0, 7.25 - 0.5], 0.62);
            ItemDisplayContext::Head
        }
        Some(Wear::Hat) => {
            origin(draw, [0.0, -7.25 + 0.5, 0.0], 0.62);
            ItemDisplayContext::Head
        }
        _ => {
            origin(draw, [0.0, 0.5, 0.0], 0.5);
            draw.rotate_about([1.0, 0.0, 0.0], 90.0, [0.0; 3]);
            ItemDisplayContext::Fixed
        }
    };
    draw.item(&ItemStack::of(key), ctx, None, 0);
    draw.pop();
}

#[cfg(test)]
mod tests {
    #[test]
    fn locators() {
        let bone: serde_json::Value = serde_json::from_str(
            r#"{"name": "locator_item", "pivot": [0, 4, 0.6], "locators": {"item": [0, 4, 0.6], "head": [1, 2, 3], "item_hat": {"offset": [0, 5, 0.6], "rotation": [-10, 0, 0]}}}"#,
        )
        .unwrap();
        let mut parts = super::locator_parts(&bone, [0.0, 4.0, 0.6]);
        parts.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["internal_locator__head", "internal_locator__item", "internal_locator__item_hat"]);
        assert_eq!(parts[2].1.y, -1.0);
    }
}
