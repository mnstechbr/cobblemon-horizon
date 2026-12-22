//! Cobblemon's cooking: seasonings and flavours (api/cooking), Cooking Pot recipes and their seasoning processors
//! (item/crafting), the spawn bait effects (api/fishing/SpawnBait*), and the cooked item data that Cobblemon keeps in
//! its own item components (flavour, food_colour, bait_effects, food, mob_effects, ingredient, ride_boosts).
//! pot.rs is the Cooking Pot on a campfire, snack.rs the Poké Snack and Poké Cake blocks, food.rs eating and
//! drinking the dishes. Seasonings, baits and aprijuice data come from tools/convert_cooking.py (data.rs); the pot
//! recipes are data recipes (data/cobblemon/recipe/campfire_pot, read from the recipe table at runtime).
pub mod data;
pub mod food;
pub mod pot;
pub mod snack;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mod_api::{Compound, Host, Identifier, ItemStack, Registrar, RegistryEntry, Tag};
use serde_json::{json, Value};

/// The Cooking Pot and the Poké Snack / Poké Cake blocks (lib.rs registers through this).
pub(crate) fn register(r: &mut dyn Registrar) {
    pot::register(r);
    snack::register(r);
}

/// Flavour, in its enum order.
pub const FLAVOURS: [&str; 6] = ["SPICY", "DRY", "SWEET", "BITTER", "SOUR", "MILD"];
/// RidingStat with its flavour (ACCELERATION spicy, SKILL dry, SPEED sweet, STAMINA sour, JUMP bitter).
pub const RIDING_STATS: [(&str, usize); 5] = [("ACCELERATION", 0), ("SKILL", 1), ("SPEED", 2), ("STAMINA", 4), ("JUMP", 3)];

/// SpawnBait.Effect.
#[derive(Clone, Debug, PartialEq)]
pub struct BaitEffect {
    pub kind: String,
    pub sub: Option<String>,
    pub chance: f64,
    pub value: f64,
}

/// SerializableMobEffectInstance.
#[derive(Clone, Debug, PartialEq)]
pub struct MobEffect {
    pub id: String,
    pub duration: i32,
    pub amplifier: i32,
    pub ambient: bool,
    pub visible: bool,
    pub icon: bool,
}

/// Seasoning: what an ingredient adds to a dish.
#[derive(Clone, Debug)]
pub struct Seasoning {
    /// An item id, or `#tag`.
    pub item: String,
    pub flavours: Option<[i32; 6]>,
    /// DyeColor's name.
    pub colour: String,
    pub food: Option<(i32, f32)>,
    pub effects: Vec<MobEffect>,
    /// Whether `mobEffects` is set at all (berries' is, empty).
    pub has_effects: bool,
    pub bait: Vec<BaitEffect>,
}

/// CookingPotRecipe (shaped) and CookingPotShapelessRecipe.
#[derive(Clone, Debug)]
pub struct Recipe {
    pub id: String,
    pub shaped: bool,
    pub w: usize,
    pub h: usize,
    /// Shaped: the w x h grid row by row (None is an empty cell); shapeless: the ingredient list. Each ingredient is
    /// its alternatives (item ids or `#tag`s).
    pub ingredients: Vec<Option<Vec<String>>>,
    pub result: String,
    pub count: u32,
    pub tag: String,
    pub processors: Vec<String>,
    /// The result item's own food (DataComponents.FOOD), which the food processor adds to.
    pub base_food: Option<(i32, f32)>,
    /// CookingPotBookCategory: foods, medicines, complex_dishes or misc.
    pub category: String,
}

pub struct Bait {
    pub id: String,
    pub item: String,
    pub effects: Vec<BaitEffect>,
}

pub struct Data {
    pub seasonings: Vec<Seasoning>,
    /// The cooking results' own food by item id.
    pub food: HashMap<String, (i32, f32)>,
    pub baits: Vec<Bait>,
    /// apricorn colour → riding stat → points.
    pub apricorn: Vec<(String, Vec<(String, i32)>)>,
    pub thresholds: Vec<(i32, i32)>,
    pub quality: Vec<(i32, String)>,
}

