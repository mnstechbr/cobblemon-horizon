//! The Cooking Pot: a campfire pot set on a lit campfire (CampfirePotItem.useOn) turns it into Cobblemon's campfire
//! (block/campfirepot/CampfireBlock) whose block entity (CampfireBlockEntity) holds the result slot, the 3x3 grid and
//! three seasoning slots, and cooks the matching recipe while its lid is shut (CookingPotMenu, CookingPotScreen,
//! CampfireBlockEntityRenderer).
use mod_api::{
    BlockEntityPart, BlockEntitySubmitEvent, BlockEntityTickEvent, BlockEntityTicksEvent, BlockEntityUpdateTagEvent,
    BlockPart, BlockUpdateFlags, ClientHost, Compound, DrawContext, Flow, Host, Identifier, InteractionResult,
    ItemDisplayContext, ItemKey, ItemPart, ItemStack, LevelRef, LevelWriteHost, MenuButtonEvent, MenuQuickMoveEvent, ModContainer,
    NeighborChangedEvent, PreRemoveSideEffectsEvent, Registrar, Screen, ScreenClickEvent, ScreenDrawEvent,
    ServerHost, SoundSource, Tag, UseOnEvent, UseWithoutItemEvent,
};

use mod_api::{HostSide, Ingredient, PlacementInfo, RecipeBookCategoriesEvent, RecipeBookCategory, RecipeBookDisplay, RecipeBookDisplayEntry, RecipeBookLayout, RecipeBookTypeKey, RecipeSlotDisplay};
use serde_json::Value;
use std::sync::OnceLock;

use super::{apply_seasoning, consumes, find_recipe, host_fits, seasoning, SHAPED, SHAPELESS};

pub const CAMPFIRES: [&str; 2] = ["cobblemon:campfire", "cobblemon:soul_campfire"];
/// CampfirePotColor, in ordinal order (the menu's colour data slot).
pub const COLOURS: [&str; 7] = ["red", "blue", "green", "pink", "white", "yellow", "black"];
const SLOTS: usize = 13;
const RESULT: usize = 0;
const GRID: std::ops::Range<usize> = 1..10;
const SEASONINGS: std::ops::Range<usize> = 10..13;
const TOTAL: i32 = 200; // COOKING_TOTAL_TIME
const PER_TICK: i32 = 2; // COOKING_PROGRESS_PER_TICK
/// CampfireBlockEntity.BASE_BROTH_COLOR.
const BASE_BROTH: u32 = 0xFDFACF;
/// CampfireBlockEntity.BASE_BROTH_BUBBLE_COLOR (ARGB).
const BASE_BUBBLE: u32 = 0xFFFEFDE4;

/// Hooks::standalone_models: the pot models the renderer draws tinted (every colour, shut or open, with or without
/// broth), as `campfire_pot_<colour>[_open][_broth]`.
pub fn standalone_models(ev: &mut mod_api::StandaloneModelsEvent<'_>) {
    for c in COLOURS {
        for open in ["", "_open"] {
            for broth in ["", "_broth"] {
                ev.models.push(format!("cobblemon:block/campfire_pot_{c}{open}{broth}"));
            }
        }
    }
}
/// Menu data slots: progress, total time, lid open (0 shut), pot colour ordinal.
const DATA: usize = 4;
const BUTTON: [f32; 4] = [97.0, 56.0, 20.0, 20.0];

