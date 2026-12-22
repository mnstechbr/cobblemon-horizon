//! Technical machines (api/tms, TechnicalMachineItem, TMMoveManager): a `cobblemon:technical_machine` stack carries
//! its move; used on one's own sent-out Pokémon it teaches the move when the species' TM learnset has it. Each
//! player's learned TMs (what the TM Machine may craft) are kept with the player; `/givetm` and
//! `/technicalmachine` drive them.
//! TMMoveComponent.CODEC stores {move: name}. Keep reading the old custom_data string.
//! The move's type is also put
//! in `minecraft:custom_model_data` so the item model (assets/cobblemon/items/technical_machine.json) picks `item/tm/<type>_tm` as ItemRendererMixin does.
//! Learned TMs sync from Pokémon gained (pc::give) and from party changes (level up, evolution, moves learned), with
//! the "New TMs Learned" toast and the TM criteria. The TM Machine is items/tm_machine.rs.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use mod_api::{
    AttachmentCodec, AttachmentType, ClientHost, Compound, DrawContext, Holder, Host, IPayloadContext, IPayloadHandler, Identifier, InteractionResult,
    ItemStack, PayloadBytes, PayloadHandleError, PayloadId, PlayerRef, ServerHost, SoundPlay, SoundSource, Tag, Text,
};

use super::tms::{TMS, TM_LEARNSETS};
use crate::battle::team::MoveSlot;
use crate::party::{self, move_data, sendout};

pub const ITEM: &str = "cobblemon:technical_machine";
const MOVE_KEY: &str = "cobblemon:tm_move";
/// Server to client: TM ids just learned (ToastPacket of TMMoveManager.sendTMToast).
pub const TOAST: &str = "cobblemon:tm_toast";

/// TechnicalMachines.tmMap: id path → (move, type, passively obtained).
pub struct Tm {
    pub id: &'static str,
    pub mv: &'static str,
    pub kind: &'static str,
    pub passive: bool,
    /// TechnicalMachine.recipe: `item*count` (or `#tag*count`) joined by `;`.
    pub recipe: &'static str,
}

impl Tm {
    /// getClampedRecipe(): the first three ingredients, as (item or `#tag`, count).
    pub fn clamped_recipe(&self) -> Vec<(&'static str, u32)> {
        self.recipe
            .split(';')
            .filter_map(|r| r.split_once('*').map(|(i, c)| (i, c.parse().unwrap_or(1))))
            .take(3)
            .collect()
    }
}

/// TechnicalMachines.moveToTM.
pub fn by_move(mv: &str) -> Option<&'static Tm> {
    all().iter().find(|t| t.mv == mv)
}

pub fn all() -> &'static [Tm] {
    static T: OnceLock<Vec<Tm>> = OnceLock::new();
    T.get_or_init(|| {
        TMS.lines()
            .filter_map(|l| {
                let f: Vec<&'static str> = l.split('|').collect();
                Some(Tm { id: f.first()?, mv: f.get(1)?, kind: f.get(2)?, passive: *f.get(3)? == "1", recipe: f.get(4).copied().unwrap_or("") })
            })
            .collect()
    })
}

/// TmArgumentType: `cobblemon:<id>` or the bare id.
pub fn by_id(id: &str) -> Option<&'static Tm> {
    let path = id.strip_prefix("cobblemon:").unwrap_or(id);
    all().iter().find(|t| t.id == path)
}

/// Learnset.tmLearnableMoves of the form the aspects pick (Species.getForm; FormData.moves falls back to the species').
pub fn tm_learnable(species: &str, aspects: &[String], mv: &str) -> bool {
    static T: OnceLock<HashMap<&'static str, HashSet<&'static str>>> = OnceLock::new();
    let t = T.get_or_init(|| {
        TM_LEARNSETS.lines().filter_map(|l| l.split_once('|')).map(|(n, ms)| (n, ms.split(',').filter(|m| !m.is_empty()).collect())).collect()
    });
    let form = crate::pokedex::data().species.get(species).map(|s| format!("{species}/{}", s.form(aspects).name));
    form.and_then(|f| t.get(f.as_str())).or_else(|| t.get(species)).is_some_and(|ms| ms.contains(mv))
}