fn bait_effect(v: &Value) -> BaitEffect {
    BaitEffect {
        kind: v[0].as_str().unwrap_or_default().to_owned(),
        sub: v[1].as_str().map(str::to_owned),
        chance: v[2].as_f64().unwrap_or(0.0),
        value: v[3].as_f64().unwrap_or(0.0),
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn flavour_map(v: &Value) -> Option<[i32; 6]> {
    let o = v.as_object()?;
    let mut f = [0; 6];
    for (k, n) in o {
        if let Some(i) = FLAVOURS.iter().position(|x| x == k) {
            f[i] = n.as_i64().unwrap_or(0) as i32;
        }
    }
    Some(f)
}

pub fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let v: Value = serde_json::from_str(data::DATA).unwrap_or_default();
        let arr = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        let seasonings = arr("seasonings")
            .iter()
            .map(|s| Seasoning {
                item: s["item"].as_str().unwrap_or_default().to_owned(),
                flavours: flavour_map(&s["flavours"]),
                colour: s["colour"].as_str().unwrap_or("white").to_owned(),
                food: s["food"].as_array().map(|f| (f[0].as_i64().unwrap_or(0) as i32, f[1].as_f64().unwrap_or(0.0) as f32)),
                effects: s["effects"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|e| MobEffect {
                                id: e[0].as_str().unwrap_or_default().to_owned(),
                                duration: e[1].as_i64().unwrap_or(0) as i32,
                                amplifier: e[2].as_i64().unwrap_or(0) as i32,
                                ambient: e[3].as_bool().unwrap_or(false),
                                visible: e[4].as_bool().unwrap_or(true),
                                icon: e[5].as_bool().unwrap_or(true),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                has_effects: !s["effects"].is_null(),
                bait: s["bait"].as_array().map(|a| a.iter().map(bait_effect).collect()).unwrap_or_default(),
            })
            .collect();
        let food = v["food"]
            .as_object()
            .map(|o| o.iter().map(|(k, f)| (k.clone(), (f[0].as_i64().unwrap_or(0) as i32, f[1].as_f64().unwrap_or(0.0) as f32))).collect())
            .unwrap_or_default();
        let baits = arr("baits")
            .iter()
            .map(|b| Bait {
                id: b["id"].as_str().unwrap_or_default().to_owned(),
                item: b["item"].as_str().unwrap_or_default().to_owned(),
                effects: b["effects"].as_array().map(|a| a.iter().map(bait_effect).collect()).unwrap_or_default(),
            })
            .collect();
        let ap = &v["aprijuice"];
        let apricorn = ap["apricorn"]
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(c, m)| {
                        let stats = m.as_object().map(|m| m.iter().map(|(s, n)| (s.clone(), n.as_i64().unwrap_or(0) as i32)).collect());
                        (c.clone(), stats.unwrap_or_default())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let pairs = |k: &str| ap[k].as_array().cloned().unwrap_or_default();
        let thresholds = pairs("thresholds").iter().map(|p| (p[0].as_i64().unwrap_or(0) as i32, p[1].as_i64().unwrap_or(0) as i32)).collect();
        let quality = pairs("quality").iter().map(|p| (p[0].as_i64().unwrap_or(0) as i32, p[1].as_str().unwrap_or("LOW").to_owned())).collect();
        Data { seasonings, food, baits, apricorn, thresholds, quality }
    })
}

/// Item-or-tag tests. `fits(item, r)`: whether item id `item` is `r`, an item id or a `#tag`.
pub type Fits<'a> = &'a dyn Fn(&str, &str) -> bool;

/// The host's answer: an id compares, a tag asks the item registry's merged tags.
pub fn host_fits(host: &dyn Host) -> impl Fn(&str, &str) -> bool + '_ {
    move |item: &str, r: &str| match r.strip_prefix('#') {
        Some(tag) => {
            let (Ok(reg), Ok(id)) = (Identifier::parse("minecraft:item"), Identifier::parse(item)) else { return false };
            host.registry_entry_in_tag(&RegistryEntry::new(reg, id), tag).unwrap_or(false)
        }
        None => r == item,
    }
}

fn fits_any(fits: Fits, item: &str, alts: &[String]) -> bool {
    alts.iter().any(|a| fits(item, a))
}

/// Seasonings.getFromItemStack: the first seasoning the item fits.
pub fn seasoning(fits: Fits, item: &str) -> Option<&'static Seasoning> {
    if item.is_empty() {
        return None;
    }
    data().seasonings.iter().find(|s| fits(item, &s.item))
}

/// SpawnBaitEffects.getBaitIdentifiersFromItem.
pub fn bait_ids(fits: Fits, item: &str) -> Vec<String> {
    data().baits.iter().filter(|b| fits(item, &b.item)).map(|b| b.id.clone()).collect()
}

/// SpawnBaitEffects.getFromIdentifier: the bait registry's effects, or a `seasonings:<path>` seasoning's.
pub fn bait_effects_of(id: &str) -> Vec<BaitEffect> {
    if let Some(b) = data().baits.iter().find(|b| b.id == id) {
        return b.effects.clone();
    }
    if let Some(path) = id.strip_prefix("seasonings:") {
        if let Some(s) = data().seasonings.iter().find(|s| !s.item.starts_with('#') && s.item.split(':').nth(1) == Some(path)) {
            return s.bait.clone();
        }
    }
    vec![]
}

/// SpawnBaitEffects.getEffectsFromItemStack: the stack's bait_effects ids, then the item's own bait.
pub fn stack_bait_effects(fits: Fits, item: &str, cooked: Option<&Cooked>) -> Vec<BaitEffect> {
    let mut out: Vec<BaitEffect> = cooked.map(|c| c.bait.iter().flat_map(|id| bait_effects_of(id)).collect()).unwrap_or_default();
    out.extend(data().baits.iter().filter(|b| fits(item, &b.item)).flat_map(|b| b.effects.clone()));
    out
}

/// SpawnBaitUtils.mergeEffects: one effect per type and subcategory, chances summed up to 1, values summed and
/// rounded up.
pub fn merge_bait(effects: &[BaitEffect]) -> Vec<BaitEffect> {
    let mut out: Vec<BaitEffect> = vec![];
    for e in effects {
        match out.iter_mut().find(|o| o.kind == e.kind && o.sub == e.sub) {
            Some(o) => {
                o.chance += e.chance;
                o.value += e.value;
            }
            None => out.push(e.clone()),
        }
    }
    for o in &mut out {
        o.chance = o.chance.min(1.0);
        o.value = o.value.ceil();
    }
    out
}

pub const SHAPED: &str = "cobblemon:cooking_pot";
pub const SHAPELESS: &str = "cobblemon:cooking_pot_shapeless";

/// An ingredient: an item id, a `#tag` or a list of them, as its alternatives.
fn alternatives(v: &Value) -> Option<Vec<String>> {
    match v {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => Some(a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()),
        _ => None,
    }
}