/// The pot items' keys by colour, for hooks whose host cannot look items up.
static POTS: OnceLock<Vec<(&'static str, ItemKey)>> = OnceLock::new();
/// Inventory slots a shift-click moved whole into a pot: (player, Inventory slot, the stack moved). The quick-move
/// hook cannot empty its `stack` (a count is never 0) and the game writes it back after the hook, so the slot is
/// cleared on the pot's next tick, if it still holds that stack.
static CLEAR: std::sync::Mutex<Vec<(u128, u32, ItemStack)>> = std::sync::Mutex::new(Vec::new());

fn pot_key(colour: &str) -> Option<ItemKey> {
    POTS.get()?.iter().find(|(c, _)| *c == colour).map(|(_, k)| *k)
}

// CampfireBlockEntity.canPlaceItemThroughFace: only seasonings arriving from above
// bypass the crafting grid. A full seasoning section must not spill into the grid.
fn hopper_input(slot: usize, side: Option<mod_api::Direction>, is_seasoning: impl FnOnce() -> bool) -> bool {
    if slot == RESULT || slot >= SLOTS { return false; }
    if side == Some(mod_api::Direction::Up) && is_seasoning() {
        SEASONINGS.contains(&slot)
    } else {
        GRID.contains(&slot)
    }
}

#[test]
fn hopper_routes_by_item_and_face() {
    use mod_api::Direction::{Down, North, Up};
    for i in 0..=SLOTS {
        assert_eq!(hopper_input(i, Some(Up), || true), (10..=12).contains(&i));
        assert_eq!(hopper_input(i, Some(Up), || false), (1..=9).contains(&i));
        for side in [None, Some(North), Some(Down)] {
            assert_eq!(hopper_input(i, side, || true), (1..=9).contains(&i));
        }
    }
}

pub(crate) fn register(r: &mut dyn Registrar) {
    let be = r.block_entity_type("cobblemon:campfire").blocks(&CAMPFIRES).build();
    if let Err(e) = r.block_entity_part(&be, PotEntity) {
        eprintln!("[cobblemon] campfire block entity: {e}");
    }
    // The sided ITEMS handler sees both the face and the actual item before transfer.
    // ModContainer retains the ordinary inventory and the menu's slot layout.
    crate::items::hopper::register(r, &be, crate::items::hopper::Rules {
        slots: SLOTS,
        max: 64,
        place: |host, at, _, slot, item| hopper_input(slot, at.side, || {
            seasoning(&host_fits(&*host), &item.item().id(&*host)).is_some()
        }),
        take: |slot, _| slot == RESULT,
    });
    for id in CAMPFIRES {
        let block = r.block_key(id);
        r.block_part(block, PotBlock);
        let all: Vec<usize> = (0..SLOTS).collect();
        r.block_container(&block, ModContainer {
            facing: None,
            slots: SLOTS,
            faces: std::array::from_fn(|_| all.clone()),
            inputs: GRID.collect(),
            outputs: vec![RESULT],
            menu: Some(MENU.to_owned()),
        });
    }
    let mut pots = vec![];
    for c in COLOURS {
        let item = r.item_key(&format!("cobblemon:campfire_pot_{c}"));
        r.item_part(item, PotItem);
        pots.push((c, item));
    }
    let _ = POTS.set(pots);
    register_book(r);
}

/// CookingPotMenu's layout on CookingPotScreen's 176x166 background, with the recipe book toggle where
/// CookingPotScreen puts it (leftPos + 5, topPos + 35).
fn screen(book: &RecipeBookTypeKey) -> Screen {
    let mut slots = vec![crate::blocks::screen_slot([128.0, 55.0])];
    for i in 0..3 {
        for j in 0..3 {
            slots.push(crate::blocks::screen_slot([33.0 + j as f32 * 18.0, 18.0 + i as f32 * 18.0]));
        }
    }
    for i in 0..3 {
        slots.push(crate::blocks::screen_slot([110.0 + i as f32 * 18.0, 18.0]));
    }
    Screen {
        width: 176.0,
        height: 166.0,
        slots,
        inventory_x: 8.0,
        inventory_y: 84.0,
        own_labels: true,
        own_background: true,
        recipe_book: Some(book.clone()),
        recipe_book_toggle: Some([5.0, 35.0]),
        ..Default::default()
    }
}

/// CobblemonRecipeTypes / CobblemonRecipeBookTypes.COOKING_POT and CookingPotMenu's book: the 3x3 grid fills from the
/// book, the result is slot 0.
fn register_book(r: &mut dyn Registrar) {
    // Both serializers feed the one recipe type the menu's book places from (Horizon binds a book to one type);
    // find_recipe still tries the shaped recipes before the shapeless ones, as fetchRecipe does with the two types.
    r.register_recipe_type(SHAPED);
    r.register_raw_recipe_serializer(SHAPED, SHAPED);
    r.register_raw_recipe_serializer(SHAPELESS, SHAPED);
    let book = match r.recipe_book_type(BOOK) {
        Ok(b) => b,
        Err(e) => return eprintln!("[cobblemon] cooking pot recipe book: {e}"),
    };
    let layout = RecipeBookLayout::Crafting { width: 3, height: 3, slots: (GRID.start as u16..GRID.end as u16).collect(), result: RESULT as u16 };
    if let Err(e) = r.menu_recipe_book(MENU, &book, SHAPED, layout, screen(&book)) {
        eprintln!("[cobblemon] cooking pot recipe book: {e}");
    }
    let _ = BOOK_KEY.set(book);
}

const BOOK: &str = "cobblemon:cooking_pot";
const MENU: &str = "cobblemon:cooking_pot_menu";
static BOOK_KEY: OnceLock<RecipeBookTypeKey> = OnceLock::new();
/// CobblemonRecipeCategories' tabs after the search one (CookingPotBookCategory â†’ icon), in book order.
const CATEGORIES: [(&str, &str); 4] = [
    ("foods", "cobblemon:leek_and_potato_stew"),
    ("medicines", "cobblemon:potion"),
    ("complex_dishes", "cobblemon:aprijuice_red"),
    ("misc", "cobblemon:health_candy"),
];

fn slot_display(alts: &[String]) -> RecipeSlotDisplay {
    let one = |a: &String| match a.strip_prefix('#') {
        Some(tag) => RecipeSlotDisplay::Tag(tag.to_owned()),
        None => RecipeSlotDisplay::Item(a.clone()),
    };
    match alts {
        [a] => one(a),
        _ => RecipeSlotDisplay::Composite(alts.iter().map(one).collect()),
    }
}

/// An ingredient's alternatives as one Ingredient (the union of their items).
fn placement_ingredient(host: &dyn Host, alts: &[String]) -> Option<Ingredient> {
    let mut out: Option<Ingredient> = None;
    for a in alts {
        let i = host.recipe_ingredient(&Value::String(a.clone()).to_string()).ok()??;
        match &mut out {
            None => out = Some(i),
            Some(o) => {
                for item in i.order {
                    if o.items.insert(item.clone()) {
                        o.order.push(item);
                    }
                }
            }
        }
    }
    out
}

/// Hooks::recipe_book_categories: the pot book's categories (ClientRecipeBookMixin sorts a
/// pot recipe into its CookingPotBookCategory), each recipe shown as vanilla shows a shaped or shapeless one, with
/// its grid cells for placement.
pub fn recipe_book_categories(mut host: HostSide<'_>, ev: &mut RecipeBookCategoriesEvent<'_>) {
    let Some(book) = BOOK_KEY.get() else { return };
    let host: &dyn Host = match &mut host {
        HostSide::Server(h) => &**h,
        HostSide::Client(h) => &**h,
    };
    let table = host.recipes_of_type(SHAPED);
    {
        for (cat, icon) in CATEGORIES {
            let mut displays = vec![];
            for raw in table.iter() {
                let json = super::own_json(&raw.json);
                let Some(r) = super::parse_recipe(&raw.id, &json) else { continue };
                if r.category != cat {
                    continue;
                }
                let result = host.recipe_result(&json["result"].to_string()).ok().flatten().map_or_else(|| RecipeSlotDisplay::Item(r.result.clone()), RecipeSlotDisplay::ItemStack);
                let cells: Option<Vec<Option<Ingredient>>> = r.ingredients.iter().map(|c| match c {
                    None => Some(None),
                    Some(alts) => placement_ingredient(host, alts).map(Some),
                }).collect();
                let Some(cells) = cells else {
                    eprintln!("[cobblemon] pot recipe {} has an ingredient the game does not know; left out of the book", r.id);
                    continue;
                };
                let pictures: Vec<RecipeSlotDisplay> = r.ingredients.iter().map(|c| c.as_deref().map_or(RecipeSlotDisplay::Empty, slot_display)).collect();
                let (display, shape) = if r.shaped {
                    (RecipeBookDisplay::Shaped { width: r.w as u32, height: r.h as u32, ingredients: pictures, result, station: RecipeSlotDisplay::Empty }, Some([r.w as u16, r.h as u16]))
                } else {
                    (RecipeBookDisplay::Shapeless { ingredients: pictures, result, station: RecipeSlotDisplay::Empty }, None)
                };
                displays.push(RecipeBookDisplayEntry { recipe: r.id.clone(), displays: vec![display], placement: Some(PlacementInfo { cells, shape }) });
            }
            ev.categories.push(RecipeBookCategory {
                id: format!("cobblemon:cooking_pot_{cat}"),
                recipe_type: SHAPED.to_owned(),
                icon: icon.to_owned(),
                target_menu: MENU.to_owned(),
                book: book.clone(),
                search_group: "cobblemon:cooking_pot_search".to_owned(),
                displays,
            });
        }
    }
}

fn centre(pos: [i32; 3], dy: f64) -> [f64; 3] {
    [pos[0] as f64 + 0.5, pos[1] as f64 + dy, pos[2] as f64 + 0.5]
}

fn item_id(host: &dyn Host, stack: Option<&ItemStack>) -> String {
    stack.map(|s| s.item().id(host)).unwrap_or_default()
}

fn str_of(nbt: &Compound, key: &str) -> Option<String> {
    match nbt.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

fn string_tag(s: &str) -> Tag {
    Tag::String(s.into())
}

/// The state string at `pos` with `prop` set to `value`, written with UPDATE_ALL.
fn set_prop(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], prop: &str, value: &str) {
    let Some(state) = level.block_state(&*host, pos) else { return };
    let Some(s) = host.block_state_string(state) else { return };
    let Some((block, props)) = s.trim_end_matches(']').split_once('[') else { return };
    let props: Vec<String> = props
        .split(',')
        .map(|kv| match kv.split_once('=') {
            Some((k, _)) if k == prop => format!("{k}={value}"),
            _ => kv.to_owned(),
        })
        .collect();
    if let Some(new) = host.block_state_id(&format!("{block}[{}]", props.join(","))) {
        let _ = level.set_block(host, pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

/// The level of a campfire's block entity: the one saved when the pot was set, else the first level whose block at
/// `pos` is a Cobblemon campfire (the entity is out of the world during its tick, so it cannot be asked).
fn level_of(host: &dyn ServerHost, nbt: &Compound, pos: [i32; 3]) -> Option<LevelRef> {
    if let Some(level) = str_of(nbt, "dim").and_then(|d| host.level(&d)) {
        return Some(level);
    }
    host.levels().list_levels().into_iter().find(|l| {
        l.block_state(host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| CAMPFIRES.iter().any(|c| s.starts_with(c)))
    })
}

/// toggleLid(isOpen): the open or close sound and LID = !isOpen.
fn toggle_lid(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], open: bool) {
    let sound = if open { "cobblemon:block.campfire_pot.open" } else { "cobblemon:block.campfire_pot.close" };
    level.play_sound(host, sound, centre(pos, 0.5), SoundSource::Blocks, 1.0, 1.0);
    set_prop(host, level, pos, "lid", if open { "false" } else { "true" });
}

struct PotEntity;

#[mod_api::horizon_part]
impl BlockPart for PotEntity {}

#[mod_api::horizon_part]
impl BlockEntityPart for PotEntity {
    fn block_entity_ticks(&self, _: &dyn Host, ev: &mut BlockEntityTicksEvent<'_>) {
        if CAMPFIRES.contains(&ev.block) {
            ev.ticks = true;
        }
    }

    fn block_entity_client_ticks(&self, _: &dyn ClientHost, ev: &mut mod_api::BlockEntityClientTicksEvent<'_>) {
        ev.ticks |= CAMPFIRES.contains(&ev.block);
    }

    /// CampfireBlockEntity.clientTick's sounds: with anything in the pot, the active loop while cooking and the
    /// ambient one otherwise.
    fn block_entity_client_tick(&self, host: &mut dyn ClientHost, ev: &mut mod_api::BlockEntityClientTickEvent<'_>) {
        use crate::sound;
        const RUNNING: &str = "cobblemon:block.campfire_pot.active";
        const AMBIENT: &str = "cobblemon:block.campfire_pot.ambient";
        sound::block_ticked(ev.pos);
        let cooking = host.block_state_string(ev.state).is_some_and(|s| s.contains("cooking=true"));
        let contains_items = matches!(ev.entity.nbt.get(&"occupied".into()), Some(Tag::Byte(1)));
        let (running_active, ambient_active) = (sound::block_active(&*host, ev.pos, RUNNING), sound::block_active(&*host, ev.pos, AMBIENT));
        let (on, off, on_active) = if cooking { (RUNNING, AMBIENT, running_active) } else { (AMBIENT, RUNNING, ambient_active) };
        if contains_items {
            sound::block_stop(&*host, ev.pos, off);
            if !on_active {
                sound::block_play(&*host, ev.pos, on, 1.0, 1.0);
            }
        } else {
            sound::block_stop(&*host, ev.pos, RUNNING);
            sound::block_stop(&*host, ev.pos, AMBIENT);
        }
        // broth_bubbles every 20 ticks while cooking, in the bubble colour, alive while the pot cooks.
        let bubble = match ev.entity.nbt.get(&"bubble".into()) {
            Some(Tag::Int(c)) => *c as u32,
            _ => BASE_BUBBLE,
        };
        let p = ev.pos;
        crate::particles::broth_bubbles(p, cooking, bubble, [p[0] as f64 + 0.5, p[1] as f64 + 0.5375, p[2] as f64 + 0.5]);
    }

    /// CampfireBlockEntity.serverTick.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, ev: &mut BlockEntityTickEvent<'_>) {
        for (uuid, inv, moved) in std::mem::take(&mut *CLEAR.lock().unwrap()) {
            let Some(p) = host.player(uuid) else { continue };
            let same = p.inventory_slots(&*host).is_some_and(|v| v.iter().any(|(i, s)| *i == inv && s.is_stackable_with(&moved) && s.count() == moved.count()));
            if same {
                let _ = p.set_inventory_slot(host, inv, None);
            }
        }
        let pos = ev.pos;
        let Some(level) = level_of(&*host, &ev.entity.nbt, pos) else { return };
        if ev.entity.data.len() < DATA {
            ev.entity.data.resize(DATA, 0);
        }
        if ev.entity.items.len() < SLOTS {
            return;
        }
        let lid = level.block_property(&*host, pos, "lid").as_deref() == Some("true");
        let colour = str_of(&ev.entity.nbt, "pot").and_then(|c| COLOURS.iter().position(|x| *x == c)).unwrap_or(0) as i32;
        let ids: Vec<String> = ev.entity.items.iter().map(|s| item_id(&*host, s.as_ref())).collect();
        let before = ev.entity.data[0] > 0;
        let mut progress = ev.entity.data[0];

        // What finishing a dish drops and sounds, done once `fits` lets go of the host.
        let mut finished: Option<(([f64; 2], mod_api::Direction), Vec<ItemStack>)> = None;
        let fits = host_fits(&*host);
        let grid: [String; 9] = std::array::from_fn(|i| ids[GRID.start + i].clone());
        let recipes = super::recipes(&*host);
        match find_recipe(&fits, &recipes, &grid) {
            None => progress = 0,
            Some(recipe) => {
                // getSeasonings().filter { it.is(recipe.seasoningTag) }
                let tag = format!("#{}", recipe.tag);
                let seasonings: Vec<String> = ids[SEASONINGS].iter().filter(|s| !s.is_empty() && fits(s.as_str(), &tag)).cloned().collect();
                let cooked = apply_seasoning(&fits, recipe, &seasonings);
                let key = Identifier::parse(&recipe.result).ok().and_then(|i| host.item_key(&i));
                let result = key.and_then(|k| ItemStack::new(k, recipe.count)).map(|mut s| {
                    cooked.put(&mut s, &recipe.result);
                    // The result slot only holds finished food. Recipe preview stacks stay unmarked.
                    if cooked.flavours.is_some() {
                        let _ = s.set(&crate::fishing::Nbt(super::CRAFTED), Tag::Byte(1));
                    }
                    s
                });
                let slot = ev.entity.items[RESULT].clone();
                let fits_result = match (&slot, &result) {
                    (_, None) => false,
                    (None, Some(_)) => true,
                    (Some(have), Some(r)) => {
                        let max = host.max_stack_size(have.item()).unwrap_or(64);
                        have.is_stackable_with(r) && r.count() <= max.saturating_sub(have.count())
                    }
                };
                if !lid || !fits_result {
                    progress = 0;
                } else {
                    progress += PER_TICK;
                    if progress >= TOTAL {
                        progress = 0;
                        let result = result.expect("checked above");
                        ev.entity.items[RESULT] = match slot {
                            None => Some(result),
                            Some(mut have) => {
                                let _ = have.grow(result.count());
                                Some(have)
                            }
                        };
                        // consumeCraftingIngredients: one of each grid item, and of each seasoning the recipe uses.
                        let mut remainders: Vec<ItemStack> = vec![];
                        for i in GRID.chain(SEASONINGS) {
                            let Some(stack) = ev.entity.items[i].take() else { continue };
                            if SEASONINGS.contains(&i) && !(fits(ids[i].as_str(), &tag) && consumes(&fits, recipe, &ids[i])) {
                                ev.entity.items[i] = Some(stack);
                                continue;
                            }
                            if let Some(rem) = host.item_crafting_remainder(&stack) {
                                match remainders.iter_mut().find(|r| r.item() == rem.item()) {
                                    Some(r) => {
                                        let _ = r.grow(rem.count());
                                    }
                                    None => remainders.push(rem),
                                }
                            }
                            ev.entity.items[i] = stack.shrink(1);
                        }
                        // ITEM_DIRECTION: the container there takes them first (HopperBlockEntity.addItem), the rest drop.
                        let dir = match level.block_property(&*host, pos, "item_facing").as_deref() {
                            Some("north") => ([0.0, -1.0], mod_api::Direction::South),
                            Some("south") => ([0.0, 1.0], mod_api::Direction::North),
                            Some("west") => ([-1.0, 0.0], mod_api::Direction::East),
                            _ => ([1.0, 0.0], mod_api::Direction::West),
                        };
                        finished = Some((dir, remainders));
                    }
                }
            }
        }
        drop(fits);
        if let Some(((dir, side), remainders)) = finished {
            let at = centre(pos, 0.5);
            let next = [pos[0] + dir[0] as i32, pos[1], pos[2] + dir[1] as i32];
            for rem in remainders {
                let Some(rem) = into_container(host, level, next, side, rem) else { continue };
                let (x, z) = (at[0] + dir[0] * 0.7, at[2] + dir[1] * 0.7);
                let _ = level.spawn_item_with_motion(host, x, at[1], z, rem, [dir[0] * 0.05, 0.0, dir[1] * 0.05], 10);
            }
            level.play_sound(host, "cobblemon:block.campfire_pot.cook", centre(pos, 0.0), SoundSource::Blocks, 1.0, 1.0);
        }
        let data = &mut ev.entity.data;
        data[0] = progress;
        data[1] = TOTAL;
        data[2] = if lid { 0 } else { 1 };
        data[3] = colour;
        if before != (progress > 0) {
            set_prop(host, level, pos, "cooking", if progress > 0 { "true" } else { "false" });
        }
        // onItemUpdate: clients redraw the pot's seasonings and fill.
        let ids: Vec<String> = ev.entity.items.iter().map(|s| item_id(&*host, s.as_ref())).collect();
        let seasonings: Vec<Tag> = ids[SEASONINGS].iter().filter(|s| !s.is_empty()).map(|s| string_tag(s)).collect();
        let occupied = Tag::Byte(ids[GRID.start..SEASONINGS.end].iter().any(|s| !s.is_empty()) as i8);
        // brothColor: the seasonings' colour mix (getColourMixFromSeasonings), else the base broth.
        let broth = {
            let fits = host_fits(&*host);
            let s: Vec<String> = ids[SEASONINGS].iter().filter(|s| !s.is_empty()).cloned().collect();
            (super::broth_colour(&fits, &s, false).unwrap_or(BASE_BROTH) & 0xFF_FFFF, super::broth_colour(&fits, &s, true).unwrap_or(BASE_BUBBLE))
        };
        let (broth, bubble) = broth;
        let view = format!("{}|{}|{broth}", ids[SEASONINGS].join(","), matches!(occupied, Tag::Byte(1)));
        let nbt = &mut ev.entity.nbt;
        if str_of(nbt, "view").as_deref() != Some(view.as_str()) {
            nbt.insert("view".into(), string_tag(&view));
            nbt.insert("seasonings".into(), Tag::List(seasonings));
            nbt.insert("occupied".into(), occupied);
            nbt.insert("broth".into(), Tag::Int(broth as i32));
            nbt.insert("bubble".into(), Tag::Int(bubble as i32));
            host.block_entity_sync(pos);
        }
    }

    /// getUpdateTag: the pot colour and, for the renderer, the seasonings and whether anything is in the pot (kept in
    /// the saved data by the tick, as the tag is read without a host).
    fn block_entity_update_tag(&self, ev: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
        let mut tag = Compound::new();
        for key in ["pot", "seasonings", "occupied", "broth", "bubble"] {
            if let Some(v) = ev.entity.nbt.get(&key.into()) {
                tag.insert(key.into(), v.clone());
            }
        }
        Some(tag)
    }

    /// The pot's own items drop after the container's (the pot item is kept outside it).
    fn pre_remove_side_effects(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut PreRemoveSideEffectsEvent<'_>) {
        if let Some(k) = str_of(&ev.entity.nbt, "pot").and_then(|p| pot_key(&p)) {
            ev.drops.push(ItemStack::of(k));
        }
    }

    /// CampfireBlockEntityRenderer: the pot model on the fire (turned by facing and item_facing) and the seasonings
    /// circling over it.
    fn block_entity_submit(&self, host: &dyn ClientHost, ev: &mut BlockEntitySubmitEvent<'_>) {
        let nbt = &ev.entity.nbt;
        let Some(pot) = str_of(nbt, "pot").filter(|p| !p.is_empty()) else { return };
        let Some(block) = host.block_key(&format!("cobblemon:campfire_pot_{pot}")) else { return };
        let state = host.block_state_string(ev.state).unwrap_or_default();
        let prop = |name: &str| -> String {
            state.split(['[', ',', ']']).find_map(|kv| kv.strip_prefix(name)?.strip_prefix('=').map(str::to_owned)).unwrap_or_default()
        };
        let yrot = |d: &str| match d {
            "south" => 0.0,
            "west" => 90.0,
            "north" => 180.0,
            _ => 270.0,
        };
        let facing = prop("facing");
        let item_dir_opposite = match prop("item_facing").as_str() {
            "north" => "south",
            "south" => "north",
            "west" => "east",
            _ => "west",
        };
        let pot_facing = match ((yrot(item_dir_opposite) + yrot(&facing)) as i32 % 360) / 90 {
            0 => "south",
            1 => "west",
            2 => "north",
            _ => "east",
        };
        let open = if prop("lid") == "true" { "false" } else { "true" };
        let occupied = matches!(nbt.get(&"occupied".into()), Some(Tag::Byte(1)));
        let d = &mut *ev.draw;
        d.push();
        let outer = match facing.as_str() {
            "north" => 180.0,
            "west" => 90.0,
            "east" => -90.0,
            _ => 0.0,
        };
        d.rotate_about([0.0, 1.0, 0.0], outer, [0.5; 3]);
        d.push();
        d.translate([0.0, 0.4375, 0.0]);
        // renderModel with the broth colour: the state's model (blockstate y turn by facing) drawn as a standalone
        // model, so its tinted broth face takes the colour.
        let broth = match nbt.get(&"broth".into()) {
            Some(Tag::Int(c)) => *c as u32,
            _ => BASE_BROTH,
        };
        let id = format!("cobblemon:block/campfire_pot_{pot}{}{}", if open == "true" { "_open" } else { "" }, if occupied { "_broth" } else { "" });
        // shortcut: resolved each frame rather than once per resource reload, as the fossil tank does.
        let model = Identifier::parse(&id).ok().and_then(|id| host.render_assets().model(&id).ok());
        match model {
            Some(m) => {
                let turn = match pot_facing {
                    "west" => 90.0,
                    "north" => 180.0,
                    "east" => 270.0,
                    _ => 0.0,
                };
                d.rotate_about([0.0, 1.0, 0.0], -turn, [0.5; 3]);
                let _ = d.model(m, 0xFF00_0000 | (broth & 0xFF_FFFF));
            }
            None => {
                d.block(block, &[("facing", pot_facing), ("open", open), ("occupied", if occupied { "true" } else { "false" })]);
            }
        }
        d.pop();
        let seasonings: Vec<ItemStack> = match nbt.get(&"seasonings".into()) {
            Some(Tag::List(l)) => l
                .iter()
                .filter_map(|t| if let Tag::String(id) = t { Identifier::parse(&id.to_string_lossy()).ok() } else { None })
                .filter_map(|id| host.item_key(&id).map(ItemStack::of))
                .collect(),
            _ => vec![],
        };
        let time = d.game_time() as f32 + d.partial();
        let spin = (time * 1.5) % 360.0;
        for (i, s) in seasonings.iter().enumerate() {
            let angle = (spin + i as f32 * (360.0 / seasonings.len() as f32)).to_radians();
            let (x, z) = (angle.cos() * 0.4, angle.sin() * 0.4);
            let jump = (time * 0.1 + i as f32 * 2.0).sin() * 0.025;
            d.push();
            d.scale([0.5; 3]);
            d.translate([1.0 + x, 1.24 + jump, 1.0 + z]);
            d.rotate_about([0.0, 1.0, 0.0], -z.atan2(x).to_degrees() + 90.0, [0.0; 3]);
            d.rotate_about([1.0, 0.0, 0.0], 22.5, [0.0; 3]);
            d.item(s, ItemDisplayContext::Ground, None, 0);
            d.pop();
        }
        d.pop();
    }

    /// renderBg: the background, the cook arrow by progress, and the lid button (CookButton).
    fn screen_draw(&self, host: &dyn ClientHost, ev: &mut ScreenDrawEvent<'_>) {
        if !CAMPFIRES.contains(&ev.block) {
            return;
        }
        let [ox, oy] = ev.origin;
        let d: &mut dyn DrawContext = &mut *ev.draw;
        let get = |i: usize| ev.data.get(i).copied().unwrap_or(0);
        d.sprite("cobblemon:gui/campfirepot/campfire_pot", [0.0, 0.0, 176.0, 166.0], [ox, oy, 176.0, 166.0], None);
        let total = get(1).max(1) as f32;
        let w = (get(0) as f32 / total * 22.0).ceil();
        if w > 0.0 {
            d.sprite("cobblemon:gui/campfirepot/cook_progress", [0.0, 0.0, w, 12.0], [ox + 96.0, oy + 39.0, w, 12.0], None);
        }
        // The lower half of the texture while the mouse is over the button.
        let [mx, my] = host.cursor();
        let (bx, by) = (ox + BUTTON[0], oy + BUTTON[1]);
        let v = if (bx..bx + 20.0).contains(&mx) && (by..by + 20.0).contains(&my) { 20.0 } else { 0.0 };
        d.sprite("cobblemon:gui/campfirepot/button", [0.0, v, 20.0, 20.0], [bx, by, 20.0, 20.0], None);
        // CookButton: the shut pot's icon while the lid is shut (data 2 is 0), the open one otherwise.
        let colour = COLOURS.get(get(3) as usize).copied().unwrap_or("red");
        let icon = format!("cobblemon:item/campfire_pots/campfire_pot_{colour}{}", if get(2) == 0 { "" } else { "_open" });
        d.sprite(&icon, [0.0, 0.0, 16.0, 16.0], [ox + BUTTON[0] + 2.0, oy + BUTTON[1] + 2.0, 16.0, 16.0], None);
        // renderLabels: only the title, centred, 0x404040 without shadow (no "Inventory" label).
        let title = host.translate("cobblemon.container.campfire_pot").unwrap_or_else(|| "Campfire Pot".into());
        let w = d.text_width(&title);
        d.text(&title, [ox + (88.0 - (w / 2.0).floor()), oy + 6.0], 0xFF40_4040, false);
    }

    fn screen_click(&self, _: &dyn ClientHost, ev: &mut ScreenClickEvent<'_>) -> Option<i32> {
        let [x, y] = ev.at;
        let inside = x >= BUTTON[0] && y >= BUTTON[1] && x < BUTTON[0] + BUTTON[2] && y < BUTTON[1] + BUTTON[3];
        (CAMPFIRES.contains(&ev.block) && inside && !ev.right).then_some(0)
    }

    /// ToggleCookingPotLidHandler: the lid button opens a shut pot and shuts an open one.
    fn menu_button(&self, host: &mut dyn ServerHost, ev: &mut MenuButtonEvent<'_>) {
        if ev.context.id != 0 {
            return;
        }
        let pos = ev.context.pos;
        let Some(level) = host.player(ev.context.player).and_then(|p| p.level(&*host)) else { return };
        let shut = level.block_property(&*host, pos, "lid").as_deref() == Some("true");
        toggle_lid(host, level, pos, shut);
    }

    /// CookingPotMenu.quickMoveStack.
    fn menu_quick_move(&self, host: &mut dyn ServerHost, ev: &mut MenuQuickMoveEvent<'_>) -> Flow {
        if ev.slot >= ev.container_slots {
            // From the inventory: the grid, then (seasonings only) the seasoning slots.
            let Some(player) = host.players().acting_player().map(|p| p.uuid()) else { return Flow::Cancel };
            let k = (ev.slot - ev.container_slots) as u32;
            if k >= 36 { return Flow::Cancel; }
            let inv = if k < 27 { k + 9 } else { k - 27 };
            // A second shift-click before the next tick still sees the same nonempty source.
            if CLEAR.lock().unwrap().iter().any(|(uuid, slot, _)| *uuid == player && *slot == inv) {
                return Flow::Cancel;
            }
            let id = ev.stack.item().id(&*host);
            let fits = host_fits(&*host);
            let is_seasoning = seasoning(&fits, &id).is_some();
            drop(fits);
            let max = host.max_stack_size(ev.stack.item()).unwrap_or(64);
            let mut ranges = vec![GRID];
            if is_seasoning {
                ranges.push(SEASONINGS);
            }
            // A stack's count is never 0 (set_count(0) is refused), so the remainder is tracked here.
            let mut left = ev.stack.count();
            for range in ranges {
                for i in range {
                    if left == 0 {
                        break;
                    }
                    let room = match &ev.entity.items[i] {
                        None => max,
                        Some(s) if s.is_stackable_with(ev.stack) => max.saturating_sub(s.count()),
                        Some(_) => 0,
                    };
                    let n = room.min(left);
                    if n == 0 {
                        continue;
                    }
                    let mut moved = ev.stack.clone();
                    let _ = moved.set_count(n);
                    ev.entity.items[i] = match ev.entity.items[i].take() {
                        None => Some(moved),
                        Some(mut s) => {
                            let _ = s.grow(n);
                            Some(s)
                        }
                    };
                    left -= n;
                }
            }
            if left == 0 {
                CLEAR.lock().unwrap().push((player, inv, ev.stack.clone()));
            } else {
                let _ = ev.stack.set_count(left);
            }
            return Flow::Cancel;
        }
        // From the pot: the game's own routing moves its slots to the inventory.
        Flow::Continue
    }
}

struct PotBlock;

#[mod_api::horizon_part]
impl BlockPart for PotBlock {
    /// CampfireBlock.useWithoutItem: crouching takes the pot off (removePotItem), otherwise the menu opens.
    fn use_without_item(&self, host: &mut dyn ServerHost, ev: &mut UseWithoutItemEvent<'_>) -> Option<InteractionResult> {
        let click = ev.click;
        let level = host.level(click.dimension.key().id())?;
        let player = host.player(click.player)?;
        let entity = host.block_entity(level, click.pos)?;
        let nbt = entity.data(&*host)?;
        let pot = str_of(&nbt, "pot").filter(|p| !p.is_empty())?;
        if player.is_secondary_use_active(&*host) == Some(true) {
            remove_pot(host, level, click.pos, &pot, player);
        } else {
            let _ = player.open_menu(host, entity);
        }
        Some(InteractionResult::Success)
    }

    /// CampfireBlock.neighborChanged toggles the lid on the signal edge.
    fn neighbor_changed(&self, level: &mut dyn LevelWriteHost, ev: &mut NeighborChangedEvent) {
        let pos = [ev.pos.x, ev.pos.y, ev.pos.z];
        let powered = level.has_neighbor_signal(pos);
        let Some(state) = level.state_string(ev.state) else { return };
        if powered == state.contains("powered=true") { return; }
        let value = if powered { "true" } else { "false" };
        let new = level.state_with_property(ev.state, "powered", value)
            .and_then(|s| level.state_with_property(s, "lid", value));
        if let Some(new) = new {
            let sound = if powered { "cobblemon:block.campfire_pot.close" } else { "cobblemon:block.campfire_pot.open" };
            level.play_sound(sound, centre(pos, 0.5), SoundSource::Blocks.index(), 1.0, 1.0);
            level.set_block(pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        }
    }
}

/// removePotItem: the pot back to the player's hand (unless creative), the contents dropped, the vanilla campfire
/// back in its place.
fn remove_pot(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3], pot: &str, player: mod_api::PlayerRef) {
    let Some(living) = host.living(player.entity()) else { return };
    if living.hand_item(&*host, mod_api::Hand::Main).is_some() {
        return;
    }
    if let Some(entity) = host.block_entity(level, pos) {
        let mut clear = Compound::new();
        clear.insert("pot".into(), string_tag(""));
        let _ = entity.merge_data(host, clear);
    }
    if player.is_creative(&*host) != Some(true) {
        if let Some(k) = Identifier::parse(&format!("cobblemon:campfire_pot_{pot}")).ok().and_then(|i| host.item_key(&i)) {
            let _ = living.set_hand_item(host, mod_api::Hand::Main, Some(ItemStack::of(k)));
        }
    }
    level.play_sound(host, "cobblemon:block.campfire_pot.retrieve", centre(pos, 0.0), SoundSource::Blocks, 1.0, 1.0);
    let soul = level.block_state(&*host, pos).and_then(|s| host.block_state_string(s)).is_some_and(|s| s.starts_with("cobblemon:soul_campfire"));
    let facing = level.block_property(&*host, pos, "facing").unwrap_or_else(|| "north".into());
    let id = if soul { "minecraft:soul_campfire" } else { "minecraft:campfire" };
    if let Some(state) = host.block_state_id(&format!("{id}[facing={facing}]")) {
        // The container's items drop as the block entity goes (Containers.dropContents).
        let _ = level.set_block(host, pos, state, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
    }
}

struct PotItem;

#[mod_api::horizon_part]
impl ItemPart for PotItem {
    /// CampfirePotItem.useOn: on a lit (soul) campfire, Cobblemon's campfire with this pot on it.
    fn use_on(&self, host: mod_api::HostSide<'_>, ev: &mut UseOnEvent<'_>) -> Option<InteractionResult> {
        let mod_api::HostSide::Server(host) = host else { return None };
        let player = host.player(ev.player)?;
        let level = player.level(&*host)?;
        let pos = ev.pos;
        let state = host.block_state_string(level.block_state(&*host, pos)?)?;
        let soul = state.starts_with("minecraft:soul_campfire[");
        if !(soul || state.starts_with("minecraft:campfire[")) || !state.contains("lit=true") {
            return None;
        }
        let colour = ev.stack.item().id(&*host).strip_prefix("cobblemon:campfire_pot_")?.to_owned();
        let facing = level.block_property(&*host, pos, "facing").unwrap_or_else(|| "north".into());
        // itemFacing = Direction.fromYRot(player.yHeadRot); ITEM_DIRECTION = its opposite.
        let yaw = player.entity().head_yaw(&*host).unwrap_or(0.0);
        let item_facing = match ((yaw / 90.0).round() as i32).rem_euclid(4) {
            0 => "north",
            1 => "east",
            2 => "south",
            _ => "west",
        };
        let id = if soul { "cobblemon:soul_campfire" } else { "cobblemon:campfire" };
        let new = host.block_state_id(&format!("{id}[cooking=false,facing={facing},item_facing={item_facing},lid=false,powered=false]"))?;
        // The vanilla campfire's own items drop as its block entity goes.
        let _ = level.set_block(host, pos, new, BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS);
        let entity = host.block_entity(level, pos)?;
        let mut data = Compound::new();
        data.insert("pot".into(), string_tag(&colour));
        if let Some(dim) = level.dimension().id(&*host) {
            data.insert("dim".into(), string_tag(&dim));
        }
        let _ = entity.merge_data(host, data);
        let _ = entity.set_data_slots(host, vec![0, TOTAL, 1, COLOURS.iter().position(|c| *c == colour).unwrap_or(0) as i32]);
        if player.has_infinite_materials(&*host) != Some(true) {
            if let Some(living) = host.living(player.entity()) {
                let _ = living.set_hand_item(host, ev.hand, ev.stack.clone().shrink(1));
            }
        }
        level.play_sound(host, "cobblemon:block.campfire_pot.place", centre(pos, 0.0), SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Success)
    }
}

/// HopperBlockEntity.addItem: `stack` into the slots, in order, of the container at `at` reached from `side`; what did
/// not fit, None when all of it went in.
fn into_container(host: &mut dyn ServerHost, level: LevelRef, at: [i32; 3], side: mod_api::Direction, stack: ItemStack) -> Option<ItemStack> {
    use mod_api::HostTransaction;
    let Some(cap) = level.capability(host, &mod_api::ITEMS, at, Some(side)) else { return Some(stack) };
    let r = mod_api::ItemResource::of(&stack);
    let want = stack.count();
    let moved = host
        .transaction(|host, tx| {
            let mut left = want;
            for i in 0..cap.size(host) {
                if left == 0 {
                    break;
                }
                left -= cap.insert(host, tx, i, &r, left);
            }
            Ok::<u32, ()>(want - left)
        })
        .unwrap_or(0);
    stack.shrink(moved)
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("cooking::pot::CLEAR", CLEAR.lock().map_or(0, |g| g.len())));
}