/// The aspects a client Pokémon view carries.
pub fn view_aspects(m: &serde_json::Value) -> Vec<String> {
    m["aspects"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect()
}

/// TMMoveComponent.getTMMove: the stack's move, when it is a TM with one.
pub fn stack_move(host: &dyn Host, stack: &ItemStack) -> Option<String> {
    if stack.item().id(host) != ITEM {
        return None;
    }
    read_move(stack.components()?.as_nbt())
}

fn read_move(patch: &Compound) -> Option<String> {
    let value = match patch.get(&MOVE_KEY.into()) {
        Some(Tag::Compound(tm)) => tm.get(&"move".into())?,
        Some(_) => return None,
        None => {
            let Tag::Compound(old) = patch.get(&"minecraft:custom_data".into())? else { return None };
            old.get(&MOVE_KEY.into())?
        }
    };
    let Tag::String(name) = value else { return None };
    Some(name.to_string_lossy().to_string())
}

fn move_patch(mv: &str) -> Compound {
    let mut data = Compound::new();
    data.insert("move".into(), Tag::String(mv.into()));
    let mut patch = Compound::new();
    patch.insert(MOVE_KEY.into(), Tag::Compound(data));
    patch
}

#[test]
fn tm_codec_reads_legacy_and_prefers_native() {
    let mut data = Compound::new();
    data.insert(MOVE_KEY.into(), Tag::String("tackle".into()));
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_data".into(), Tag::Compound(data));
    assert_eq!(read_move(&patch).as_deref(), Some("tackle"));
    patch.extend(move_patch("ember"));
    assert_eq!(read_move(&patch).as_deref(), Some("ember"));
    patch.insert(MOVE_KEY.into(), Tag::Int(1));
    assert_eq!(read_move(&patch), None);
}

/// The TM stack's components: the move, and its type for the item model.
fn stack_of(host: &dyn Host, mv: &str, count: u32) -> Option<ItemStack> {
    let key = host.item_key(&Identifier::parse(ITEM).ok()?)?;
    let mut stack = ItemStack::of(key);
    let mut patch = move_patch(mv);
    if let Some(t) = by_move(mv) {
        let mut cmd = Compound::new();
        cmd.insert("strings".into(), Tag::List(vec![Tag::String(t.kind.into())]));
        patch.insert("minecraft:custom_model_data".into(), Tag::Compound(cmd));
    }
    stack.set_components(patch).ok()?;
    stack.set_count(count).ok()?;
    Some(stack)
}

/// TMMoveComponent.createStack, `count` of them.
pub fn create_stack(host: &dyn ServerHost, mv: &str, count: u32) -> Option<ItemStack> {
    stack_of(host, mv, count)
}

/// GiveTmCommand.execute: stacks of at most 64 into the inventory (dropped when full).
pub fn give(host: &mut dyn ServerHost, player: PlayerRef, mv: &str, quantity: u32) {
    let mut left = quantity;
    while left > 0 {
        let n = left.min(64);
        if let Some(s) = create_stack(&*host, mv, n) {
            let _ = player.give_stack(host, s);
        }
        left -= n;
    }
}

/// Pokemon moveSet add or benchedMoves add: into the moveset while it has room, else onto the bench.
pub fn add_move(p: &mut party::Pokemon, mv: &str) {
    if p.moves.len() < 4 {
        let pp = move_data(mv).map_or(10, |d| d.pp);
        p.moves.push(MoveSlot { id: mv.to_owned(), pp, max_pp: pp });
    } else {
        p.benched.push(mv.to_owned());
    }
}

/// TechnicalMachineItem.processInteraction on one's own sent-out Pokémon: Some when the stack is a TM.
pub fn use_on_entity(host: &mut dyn ServerHost, player: PlayerRef, entity: u32, stack: &ItemStack, hand: mod_api::Hand) -> Option<InteractionResult> {
    let mv = stack_move(&*host, stack)?;
    let uuid = sendout::owner_of(player.uuid(), entity)?;
    let mut team = party::load(host, player.uuid());
    let p = team.iter_mut().find(|p| p.uuid == uuid)?;
    let (name, move_name) = (p.name(), Text::translate(format!("cobblemon.move.{mv}"), vec![]));
    if !tm_learnable(&p.species, &p.all_aspects(), &mv) {
        let _ = player.action_bar(host, Text::translate("cobblemon.tms.cannot_learn", vec![name, move_name]));
        return Some(InteractionResult::Fail);
    }
    if p.moves.iter().any(|m| m.id == mv) || p.benched.contains(&mv) {
        let _ = player.action_bar(host, Text::translate("cobblemon.tms.already_known", vec![name, move_name]));
        return Some(InteractionResult::Fail);
    }
    add_move(p, &mv);
    party::save(host, player.uuid(), &team);
    if player.is_creative(&*host) != Some(true) && !crate::config::get().infiniteTmUses {
        if let Some(l) = host.living(player.entity()) {
            let _ = l.set_hand_item(host, hand, stack.clone().shrink(1));
        }
    }
    let line = Text::translate("cobblemon.tms.teach_move", vec![name, move_name]).with_style(crate::battle::ui::style(false, false, Some("green")));
    let _ = player.action_bar(host, line);
    let _ = player.play_sound(host, "cobblemon:gui.move_learn", SoundSource::Master, 1.0, 1.0);
    if let Some(e) = host.entity(entity) {
        e.play_sound(host, "cobblemon:item.tm.use", 1.0, 1.0);
    }
    Some(InteractionResult::Success)
}

// ---- TMMoveManager ------------------------------------------------------------------------------------------------

static LEARNED: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "tm_moves",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};