/// CookingPotRecipe.Serializer / CookingPotShapelessRecipe.Serializer on a recipe file (as tools/convert_cooking.py
/// writes it); None for one that does not read.
pub fn parse_recipe(id: &str, v: &Value) -> Option<Recipe> {
    let result = v["result"]["id"].as_str()?.to_owned();
    let (shaped, w, h, ingredients) = match v["type"].as_str()? {
        SHAPED => {
            let rows: Vec<&str> = v["pattern"].as_array()?.iter().filter_map(Value::as_str).collect();
            // ShapedRecipePattern.shrink: drop empty outer rows and columns.
            let width = rows.iter().map(|r| r.len()).max()?;
            let cols: Vec<usize> = (0..width).filter(|&i| rows.iter().any(|r| r.as_bytes().get(i).is_some_and(|c| *c != b' '))).collect();
            let rows: Vec<&str> = rows.into_iter().filter(|r| !r.trim().is_empty()).collect();
            let (lo, hi) = (*cols.first()?, *cols.last()? + 1);
            let mut grid = vec![];
            for row in &rows {
                for i in lo..hi {
                    match row.as_bytes().get(i).copied().unwrap_or(b' ') {
                        b' ' => grid.push(None),
                        c => grid.push(Some(alternatives(&v["key"][(c as char).to_string()])?)),
                    }
                }
            }
            (true, hi - lo, rows.len(), grid)
        }
        SHAPELESS => (false, 0, 0, v["ingredients"].as_array()?.iter().map(|i| alternatives(i).map(Some)).collect::<Option<_>>()?),
        _ => return None,
    };
    Some(Recipe {
        id: id.to_owned(),
        shaped,
        w,
        h,
        ingredients,
        base_food: data().food.get(&result).copied(),
        result,
        count: v["result"]["count"].as_u64().unwrap_or(1) as u32,
        tag: v["seasoningTag"].as_str().unwrap_or("cobblemon:empty").to_owned(),
        processors: strings(&v["seasoningProcessors"]),
        category: v["category"].as_str().unwrap_or("misc").to_owned(),
    })
}

/// The host's recipe JSON in this crate's serde_json (the SDK links its own copy).
pub fn own_json(v: &mod_api::serde_json::Value) -> Value {
    serde_json::from_str(&v.to_string()).unwrap_or_default()
}

type Table = (Arc<[mod_api::Recipe]>, Arc<Vec<Recipe>>);

/// The pot recipes in force (both serializers), parsed once per recipe table: the cache keeps the
/// host's table it was read from and reparses when the host hands out a new one (a /reload).
pub fn recipes(host: &dyn Host) -> Arc<Vec<Recipe>> {
    static CACHE: Mutex<Option<Table>> = Mutex::new(None);
    let table = host.recipes_of_type(SHAPED);
    let mut cache = CACHE.lock().unwrap();
    if let Some((t, out)) = &*cache {
        if Arc::ptr_eq(t, &table) {
            return out.clone();
        }
    }
    let out: Arc<Vec<Recipe>> = Arc::new(table.iter().filter_map(|r| parse_recipe(&r.id, &own_json(&r.json))).collect());
    *cache = Some((table, out.clone()));
    out
}

/// The 3x3 grid's cells (item ids, "" for empty), matched against the shaped recipes, then the shapeless ones
/// (fetchRecipe(COOKING_POT_COOKING) orElse fetchRecipe(COOKING_POT_SHAPELESS)).
pub fn find_recipe<'a>(fits: Fits, recipes: &'a [Recipe], grid: &[String; 9]) -> Option<&'a Recipe> {
    recipes.iter().filter(|r| r.shaped).find(|r| shaped_matches(fits, r, grid)).or_else(|| recipes.iter().filter(|r| !r.shaped).find(|r| shapeless_matches(fits, r, grid)))
}

/// ShapedRecipePattern.matches on a 3x3 input: the pattern at any offset, as it is or mirrored, every other cell
/// empty.
fn shaped_matches(fits: Fits, r: &Recipe, grid: &[String; 9]) -> bool {
    if r.w == 0 || r.h == 0 || r.w > 3 || r.h > 3 {
        return false;
    }
    for ox in 0..=3 - r.w {
        for oy in 0..=3 - r.h {
            for mirror in [false, true] {
                let ok = (0..9).all(|i| {
                    let (x, y) = (i % 3, i / 3);
                    let item = grid[i].as_str();
                    let inside = x >= ox && x < ox + r.w && y >= oy && y < oy + r.h;
                    if !inside {
                        return item.is_empty();
                    }
                    let (px, py) = (x - ox, y - oy);
                    let px = if mirror { r.w - 1 - px } else { px };
                    match &r.ingredients[py * r.w + px] {
                        None => item.is_empty(),
                        Some(alts) => !item.is_empty() && fits_any(fits, item, alts),
                    }
                });
                if ok {
                    return true;
                }
            }
        }
    }
    false
}

/// CookingPotShapelessRecipe.matches: each filled cell takes the first ingredient left that it fits; all used.
fn shapeless_matches(fits: Fits, r: &Recipe, grid: &[String; 9]) -> bool {
    let mut left: Vec<&Vec<String>> = r.ingredients.iter().flatten().collect();
    for item in grid.iter().filter(|i| !i.is_empty()) {
        match left.iter().position(|alts| fits_any(fits, item, alts)) {
            Some(i) => {
                left.remove(i);
            }
            None => return false,
        }
    }
    left.is_empty()
}

/// The data Cobblemon keeps in its cooking item components, on one stack.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cooked {
    /// FlavourComponent.
    pub flavours: Option<[i32; 6]>,
    /// FoodColourComponent: dye names.
    pub colours: Vec<String>,
    /// BaitEffectsComponent: bait ids.
    pub bait: Vec<String>,
    /// FoodComponent: hunger and saturation.
    pub food: Option<(i32, f32)>,
    /// MobEffectsComponent.
    pub effects: Vec<MobEffect>,
    /// IngredientComponent: item ids.
    pub ingredients: Vec<String>,
    /// RideBoostsComponent: riding stat → points.
    pub ride: Vec<(String, i32)>,
}

const KEY: &str = "cobblemon_cooking";
pub(crate) const CRAFTED: &str = "cobblemon:crafted";

pub(crate) fn crafted(patch: &Compound) -> bool {
    match patch.get(&CRAFTED.into()) {
        Some(Tag::Byte(mark)) => *mark != 0,
        Some(_) => false,
        None => {
            // Old stacks had no marker. Only a pot result with flavour was marked in Java.
            if patch.contains_key(&"cobblemon:flavour".into()) { return false; }
            matches!(patch.get(&"minecraft:custom_data".into()), Some(Tag::Compound(old)) if old.contains_key(&KEY.into()))
                && Cooked::read_patch(patch).is_some_and(|c| c.flavours.is_some())
        }
    }
}

impl Cooked {
    pub fn is_empty(&self) -> bool {
        *self == Cooked::default()
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({});
        if let Some(f) = self.flavours {
            v["flavours"] = json!(f);
        }
        if !self.colours.is_empty() {
            v["colours"] = json!(self.colours);
        }
        if !self.bait.is_empty() {
            v["bait"] = json!(self.bait);
        }
        if let Some((h, s)) = self.food {
            v["food"] = json!([h, s]);
        }
        if !self.effects.is_empty() {
            v["effects"] = self.effects.iter().map(|e| json!([e.id, e.duration, e.amplifier, e.ambient, e.visible, e.icon])).collect();
        }
        if !self.ingredients.is_empty() {
            v["ingredients"] = json!(self.ingredients);
        }
        if !self.ride.is_empty() {
            v["ride"] = self.ride.iter().map(|(s, n)| json!([s, n])).collect();
        }
        v
    }