/// learnedTMs: TM ids (`cobblemon:<id>`).
pub fn learned(host: &mut dyn ServerHost, player: u128) -> Vec<String> {
    let c = LEARNED.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default();
    match c.get(&"learned".into()) {
        Some(Tag::List(l)) => l.iter().filter_map(|t| if let Tag::String(s) = t { Some(s.to_string_lossy().to_string()) } else { None }).collect(),
        _ => vec![],
    }
}

fn save_learned(host: &mut dyn ServerHost, player: u128, ids: &[String]) {
    let mut c = Compound::new();
    c.insert("learned".into(), Tag::List(ids.iter().map(|s| Tag::String(s.as_str().into())).collect()));
    if let Err(e) = LEARNED.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] learned TMs not saved: {e:?}");
    }
}

/// TMMoveManager.learn / unlearn: how many changed.
pub fn set_learned(host: &mut dyn ServerHost, player: u128, ids: &[String], learn: bool) -> usize {
    if learn {
        return self::learn(host, player, ids);
    }
    let mut have = learned(host, player);
    let before = have.len();
    have.retain(|h| !ids.contains(h));
    let changed = before - have.len();
    if changed > 0 {
        save_learned(host, player, &have);
    }
    changed
}

/// TMMoveManager.learn: the new ones are saved, toasted (sendTMToast) and counted for the TM criteria.
pub fn learn(host: &mut dyn ServerHost, player: u128, ids: &[String]) -> usize {
    let mut have = learned(host, player);
    let mut new: Vec<String> = vec![];
    for id in ids {
        if !have.contains(id) && !new.contains(id) {
            new.push(id.clone());
        }
    }
    if new.is_empty() {
        return 0;
    }
    have.extend(new.iter().cloned());
    save_learned(host, player, &have);
    if let Some(p) = host.player(player) {
        let msg = serde_json::to_string(&new).unwrap_or_default();
        let _ = p.send_payload(host, &PayloadId(TOAST.into()), PayloadBytes(msg.into_bytes()));
    }
    let all = all().iter().all(|t| have.iter().any(|h| h.strip_prefix("cobblemon:") == Some(t.id)));
    crate::advancements::on_tms_learned(host, player, &new, all);
    new.len()
}

/// TMMoveManager.syncTMsFromPokemon (PokedexHandler.onPokemonGained).
pub fn sync(host: &mut dyn ServerHost, player: u128, p: &party::Pokemon) {
    learn(host, player, &learnable_from(p));
}