    pub fn from_json(v: &Value) -> Cooked {
        Cooked {
            flavours: v["flavours"].as_array().filter(|a| a.len() == 6).map(|a| std::array::from_fn(|i| a[i].as_i64().unwrap_or(0) as i32)),
            colours: strings(&v["colours"]),
            bait: strings(&v["bait"]),
            food: v["food"].as_array().map(|f| (f[0].as_i64().unwrap_or(0) as i32, f[1].as_f64().unwrap_or(0.0) as f32)),
            effects: v["effects"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|e| MobEffect {
                            id: e[0].as_str().unwrap_or_default().to_owned(),
                            duration: e[1].as_i64().unwrap_or(0) as i32,
                            amplifier: e[2].as_i64().unwrap_or(0) as i32,
                            ambient: e[3].as_bool().unwrap_or(false),
                            visible: e[4].as_bool().unwrap_or(true),
                            icon: e[5].as_bool().unwrap_or(true),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ingredients: strings(&v["ingredients"]),
            ride: v["ride"]
                .as_array()
                .map(|a| a.iter().map(|p| (p[0].as_str().unwrap_or_default().to_owned(), p[1].as_i64().unwrap_or(0) as i32)).collect())
                .unwrap_or_default(),
        }
    }

    pub fn of(stack: &ItemStack) -> Option<Cooked> {
        Self::read_patch(stack.components()?.as_nbt())
    }

    fn read_patch(nbt: &Compound) -> Option<Cooked> {
        if COMPONENTS.iter().any(|key| nbt.contains_key(&(*key).into())) {
            return Some(read_cooking_components(nbt));
        }
        // Preserve stacks saved by the earlier port.
        let Some(Tag::Compound(custom)) = nbt.get(&"minecraft:custom_data".into()) else { return None };
        let Some(Tag::String(s)) = custom.get(&KEY.into()) else { return None };
        let v: Value = serde_json::from_str(&s.to_string_lossy()).ok()?;
        Some(Cooked::from_json(&v))
    }

    /// Writes this data on `stack` (nothing for empty data), with the name it gives the item (`cooked_name`).
    pub fn put(&self, stack: &mut ItemStack, result: &str) {
        let name = cooked_name(result, self);
        if self.is_empty() && name.is_none() {
            return;
        }
        let mut patch = cooking_components(self);
        if let Some(n) = name {
            patch.insert("minecraft:item_name".into(), text_tag(&n));
        }
        if let Err(e) = stack.apply_components(&patch) {
            eprintln!("[cobblemon] cooking data not written: {e:?}");
        }
    }
}

// CobblemonItemComponents codecs, independent of the JSON used for internal saves.
pub(crate) const COMPONENTS: [&str; 7] = [
    "cobblemon:flavour", "cobblemon:food_colour", "cobblemon:bait_effects",
    "cobblemon:ingredient", "cobblemon:food", "cobblemon:ride_boosts", "cobblemon:mob_effects",
];

fn field(name: &str, tag: Tag) -> Tag {
    let mut c = Compound::new();
    c.insert(name.into(), tag);
    Tag::Compound(c)
}

fn cooking_components(c: &Cooked) -> Compound {
    let [flavour, colour, bait, ingredient, food, ride, effects] = COMPONENTS;
    let mut patch = Compound::new();
    if let Some(values) = c.flavours {
        let mut map = Compound::new();
        for (key, value) in FLAVOURS.into_iter().zip(values) {
            map.insert(key.into(), Tag::Int(value));
        }
        patch.insert(flavour.into(), field("flavours", Tag::Compound(map)));
    }
    for (key, values) in [(colour, &c.colours), (bait, &c.bait), (ingredient, &c.ingredients)] {
        if !values.is_empty() {
            patch.insert(key.into(), Tag::List(values.iter().map(|v| Tag::String(v.as_str().into())).collect()));
        }
    }
    if let Some((h, s)) = c.food {
        let mut value = Compound::new();
        value.insert("hunger".into(), Tag::Int(h));
        value.insert("saturation".into(), Tag::Float(s.to_bits()));
        patch.insert(food.into(), Tag::Compound(value));
    }
    if !c.ride.is_empty() {
        let mut boosts = Compound::new();
        for (key, value) in &c.ride {
            boosts.insert(key.as_str().into(), Tag::Int(*value));
        }
        patch.insert(ride.into(), field("boosts", Tag::Compound(boosts)));
    }
    if !c.effects.is_empty() {
        let values = c.effects.iter().map(|e| {
            let mut value = Compound::new();
            value.insert("id".into(), Tag::String(e.id.as_str().into()));
            value.insert("duration".into(), Tag::Int(e.duration));
            value.insert("amplifier".into(), Tag::Int(e.amplifier));
            value.insert("ambient".into(), Tag::Byte(e.ambient as i8));
            value.insert("show_particles".into(), Tag::Byte(e.visible as i8));
            value.insert("show_icon".into(), Tag::Byte(e.icon as i8));
            Tag::Compound(value)
        }).collect();
        patch.insert(effects.into(), field("mob_effects", Tag::List(values)));
    }
    patch
}

fn read_cooking_components(patch: &Compound) -> Cooked {
    fn object<'a>(c: &'a Compound, key: &str) -> Option<&'a Compound> {
        match c.get(&key.into()) { Some(Tag::Compound(v)) => Some(v), _ => None }
    }
    fn number(c: &Compound, key: &str) -> Option<i32> {
        match c.get(&key.into()) { Some(Tag::Int(n)) => Some(*n), Some(Tag::Byte(n)) => Some(*n as i32), _ => None }
    }
    let [flavour, colour, bait, ingredient, food, ride, effects] = COMPONENTS;
    let mut c = Cooked::default();
    if let Some(map) = object(patch, flavour).and_then(|v| object(v, "flavours")) {
        c.flavours = Some(FLAVOURS.map(|key| number(map, key).unwrap_or(0)));
    }
    for (key, values) in [(colour, &mut c.colours), (bait, &mut c.bait), (ingredient, &mut c.ingredients)] {
        if let Some(Tag::List(list)) = patch.get(&key.into()) {
            for t in list.iter() {
                if let Tag::String(v) = t { values.push(v.to_string_lossy().to_string()); }
            }
        }
    }
    if let Some(value) = object(patch, food) {
        if let (Some(h), Some(Tag::Float(s))) = (number(value, "hunger"), value.get(&"saturation".into())) {
            c.food = Some((h, f32::from_bits(*s)));
        }
    }
    if let Some(map) = object(patch, ride).and_then(|v| object(v, "boosts")) {
        for (key, _) in RIDING_STATS {
            if let Some(value) = number(map, key) {
                c.ride.push((key.to_owned(), value));
            }
        }
    }
    if let Some(Tag::List(list)) = object(patch, effects).and_then(|v| v.get(&"mob_effects".into())) {
        for tag in list.iter() {
            let Tag::Compound(v) = tag else { continue };
            let Some(Tag::String(id)) = v.get(&"id".into()) else { continue };
            let visible = number(v, "show_particles").unwrap_or(1) != 0;
            c.effects.push(MobEffect {
                id: id.to_string_lossy().to_string(),
                duration: number(v, "duration").unwrap_or(0),
                amplifier: number(v, "amplifier").unwrap_or(0),
                ambient: number(v, "ambient").unwrap_or(0) != 0,
                visible,
                icon: number(v, "show_icon").map_or(visible, |v| v != 0),
            });
        }
    }
    c
}

#[test]
fn cooking_native_components_and_legacy_json() {
    let c = Cooked {
        flavours: Some([1, 0, 3, 4, 0, 2]),
        colours: vec!["red".into(), "green".into()],
        ingredients: vec!["minecraft:apple".into()],
        bait: vec!["cobblemon:oran_berry".into()],
        food: Some((3, 0.25)),
        ride: vec![("SKILL".into(), 2), ("JUMP".into(), -1)],
        effects: vec![MobEffect { id: "minecraft:speed".into(), duration: 200, amplifier: 1, ambient: true, visible: false, icon: true }],
    };
    let patch = cooking_components(&c);
    assert_eq!(patch.len(), COMPONENTS.len());
    assert_eq!(Cooked::read_patch(&patch), Some(c.clone()));
    let mut old = Compound::new();
    old.insert("minecraft:custom_data".into(), field(KEY, Tag::String(c.to_json().to_string().as_str().into())));
    assert!(crafted(&old));
    assert!(!crafted(&patch));
    old.insert(CRAFTED.into(), Tag::Byte(0));
    assert!(!crafted(&old));
    old.insert(CRAFTED.into(), Tag::Byte(1));
    assert!(crafted(&old));
    assert_eq!(Cooked::read_patch(&old), Some(c));
    assert!(Cooked::read_patch(&Compound::new()).is_none());
}

/// CookingPotRecipeBase.applySeasoning: each of the recipe's processors in order, over the seasonings that fit the
/// recipe's seasoning tag.
pub fn apply_seasoning(fits: Fits, recipe: &Recipe, seasonings: &[String]) -> Cooked {
    let mut c = Cooked::default();
    let found: Vec<(&str, Option<&Seasoning>)> = seasonings.iter().map(|s| (s.as_str(), seasoning(fits, s))).collect();
    for p in &recipe.processors {
        match p.as_str() {
            // IngredientSeasoningProcessor: the seasonings' item ids, when any.
            "ingredient" => c.ingredients = found.iter().filter(|(_, s)| s.is_some()).map(|(i, _)| (*i).to_owned()).collect(),
            // BaitSeasoningProcessor: the bait ids of each seasoning, then a `seasonings:<path>` for a seasoning's own
            // bait effects.
            "spawn_bait" => {
                c.bait = vec![];
                for (item, s) in &found {
                    c.bait.extend(bait_ids(fits, item));
                    if s.is_some_and(|s| !s.bait.is_empty()) {
                        c.bait.push(format!("seasonings:{}", item.split(':').nth(1).unwrap_or(item)));
                    }
                }
            }
            // FlavourSeasoningProcessor (the Poké Puff branch is off in 1.8.4).
            "flavour" => {
                let mut f = [0; 6];
                for s in found.iter().filter_map(|(_, s)| *s) {
                    for (i, v) in s.flavours.unwrap_or_default().iter().enumerate() {
                        f[i] += v;
                    }
                }
                c.flavours = Some(f);
            }
            "food_colour" => c.colours = found.iter().filter_map(|(_, s)| s.map(|s| s.colour.clone())).collect(),
            "food" => {
                let parts: Vec<(i32, f32)> = found.iter().filter_map(|(_, s)| s.and_then(|s| s.food)).collect();
                let (h, s) = recipe.base_food.unwrap_or((0, 0.0));
                c.food = Some(if parts.is_empty() { (h, s) } else { merge_food(&parts, h, s) });
            }
            "mob_effects" => {
                let all: Vec<MobEffect> = found.iter().filter_map(|(_, s)| *s).flat_map(|s| s.effects.clone()).collect();
                c.effects = merge_effects(&all);
            }
            "ride_boosts" => c.ride = ride_boosts(&recipe.result, &found),
            _ => {}
        }
    }
    c
}

/// FoodUtils.merge.
pub fn merge_food(parts: &[(i32, f32)], extra_hunger: i32, extra_saturation: f32) -> (i32, f32) {
    if parts.is_empty() {
        return (0, 0.0);
    }
    let hunger = parts.iter().map(|p| p.0 as f64).sum::<f64>() + extra_hunger as f64;
    let sat = parts.iter().map(|p| p.1 as f64).sum::<f64>() + extra_saturation as f64;
    let m = match parts.len() {
        1 => 1.0,
        2 => 0.8,
        3 => 0.6,
        _ => 0.4,
    };
    ((hunger * m).ceil() as i32, ((sat * m * 100.0).round() / 100.0) as f32)
}

/// MobEffectUtils.mergeEffects: per effect, the highest amplifier and the durations added at 100/75/50/25%.
pub fn merge_effects(effects: &[MobEffect]) -> Vec<MobEffect> {
    let mut ids: Vec<&str> = vec![];
    for e in effects {
        if !ids.contains(&e.id.as_str()) {
            ids.push(&e.id);
        }
    }
    ids.into_iter()
        .map(|id| {
            let group: Vec<&MobEffect> = effects.iter().filter(|e| e.id == id).collect();
            let mut durations: Vec<i32> = group.iter().map(|e| e.duration).collect();
            durations.sort_unstable_by(|a, b| b.cmp(a));
            let total: f64 = durations.iter().enumerate().map(|(i, d)| *d as f64 * [1.0, 0.75, 0.5, 0.25][i.min(3)]).sum();
            MobEffect {
                duration: total.ceil() as i32,
                amplifier: group.iter().map(|e| e.amplifier).max().unwrap_or(0),
                ..group[0].clone()
            }
        })
        .collect()
}

/// RideBoostsSeasoningProcessor, for an aprijuice result: flavour totals through the thresholds, plus the
/// apricorn's own stat effects, zeros left out.
fn ride_boosts(result: &str, found: &[(&str, Option<&Seasoning>)]) -> Vec<(String, i32)> {
    let Some(colour) = result.strip_prefix("cobblemon:aprijuice_") else { return vec![] };
    let mut f = [0; 6];
    for s in found.iter().filter_map(|(_, s)| *s) {
        for (i, v) in s.flavours.unwrap_or_default().iter().enumerate() {
            f[i] += v;
        }
    }
    let d = data();
    let apricorn = d.apricorn.iter().find(|(c, _)| c.eq_ignore_ascii_case(colour)).map(|(_, m)| m.as_slice()).unwrap_or_default();
    let mut out = vec![];
    for (stat, fl) in RIDING_STATS {
        let from_flavour = d.thresholds.iter().filter(|(k, _)| f[fl] >= *k).map(|(_, v)| *v).max().unwrap_or(0);
        let from_apricorn = apricorn.iter().find(|(s, _)| s == stat).map(|(_, n)| *n).unwrap_or(0);
        let total = from_flavour + from_apricorn;
        if total != 0 {
            out.push((stat.to_owned(), total));
        }
    }
    out
}