/// Party Pokémon last synced, by uuid: species, level and known moves.
fn synced() -> &'static Mutex<HashMap<String, String>> {
    static S: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The party was saved: syncTMsFromPokemon for each Pokémon whose level, species or moves changed (onLevelUp,
/// onEvolve, BenchedMoves.changeFunction) or that this session hasn't seen (scheduleFullSyncFromStores at login).
pub fn sync_party(host: &mut dyn ServerHost, player: u128, team: &[party::Pokemon]) {
    let first = synced().lock().unwrap_or_else(|e| e.into_inner()).insert(format!("pc {player}"), String::new()).is_none();
    let pc: Vec<String> = if first {
        crate::pc::with(&*host, player, |pc| (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).flat_map(learnable_from).collect(), false))
    } else {
        vec![]
    };
    let changed: Vec<&party::Pokemon> = {
        let mut s = synced().lock().unwrap_or_else(|e| e.into_inner());
        team.iter().filter(|p| {
            let mut moves: Vec<&str> = p.moves.iter().map(|m| m.id.as_str()).chain(p.benched.iter().map(String::as_str)).collect();
            moves.sort_unstable();
            let sig = format!("{}|{}|{}", p.species, p.level, moves.join(","));
            s.insert(p.uuid.clone(), sig.clone()).as_ref() != Some(&sig)
        }).collect()
    };
    let ids: Vec<String> = changed.into_iter().flat_map(learnable_from).chain(pc).collect();
    learn(host, player, &ids);
}

/// TMMoveManager.getLearnableTMsFromPokemon: TMs of the moves it knows or could learn.
/// No species carries `evolution:` learnset moves, so a pre-evolution adds its level-up moves only.
pub fn learnable_from(p: &party::Pokemon) -> Vec<String> {
    let mut moves: Vec<String> = p.moves.iter().map(|m| m.id.clone()).collect();
    moves.extend(p.benched.iter().cloned());
    moves.extend(crate::evolution::relearnable(p));
    let mut pre = crate::npc::pokemon_fns::extra(&p.species, "Normal").map_or("", |x| x.pre);
    for _ in 0..8 {
        let Some(s) = party::species(pre).filter(|_| !pre.is_empty()) else { break };
        moves.extend(s.level_moves.iter().filter(|(l, _)| *l <= p.level).map(|(_, m)| m.clone()));
        pre = crate::npc::pokemon_fns::extra(pre, "Normal").map_or("", |x| x.pre);
    }
    all().iter().filter(|t| moves.iter().any(|m| m == t.mv)).map(|t| format!("cobblemon:{}", t.id)).collect()
}

// ---- the toast (CobblemonToast) ----------------------------------------------------------------------------------

/// ToastPacket's durationMs and ToastInstance.SLIDE_ANIMATION_DURATION_MS.
const TOAST_MS: u64 = 4000;
const SLIDE_MS: u64 = 600;

/// The shown toast: TM ids (its icons), its description, when it started (ms) and when it began hiding.
struct Toast {
    icons: Vec<String>,
    description: Text,
    start: Option<u64>,
    hiding: Option<u64>,
}

static SHOWN: Mutex<Option<Toast>> = Mutex::new(None);

pub struct ToastHandler;

impl IPayloadHandler for ToastHandler {
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let ids: Vec<String> = serde_json::from_slice(&payload.0).unwrap_or_default();
        let ids: Vec<String> = ids.into_iter().filter(|i| by_id(i).is_some()).collect();
        let Some(last) = ids.last().and_then(|i| by_id(i)) else { return Ok(()) };
        let description = if ids.len() == 1 {
            Text::translate(format!("cobblemon.move.{}", last.mv), vec![])
        } else {
            Text::translate("cobblemon.tms.check_tmm", vec![])
        };
        let mut t = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        // The fixed toast uuid merges a new packet into a toast still shown (updateFrom: icons appended).
        if let Some(shown) = t.as_mut().filter(|t| t.hiding.is_none()) {
            shown.icons.extend(ids);
            shown.description = description;
        } else {
            *t = Some(Toast { icons: ids, description, start: None, hiding: None });
        }
        Ok(())
    }
}