/// RideBoostsComponent.getQuality: LOW, MEDIUM or HIGH.
pub fn quality(ride: &[(String, i32)]) -> &'static str {
    let total: i32 = ride.iter().map(|(_, n)| n).sum();
    data().quality.iter().filter(|(k, _)| total >= *k).last().map(|(_, q)| q.as_str()).unwrap_or("LOW")
}

/// The item name a cooked result shows (an item's getName override), as an `item_name` text: AprijuiceItem's
/// "<quality> <colour> Aprijuice" and PonigiriItem's "Jelly Donut" when sweet berries went in. None to keep the
/// item's own name.
pub fn cooked_name(result: &str, c: &Cooked) -> Option<Value> {
    if let Some(colour) = result.strip_prefix("cobblemon:aprijuice_") {
        let prefix = match (c.ride.is_empty(), quality(&c.ride)) {
            (false, "HIGH") => "delicious",
            (false, "MEDIUM") => "tasty",
            _ => "plain",
        };
        return Some(json!({"translate": "item.cobblemon.aprijuice.quality_format", "with": [
            {"translate": format!("item.cobblemon.aprijuice.prefix.{prefix}")},
            {"translate": format!("item.cobblemon.aprijuice_{colour}")},
        ]}));
    }
    (result == "cobblemon:ponigiri" && c.ingredients.iter().any(|i| i == "minecraft:sweet_berries"))
        .then(|| json!({"translate": "item.cobblemon.jelly_doughnut"}))
}

/// A JSON text as the NBT a text component is stored as.
pub fn text_tag(v: &Value) -> Tag {
    match v {
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Array(a) => Tag::List(a.iter().map(text_tag).collect()),
        Value::Object(o) => {
            let mut c = Compound::new();
            for (k, v) in o {
                c.insert(k.as_str().into(), text_tag(v));
            }
            Tag::Compound(c)
        }
        other => Tag::String(other.to_string().as_str().into()),
    }
}

/// FoodColourComponent.getColoursAsARGB's colour for a dye.
pub fn dye_argb(dye: &str) -> u32 {
    let (r, g, b) = match dye {
        "orange" => (255, 195, 175),
        "magenta" => (175, 140, 255),
        "light_blue" => (120, 195, 235),
        "yellow" => (255, 225, 175),
        "pink" => (225, 160, 255),
        "lime" => (205, 255, 175),
        "gray" => (71, 79, 82),
        "light_gray" => (157, 157, 151),
        "cyan" => (135, 235, 215),
        "purple" => (145, 145, 255),
        "blue" => (120, 165, 255),
        "brown" => (131, 84, 50),
        "green" => (175, 255, 180),
        "red" => (255, 175, 215),
        "black" => (0, 0, 0),
        _ => (255, 255, 255),
    };
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// FlavourColourHelper.getColourMixFromColors: the first colour at 70%, the rest sharing 30%.
pub fn mix(colors: &[u32]) -> Option<u32> {
    match colors {
        [] => None,
        [c] => Some(*c),
        _ => {
            let other = 0.3f32 / (colors.len() - 1) as f32;
            let mut sum = [0f32; 4];
            for (i, c) in colors.iter().enumerate() {
                let w = if i == 0 { 0.7 } else { other };
                for (k, s) in sum.iter_mut().enumerate() {
                    *s += ((c >> (24 - 8 * k)) & 0xFF) as f32 * w;
                }
            }
            Some(sum.iter().enumerate().fold(0u32, |acc, (k, s)| acc | ((*s as u32 & 0xFF) << (24 - 8 * k))))
        }
    }
}

/// FlavourColourHelper.getColourMixFromSeasonings: the dominant flavours' broth (or bubble) colours, mixed.
pub fn broth_colour(fits: Fits, seasonings: &[String], bubbles: bool) -> Option<u32> {
    const BROTH: [u32; 5] = [0xFEB37D, 0x8AE9FC, 0xFFBEED, 0x9EED8F, 0xFCF38A];
    const BUBBLE: [u32; 5] = [0xFFD9AD, 0xBCF8FE, 0xFEE3F9, 0xC8F7BC, 0xFDFAB8];
    let mut total = [0i32; 6];
    let mut any = false;
    for s in seasonings {
        let Some(f) = seasoning(fits, s).and_then(|s| s.flavours) else { continue };
        any = true;
        for i in 0..6 {
            total[i] += f[i];
        }
    }
    if !any {
        return None;
    }
    let max = *total.iter().max()?;
    let colours: Vec<u32> = (0..5).filter(|&i| total[i] == max).map(|i| 0xFF00_0000 | if bubbles { BUBBLE[i] } else { BROTH[i] }).collect();
    mix(&colours)
}

/// Whether a recipe's seasoning processors consume this seasoning (SeasoningProcessor.consumesItem, any of them).
pub fn consumes(fits: Fits, recipe: &Recipe, item: &str) -> bool {
    let Some(s) = seasoning(fits, item) else { return false };
    recipe.processors.iter().any(|p| match p.as_str() {
        "spawn_bait" => !s.bait.is_empty() || !bait_ids(fits, item).is_empty(),
        "flavour" | "ride_boosts" => s.flavours.is_some_and(|f| f != [0; 6]),
        "food" => s.food.is_some(),
        // MobEffectSeasoningProcessor checks mobEffects != null: a berry's empty list counts, a file without the
        // field does not.
        "mob_effects" => s.has_effects,
        _ => true, // ingredient, food_colour: any seasoning
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(item: &str, r: &str) -> bool {
        match r {
            "#c:drinks/milk" => item == "minecraft:milk_bucket",
            "#c:mushrooms" => item == "minecraft:red_mushroom" || item == "minecraft:brown_mushroom",
            "#cobblemon:recipe_filters/bait_seasoning" | "#cobblemon:berries" => item.ends_with("_berry"),
            _ => r == item,
        }
    }

    fn grid(cells: [&str; 9]) -> [String; 9] {
        cells.map(str::to_owned)
    }

    /// The recipe files the mod ships, parsed as the runtime does.
    fn all() -> Vec<Recipe> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/data/cobblemon/recipe/campfire_pot");
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        files
            .iter()
            .map(|f| {
                let id = format!("cobblemon:campfire_pot/{}", f.file_stem().unwrap().to_str().unwrap());
                parse_recipe(&id, &serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap()).expect("parses")
            })
            .collect()
    }

    fn get(id: &str) -> Recipe {
        all().into_iter().find(|r| r.id == format!("cobblemon:campfire_pot/{id}")).unwrap()
    }

    #[test]
    fn data_loads() {
        let d = data();
        let r = all();
        assert_eq!((r.len(), r.iter().filter(|r| r.shaped).count()), (117, 27));
        let snack = get("poke_snack");
        assert!(snack.shaped && snack.w == 3 && snack.h == 3, "{snack:?}");
        assert_eq!(snack.ingredients[0], Some(vec!["#c:drinks/milk".to_owned()]));
        assert_eq!(snack.processors, ["food_colour", "ingredient", "spawn_bait"]);
        assert_eq!((snack.category.as_str(), get("ponigiri").base_food), ("complex_dishes", Some((2, 2.2))));
        assert!(d.seasonings.len() > 100 && d.baits.len() > 70);
    }

    #[test]
    fn shaped_and_shapeless() {
        let m = "minecraft:milk_bucket";
        let snack = grid([m, m, m, "minecraft:honey_bottle", "cobblemon:vivichoke", "minecraft:honey_bottle", "cobblemon:hearty_grains", "cobblemon:hearty_grains", "cobblemon:hearty_grains"]);
        let all = all();
        assert_eq!(find_recipe(&fits, &all, &snack).map(|r| r.id.as_str()), Some("cobblemon:campfire_pot/poke_snack"));
        let bait = grid(["", "minecraft:wheat", "", "minecraft:red_mushroom", "", "", "", "", "minecraft:honey_bottle"]);
        let r = find_recipe(&fits, &all, &bait).expect("poke bait");
        assert_eq!((r.id.as_str(), r.count), ("cobblemon:campfire_pot/poke_bait", 4));
        let wrong = grid(["minecraft:wheat", "minecraft:wheat", "", "", "", "", "", "", ""]);
        assert!(find_recipe(&fits, &all, &wrong).is_none());
    }

    #[test]
    fn seasoning_processors() {
        let snack = get("poke_snack");
        let c = apply_seasoning(&fits, &snack, &["cobblemon:oran_berry".into()]);
        assert_eq!(c.colours, vec!["light_blue".to_owned()]);
        assert_eq!(c.ingredients, vec!["cobblemon:oran_berry".to_owned()]);
        assert_eq!(c.bait, vec!["cobblemon:berries/oran_berry".to_owned()]);
        let effects = stack_bait_effects(&fits, "cobblemon:poke_snack", Some(&c));
        assert_eq!(effects[0].kind, "cobblemon:bite_time");
        let back = Cooked::from_json(&c.to_json());
        assert_eq!(back, c);
        let poni = get("ponigiri");
        let c = apply_seasoning(&fits, &poni, &["minecraft:beef".into(), "minecraft:sweet_berries".into()]);
        // beef (4, 6.4) and sweet berries (1, 0.2) over the ponigiri's own (2, 2.2), times 0.8 for two.
        assert_eq!(c.food, Some((6, 7.04)));
        assert_eq!(cooked_name("cobblemon:ponigiri", &c), Some(json!({"translate": "item.cobblemon.jelly_doughnut"})));
    }

    #[test]
    fn merges() {
        assert_eq!(merge_food(&[(4, 6.4), (2, 1.2)], 0, 0.0), (5, 6.08));
        let e = |d| MobEffect { id: "minecraft:speed".into(), duration: d, amplifier: 0, ambient: false, visible: true, icon: true };
        assert_eq!(merge_effects(&[e(100), e(200)])[0].duration, 275);
        let b = |c, v| BaitEffect { kind: "cobblemon:bite_time".into(), sub: None, chance: c, value: v };
        let m = merge_bait(&[b(0.7, 0.3), b(0.5, 0.4)]);
        assert_eq!((m.len(), m[0].chance, m[0].value), (1, 1.0, 1.0));
        assert_eq!(mix(&[0xFF000000, 0xFFFFFFFF]).map(|c| c & 0xFFFFFF), Some(0x4C4C4C));
    }

    #[test]
    fn aprijuice_boosts() {
        let juice = get("blue_aprijuice");
        let c = apply_seasoning(&fits, &juice, &[]);
        assert_eq!(c.ride, vec![("SKILL".to_owned(), 2), ("JUMP".to_owned(), -1)]);
        assert_eq!(quality(&c.ride), "LOW");
        let name = cooked_name("cobblemon:aprijuice_blue", &c).unwrap();
        assert_eq!(name["with"][0]["translate"], "item.cobblemon.aprijuice.prefix.plain");
    }
}