/// The icon shown `elapsed` ms in: each icon twice over the toast's duration.
fn icon_index(icons: usize, elapsed: u64) -> usize {
    let total = (icons * 2).max(1);
    let per = (TOAST_MS / total as u64).max(1);
    ((elapsed / per) as usize).min(total - 1) / 2
}

/// CobblemonToast.render in its vanilla toast slot (top right), sliding in and out like ToastInstance.
pub fn draw_toast(host: &dyn ClientHost, d: &mut dyn DrawContext) {
    let now = host.millis();
    let mut guard = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().and_then(|t| t.hiding).is_some_and(|h| now.saturating_sub(h) > SLIDE_MS) {
        *guard = None;
    }
    let Some(t) = guard.as_mut() else { return };
    let lines = host.text_split(&t.description, 125).unwrap_or_default();
    let h = 32.0 + lines.len().saturating_sub(1) as f32 * 10.0;
    // The fixed uuid's toast in the ToastManager's slots (queued while they are full).
    let Some(y) = crate::toast::slot("tm_toast", (h / 32.0).ceil() as usize) else { return };
    let sound = |s: &str| { host.play_local_sound(&SoundPlay::ui(s), 0); };
    let start = *t.start.get_or_insert_with(|| { sound("minecraft:ui.toast.in"); now });
    let elapsed = now.saturating_sub(start);
    if elapsed >= TOAST_MS && t.hiding.is_none() {
        t.hiding = Some(now);
        sound("minecraft:ui.toast.out");
    }
    let f = |ms: u64| { let x = (ms as f32 / SLIDE_MS as f32).clamp(0.0, 1.0); x * x };
    let portion = match t.hiding {
        Some(h) => 1.0 - f(now.saturating_sub(h)),
        None => f(elapsed),
    };
    let [w, _] = d.size();
    let x = w - 160.0 * portion;
    let _ = d.sprite("gui/sprites/toast/advancement", [0.0, 0.0, 160.0, 32.0], [x, y, 160.0, h], None);
    let white = |t: Text| t.with_style(crate::battle::ui::style(false, false, Some("white")));
    crate::battle::ui::text(d, white(Text::translate("cobblemon.tms.new_tms_learned", vec![])), x + 30.0, y + 7.0, 1.0, 1.0, false, None);
    for (i, line) in lines.into_iter().enumerate() {
        crate::battle::ui::text(d, white(line), x + 30.0, y + 18.0 + 9.0 * i as f32, 1.0, 1.0, false, None);
    }
    let icon = &t.icons[icon_index(t.icons.len(), elapsed.min(TOAST_MS))];
    if let Some(stack) = by_id(icon).and_then(|tm| stack_of(host, tm.mv, 1)) {
        let _ = d.item_stack(&stack, [x + 8.0, y + 8.0], 16.0);
    }
}

#[cfg(test)]
#[test]
fn tables() {
    assert_eq!((icon_index(1, 0), icon_index(1, 3999), icon_index(2, 1000), icon_index(2, 2000), icon_index(2, 9999)), (0, 0, 0, 1, 1));
    assert_eq!(all().len(), 334);
    let t = by_id("cobblemon:acidspray").unwrap();
    assert_eq!((t.mv, t.kind, t.passive), ("acidspray", "poison", false));
    assert!(by_id("afteryou").unwrap().passive && by_id("nope").is_none());
    assert!(tm_learnable("bulbasaur", &[], "gigadrain") && !tm_learnable("bulbasaur", &[], "flamethrower"));
    // Regional forms use their own learnset: Alolan Rattata learns Dark Pulse, Kantonian Rattata Cut.
    let alolan = ["alolan".to_string()];
    assert!(tm_learnable("rattata", &alolan, "darkpulse") && !tm_learnable("rattata", &[], "darkpulse"));
    assert!(tm_learnable("rattata", &[], "cut") && !tm_learnable("rattata", &alolan, "cut"));
    // A Kakuna can take the TMs of Weedle's level-up moves (Bug Bite).
    let k = party::Pokemon::new("kakuna", 10).unwrap();
    assert!(learnable_from(&k).contains(&"cobblemon:bugbite".to_string()));
}
