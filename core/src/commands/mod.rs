//! The rest of Cobblemon's server commands (command/*.kt): pokemonedit, levelup, held_item, takepokemon, friendship,
//! teach, giveallpokemon, spawnallpokemon, stopbattle, querylearnset, pctake, pcsearch, renamebox, freezepokemon,
//! testpartyslot, testpcslot, teststore, boxcount, pokebox(all), healpokemon/pokeheal, changewallpaper,
//! unlockpcboxwallpaper, cobblemonclicktext and `cobblemon info`. Same names, permission levels, arguments and lang
//! keys. Failed predicates report zero to command blocks and execute store.
use std::sync::Mutex;

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{CommandArgumentValue as Arg, CommandInvocation, CommandSource, Flow, PlayerRef, ServerHost, SpawnReason, Text};

use crate::party::{self, Pokemon, exp_for, move_data, species};
use crate::battle::team::MoveSlot;
use crate::properties::Properties as Props;

mod behaviours_data;
pub mod dev;
pub mod edit_box;
pub mod editor;
mod more;
pub mod tools;
pub use more::NAMES as MORE;
pub use tools::NAMES as TOOLS;

const EDIT: &str = "pokemonedit";
const EDIT_ALIAS: &str = "pokeedit";
const EDIT_OTHER: &str = "pokemoneditother";
const EDIT_OTHER_ALIAS: &str = "pokeeditother";

pub const NAMES: [&str; 32] = [
    EDIT, EDIT_ALIAS, EDIT_OTHER, EDIT_OTHER_ALIAS, "levelup", "held_item", "takepokemon", "friendship", "teach",
    "giveallpokemon", "spawnallpokemon", "stopbattle", "querylearnset", "pctake", "pcsearch", "renamebox",
    "freezepokemon", "testpartyslot", "testpcslot", "cobblemon", "teststore", "boxcount", "pokebox", "pokeboxall",
    "healpokemon", "pokeheal", "changewallpaper", "unlockpcboxwallpaper", CLICK_TEXT, "givetm", "giveTM", "technicalmachine",
];
/// ClickTextCommand: runs a callback registered for a clickable chat line.
const CLICK_TEXT: &str = "cobblemonclicktext";

pub fn register(out: &mut Vec<mod_api::Command>) {
    more::register(out);
    tools::register(out);
    let usages: &[(&str, u8)] = &[
        ("pokemonedit <slot:integer> <properties:text>", 2),
        ("pokeedit <slot:integer> <properties:text>", 2),
        ("pokemoneditother <player:player> <slot:integer> <properties:text>", 2),
        ("pokeeditother <player:player> <slot:integer> <properties:text>", 2),
        ("levelup <slot:integer>", 2),
        ("levelup <player:player> <slot:integer>", 2),
        ("held_item <target:player> <slot:integer> <item:item>", 2),
        ("takepokemon <player:player> <slot:integer>", 2),
        ("friendship <slot:integer>", 2),
        ("teach <player:player> <slot:integer> <move:word>", 2),
        ("giveallpokemon [min:integer] [max:integer]", 4),
        ("spawnallpokemon [min:integer] [max:integer]", 4),
        ("stopbattle <player:player>", 2),
        ("querylearnset <player:player> <slot:integer> <move:word>", 2),
        ("pctake <player:player> <box:integer> <slot:integer>", 2),
        ("pcsearch <properties:text>", 2),
        ("pcsearch other <other:player> <properties:text>", 2),
        ("renamebox <player:player> <box:integer> <name:text>", 2),
        ("freezepokemon [seconds:number]", 2),
        ("testpartyslot <player:player> <slot:integer> <properties:text>", 2),
        ("testpcslot <player:player> <box:integer> <slot:integer> <properties:text>", 2),
        ("cobblemon info", 0),
        ("cobblemon bugreport", 0),
        ("teststore <player:player> <store:word> <properties:text>", 2),
        ("boxcount query <player:player>", 2),
        ("boxcount add <player:player> <amount:integer>", 2),
        ("boxcount remove <player:player> <amount:integer>", 2),
        ("boxcount set <player:player> <amount:integer>", 2),
        ("pokebox <player:player> <slot:integer>", 2),
        ("pokebox <player:player> <slot:integer> <box:integer>", 2),
        ("pokeboxall <player:player>", 2),
        ("pokeboxall <player:player> <box:integer>", 2),
        ("healpokemon", 2),
        ("healpokemon <player:player>", 2),
        ("pokeheal", 2),
        ("pokeheal <player:player>", 2),
        ("changewallpaper <player:player> <box:integer> <wallpaper:text>", 2),
        ("unlockpcboxwallpaper <player:player> <wallpaper:word>", 2),
        ("unlockpcboxwallpaper <player:player> <wallpaper:word> <playsSound:boolean>", 2),
        ("cobblemonclicktext <callback:text>", 0),
        // GiveTmCommand names it `player`; Horizon tries sibling arguments in name order, so `quantity` must sort
        // before it for `givetm <move> 2` to be a quantity, as Brigadier (declaration order) reads it upstream.
        ("givetm <move:word>", 2),
        ("givetm <move:word> <quantity:integer>", 2),
        ("givetm <move:word> <target:player>", 2),
        ("givetm <move:word> <target:player> <quantity:integer>", 2),
        ("giveTM <move:word>", 2),
        ("giveTM <move:word> <quantity:integer>", 2),
        ("giveTM <move:word> <target:player>", 2),
        ("giveTM <move:word> <target:player> <quantity:integer>", 2),
        ("technicalmachine unlock <players:players> only <TM:word>", 2),
        ("technicalmachine unlock <players:players> all", 2),
        ("technicalmachine lock <players:players> only <TM:word>", 2),
        ("technicalmachine lock <players:players> all", 2),
        ("technicalmachine check <player:player>", 2),
    ];
    for (u, level) in usages {
        out.push(mod_api::Command::op(u, *level));
    }
}

/// Optional feedback and the binary result of a handled command.
struct Done(Option<Text>, bool);

impl Done {
    fn outcome(self) -> Result<Option<Text>, Text> {
        if self.1 {
            Ok(self.0)
        } else {
            // Failed predicates have no feedback of their own. The failure API requires a component.
            Err(self.0.unwrap_or_else(|| Text::literal("")))
        }
    }
}

// shortcut: engine-blocked: run_native_command returns 1 for every successful listener.
// Show the exact count to the invoking player via the normal command feedback channel.
// Keep non-player automation silent and preserve the zero predicate in both cases.
fn store_outcome(count: usize, player_source: bool) -> Done {
    Done(player_source.then(|| lit(count)), count != 0)
}

#[test]
fn store_counts_keep_zero_failure_and_report_multiple_matches_to_players() {
    assert_eq!(store_outcome(0, true).outcome(), Err(lit(0)));
    for count in [1, 2, 36] {
        assert_eq!(store_outcome(count, true).outcome(), Ok(Some(lit(count))));
        assert_eq!(store_outcome(count, false).outcome(), Ok(None));
    }
    assert_eq!(store_outcome(0, false).outcome(), Err(lit("")));
}

fn ok(t: Text) -> Done {
    Done(Some(t), true)
}

fn fail(t: Text) -> Done {
    Done(Some(red(t)), false)
}

fn color(t: Text, c: &str) -> Text {
    let mut s = TextStyle::default();
    s.color = Some(c.into());
    t.with_style(s)
}

fn red(t: Text) -> Text {
    color(t, "red")
}

fn tr(key: &str, args: Vec<Text>) -> Text {
    Text::translate(key, args)
}

fn lit(s: impl ToString) -> Text {
    Text::literal(s.to_string())
}

/// Read literal and translated names from item component NBT, keeping nested siblings.
/// The hover event carries the entire patch, even for other text component types.
fn component_name(tag: &mod_api::Tag, depth: u8) -> Option<Text> {
    use mod_api::Tag;
    if depth >= 32 { return None; }
    match tag {
        Tag::String(s) => Some(lit(s.to_string_lossy())),
        Tag::List(l) => {
            let (first, rest) = l.split_first()?;
            rest.iter().try_fold(component_name(first, depth + 1)?, |t, v| Some(t.append(component_name(v, depth + 1)?)))
        }
        Tag::Compound(c) => {
            let s = |key: &str| match c.get(&key.into()) {
                Some(Tag::String(v)) => Some(v.to_string_lossy().to_string()),
                _ => None,
            };
            let mut text = if let Some(v) = s("text") {
                lit(v)
            } else {
                let args = match c.get(&"with".into()) {
                    Some(Tag::List(values)) => values.iter().map(|a| component_name(a, depth + 1)).collect::<Option<Vec<_>>>()?,
                    _ => vec![],
                };
                tr(&s("translate")?, args)
            };
            if let Some(col) = s("color") { text = color(text, &col); }
            if let Some(Tag::List(extra)) = c.get(&"extra".into()) {
                for v in extra { text = text.append(component_name(v, depth + 1)?); }
            }
            Some(text)
        }
        _ => None,
    }
}

#[test]
fn item_name_supports_custom_nbt_and_limits_depth() {
    use mod_api::{Compound, Tag};
    let mut c = Compound::new();
    c.insert("text".into(), Tag::String("Aurora".into()));
    let name = Tag::Compound(c);
    assert!(component_name(&name, 0).is_some());
    assert!(component_name(&name, 32).is_none());
}

fn player_name(host: &dyn ServerHost, p: &PlayerRef) -> Text {
    lit(p.name(host).unwrap_or_default())
}

pub fn run(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Flow {
    match dispatch(host, source, cmd).outcome() {
        Ok(Some(line)) => { let _ = host.commands().feedback(line); }
        Ok(None) => {}
        Err(message) => {
            // A command error must not turn into a successful result if its text exceeds host limits.
            if host.mod_command_fail(message).is_err() {
                let _ = host.mod_command_fail(Text::literal(""));
            }
        }
    }
    // Both branches handled this command. Continue would let another listener run it.
    Flow::Cancel
}

#[test]
fn command_outcomes_preserve_predicates_and_feedback() {
    assert_eq!(Done(None, false).outcome(), Err(Text::literal("")));
    assert_eq!(Done(None, true).outcome(), Ok(None));
    assert_eq!(fail(lit("invalid slot")).outcome(), Err(red(lit("invalid slot"))));
    assert_eq!(ok(lit("done")).outcome(), Ok(Some(lit("done"))));
}

/// What a clickable line runs (Cobblemon's textClickHandlers closures).
enum ClickAction {
    /// ChangePCBoxesCommand.remove: `amount` boxes off this player's PC, empty ones first.
    RemoveBoxes { player: u128, amount: usize },
}

static CLICKS: Mutex<Vec<(String, ClickAction)>> = Mutex::new(vec![]);

/// MutableComponent.onClick: the line runs `/cobblemonclicktext <id>`, which runs `action` once.
fn on_click(t: Text, action: ClickAction) -> Text {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // A random-looking UUID, as Cobblemon's UUID.randomUUID() keys.
    let id = format!("{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}", party::rand(u32::MAX), n & 0xFFFF, n >> 16 & 0xFFF, party::rand(0xFFF), n);
    CLICKS.lock().unwrap().push((id.clone(), action));
    let mut st = TextStyle::default();
    st.click = Some(TextClick::RunCommand(format!("/{CLICK_TEXT} {id}")));
    t.with_style(st)
}

fn dispatch(host: &mut dyn ServerHost, source: &CommandSource, cmd: &CommandInvocation) -> Done {
    if cmd.literals.first().is_some_and(|l| more::NAMES.contains(&l.as_str())) {
        return more::dispatch(host, source, cmd).unwrap_or(Done(None, false));
    }
    if cmd.literals.first().is_some_and(|l| tools::NAMES.contains(&l.as_str())) {
        return tools::dispatch(host, source, cmd).unwrap_or(Done(None, false));
    }
    let int = |k: &str| match cmd.argument(k) {
        Some(Arg::Integer(n)) => Some(*n),
        _ => None,
    };
    let text = |k: &str| match cmd.argument(k) {
        Some(Arg::String(s)) => s.clone(),
        _ => String::new(),
    };
    let player = |k: &str| match cmd.argument(k) {
        Some(Arg::Player(p)) => Some(p.clone()),
        _ => None,
    };
    let me = match source {
        CommandSource::Player { player, .. } => Some(player.clone()),
        _ => None,
    };
    let lits: Vec<&str> = cmd.literals.iter().map(String::as_str).collect();
    let need_player = || fail(lit("A player must run this."));
    // Brigadier's integer(min, max) bounds, checked here: vanilla's argument.integer.low / .big.
    let bounded = |n: i32, min: i32, max: i32| -> Result<i32, Done> {
        if n < min {
            Err(fail(tr("argument.integer.low", vec![lit(min), lit(n)])))
        } else if n > max {
            Err(fail(tr("argument.integer.big", vec![lit(max), lit(n)])))
        } else {
            Ok(n)
        }
    };
    macro_rules! tryd {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(d) => return d,
            }
        };
    }
    match lits[..] {
        [EDIT | EDIT_ALIAS | EDIT_OTHER | EDIT_OTHER_ALIAS, ..] => {
            let Some(target) = player("player").or(me) else { return need_player() };
            let props = Props::parse(&text("properties")).lookup_ot(&*host);
            let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
            let name = player_name(&*host, &target);
            edit(host, &target, slot, |p| {
                let old = p.name();
                props.apply(p);
                ok(tr("cobblemon.command.pokemonedit", vec![old, name]))
            })
        }
        ["levelup", ..] => {
            let Some(target) = player("player").or(me) else { return need_player() };
            let slot = tryd!(bounded(int("slot").unwrap_or(0), 1, 99)) as usize;
            let slots = party::load_slots(host, target.uuid());
            if slot > slots.len() {
                // Cobblemon's own untranslated lines.
                return fail(lit(format!("Your party only has {} slots.", slots.len())));
            }
            let Some(i) = load_index(&slots, slot - 1) else { return fail(lit(format!("There is no Pokémon in slot {slot}"))) };
            edit(host, &target, i, |p| {
                let next = exp_for(p.exp_group(), (p.level + 1).min(party::MAX_LEVEL()));
                p.add_exp(next.saturating_sub(p.exp));
                Done(None, true)
            })
        }
        ["held_item", ..] => {
            let (Some(target), Some(Arg::Item(stack))) = (player("target"), cmd.argument("item")) else { return Done(None, false) };
            let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
            let id = stack.item().id(&*host).to_string();
            let name = player_name(&*host, &target);
            let patch = stack.components().map(|components| components.as_nbt().clone());
            let label = patch.as_ref().and_then(|c| {
                c.get(&"minecraft:custom_name".into()).or_else(|| c.get(&"minecraft:item_name".into()))
            }).and_then(|v| component_name(v, 0)).unwrap_or_else(|| crate::items::item_name(&*host, &id));
            let mut hover = TextStyle::default();
            hover.hover = Some(TextHover::Item { id, count: 1, components: patch.map(mod_api::Tag::Compound) });
            let display = tr("chat.square_brackets", vec![label]).with_style(hover);
            edit_with_host(host, &target, slot, |p, h| {
                p.hold_stack(h, Some(stack), false);
                let species = tr(&format!("cobblemon.species.{}.name", p.species), vec![]);
                ok(tr("cobblemon.command.held_item", vec![name, species, display]))
            })
        }
        ["takepokemon", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let slot = tryd!(bounded(int("slot").unwrap_or(0), 1, 99)) as usize;
            let slots = party::load_slots(host, target.uuid());
            if slot > slots.len() {
                return fail(lit(format!("Your party only has {} slots.", slots.len())));
            }
            let Some(i) = load_index(&slots, slot - 1) else { return fail(lit(format!("There is no Pokémon in slot {slot}"))) };
            let mut team = party::load(host, target.uuid());
            let p = team.remove(i);
            party::sendout::recall(host, target.uuid(), &p.uuid);
            party::save(host, target.uuid(), &team);
            let name = p.name();
            match me.filter(|m| m.uuid() != target.uuid()) {
                Some(m) => {
                    crate::pc::give(host, m.uuid(), p);
                    ok(lit("You took ").append(name))
                }
                None => ok(name.append(lit(" was removed."))),
            }
        }
        ["friendship", ..] => {
            let Some(target) = me else { return need_player() };
            let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
            let p = &party::load(host, target.uuid())[slot];
            ok(tr("cobblemon.command.friendship", vec![p.name(), lit(p.friendship)]))
        }
        ["teach", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
            let mv = tryd!(move_arg(&text("move")));
            let name = player_name(&*host, &target);
            // TEACH_BYPASS_LEARNSET (level 2): without it, the form's learnset (LearnsetQuery.ANY) must have the move.
            let bypass = source.permission().level() >= 2;
            let line = edit(host, &target, slot, |p| {
                if !bypass && !crate::npc::pokemon_fns::can_learn_any(p, &mv) {
                    return fail(tr("cobblemon.command.teach.cant_learn", vec![p.name(), move_name(&mv)]));
                }
                if p.moves.iter().any(|m| m.id == mv) || p.benched.contains(&mv) {
                    return fail(tr("cobblemon.command.teach.already_knows", vec![p.name(), move_name(&mv)]));
                }
                if p.moves.len() < 4 {
                    let pp = move_data(&mv).map_or(10, |d| d.pp);
                    p.moves.push(MoveSlot { id: mv.clone(), pp, max_pp: pp });
                } else {
                    p.benched.push(mv.clone());
                }
                ok(tr("cobblemon.command.teach", vec![p.name(), name, move_name(&mv)]))
            });
            if line.1 && me.is_none_or(|m| m.uuid() != target.uuid()) {
                if let Some(t) = &line.0 {
                    let _ = target.tell(host, t.clone());
                }
            }
            line
        }
        [l @ ("giveallpokemon" | "spawnallpokemon")] => {
            let Some(me) = me else { return need_player() };
            let min = tryd!(bounded(int("min").unwrap_or(1), 1, i32::MAX)) as u32;
            let max = tryd!(bounded(int("max").unwrap_or(i32::MAX), 1, i32::MAX)) as u32;
            let mut all: Vec<(&str, u32)> = crate::species::SPECIES
                .iter()
                .filter_map(|(n, _)| species(n).map(|s| (*n, s.dex)))
                .filter(|(_, dex)| (min..=max).contains(dex))
                .collect();
            all.sort_by_key(|s| s.1);
            if l == "giveallpokemon" {
                // getOverflowPC + PCStore.add straight, without the overflow messages.
                let mons: Vec<Pokemon> = all.iter().filter_map(|(n, _)| Pokemon::new(n, 10)).collect();
                let Some(()) = crate::pc::try_with(&*host, me.uuid(), |pc| {
                    mons.into_iter().for_each(|p| _ = pc.add(p));
                    ((), true)
                }) else { return fail(crate::pc::unavailable()) };
                crate::pc::sync(host, me.uuid(), None);
            } else {
                let (Some(pos), Some(level)) = (me.entity().position(&*host), me.entity().level(&*host)) else { return Done(None, true) };
                for (n, _) in all {
                    let Some(mon) = Pokemon::new(n, 10) else { continue };
                    if let Some(e) = level.spawn_mob(host, &format!("cobblemon:{n}"), pos, SpawnReason::Command) {
                        party::entity_save(host, e.id(), &mon);
                    }
                }
            }
            Done(None, true)
        }
        ["stopbattle", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            Done(None, crate::battle::wild::stop(target.uuid()))
        }
        ["querylearnset", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
            let mv = tryd!(move_arg(&text("move")));
            let p = &party::load(host, target.uuid())[slot];
            Done(None, crate::npc::pokemon_fns::can_learn_any(p, &mv))
        }
        ["testpartyslot", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let slot = tryd!(bounded(int("slot").unwrap_or(0), 1, 6)) as usize;
            let props = Props::parse(&text("properties"));
            let slots = party::load_slots(host, target.uuid());
            Done(None, slots.get(slot - 1).and_then(Option::as_ref).is_some_and(|p| props.matches(p)))
        }
        ["testpcslot", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let b = tryd!(bounded(int("box").unwrap_or(0), 1, crate::pc::BOXES as i32)) as usize;
            let s = tryd!(bounded(int("slot").unwrap_or(0), 1, crate::pc::PER_BOX as i32)) as usize;
            let props = Props::parse(&text("properties"));
            let hit = crate::pc::with(&*host, target.uuid(), |pc| {
                (pc.boxes.get(b - 1).and_then(|bx| bx.slots[s - 1].as_ref()).is_some_and(|p| props.matches(p)), false)
            });
            Done(None, hit)
        }
        ["pctake", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let b = tryd!(bounded(int("box").unwrap_or(0), 1, i32::MAX)) as usize;
            let s = tryd!(bounded(int("slot").unwrap_or(0), 1, crate::pc::PER_BOX as i32)) as usize;
            if crate::battle::wild::in_battle(target.uuid()) {
                return fail(tr("cobblemon.pc.inbattle", vec![]));
            }
            let Some(taken) = crate::pc::try_with(&*host, target.uuid(), |pc| {
                if b > pc.boxes.len() {
                    return (Err(pc.boxes.len()), false);
                }
                let p = pc.boxes[b - 1].slots[s - 1].take();
                let changed = p.is_some();
                (Ok(p), changed)
            }) else { return fail(crate::pc::unavailable()) };
            let p = match taken {
                Err(count) => return fail(tr("cobblemon.command.pctake.too_many_boxes", vec![lit(count)])),
                Ok(None) => return fail(tr("cobblemon.command.pctake.no_pokemon", vec![lit(b), lit(s)])),
                Ok(Some(p)) => p,
            };
            crate::pc::sync(host, target.uuid(), None);
            let name = p.name();
            match me.filter(|m| m.uuid() != target.uuid()) {
                Some(m) => {
                    crate::pc::give(host, m.uuid(), p);
                    ok(tr("cobblemon.command.pctake.taken_other", vec![name, player_name(&*host, &target)]))
                }
                // pctake.removed has no lang entry in Cobblemon either: the key shows as is.
                None => ok(tr("cobblemon.command.pctake.removed", vec![name, lit(b), lit(s)])),
            }
        }
        ["pcsearch", ..] => {
            let Some(target) = player("other").or(me) else { return need_player() };
            if crate::battle::wild::in_battle(target.uuid()) {
                return fail(tr("cobblemon.pc.inbattle", vec![]));
            }
            let original = text("properties");
            let props = Props::parse(&original);
            let who = target.name(&*host).unwrap_or_default();
            let found: Vec<Text> = crate::pc::with(&*host, target.uuid(), |pc| {
                let mut out = vec![];
                for (b, bx) in pc.boxes.iter().enumerate() {
                    for (s, p) in bx.slots.iter().enumerate() {
                        if let Some(p) = p.as_ref().filter(|p| props.matches(p)) {
                            out.push(search_line(p, &who, b + 1, s + 1));
                        }
                    }
                }
                (out, false)
            });
            if found.is_empty() {
                return ok(tr("cobblemon.command.pcsearch.nomatch", vec![lit(&original), lit(&who)]));
            }
            let _ = host.commands().feedback(tr("cobblemon.command.pcsearch.found", vec![lit(&who)]));
            for line in found {
                let _ = host.commands().feedback(line);
            }
            Done(None, true)
        }
        ["renamebox", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let b = tryd!(bounded(int("box").unwrap_or(0), 1, i32::MAX)) as usize;
            let name = text("name");
            let done = crate::pc::with(&*host, target.uuid(), |pc| match pc.boxes.get_mut(b - 1) {
                Some(bx) => {
                    bx.name = Some(name);
                    (true, true)
                }
                None => (false, false),
            });
            if !done {
                return fail(tr("cobblemon.command.pokebox.box_does_not_exist", vec![lit(b)]));
            }
            crate::pc::sync(host, target.uuid(), None);
            Done(None, true)
        }
        ["freezepokemon", ..] => {
            let Some(me) = me else { return need_player() };
            let seconds = match cmd.argument("seconds") {
                Some(Arg::Number(n)) => *n as f32,
                _ => 0.0,
            };
            if seconds < -1.0 {
                return fail(tr("argument.float.low", vec![lit(-1.0f32), lit(seconds)]));
            }
            let Some(entity) = traced_pokemon(&*host, me.entity()) else {
                let _ = me.tell(host, red(tr("cobblemon.command.freezepokemon.non_pokemon", vec![])));
                return Done(None, true);
            };
            crate::render::set_freeze(host, entity, if seconds >= 0.0 { seconds } else { -1.0 });
            Done(None, true)
        }
        ["cobblemon", "info"] => ok(info()),
        ["cobblemon", "bugreport"] => {
            // The client opens the report screen (crate::bug_report).
            let Some(me) = me else { return need_player() };
            if let Some(p) = host.player(me.uuid()) {
                let _ = p.send_payload(host, &mod_api::PayloadId(crate::bug_report::OPEN.into()), mod_api::PayloadBytes(vec![]));
            }
            Done(None, true)
        }
        [CLICK_TEXT, ..] => {
            let id = text("callback");
            let action = {
                let mut clicks = CLICKS.lock().unwrap();
                clicks.iter().position(|(k, _)| *k == id).map(|i| clicks.remove(i).1)
            };
            if let Some(ClickAction::RemoveBoxes { player, amount }) = action {
                if let Some(p) = host.player(player) {
                    return remove_boxes(host, &p, amount);
                }
            }
            Done(None, true)
        }
        ["givetm" | "giveTM", ..] => {
            let Some(target) = player("target").or(me) else { return need_player() };
            let mv = tryd!(move_arg(&text("move")));
            let quantity = tryd!(bounded(int("quantity").unwrap_or(1), 1, 2304)) as u32;
            crate::items::tm::give(host, target.clone(), &mv, quantity);
            // GiveTmCommand's own untranslated line, with the move's display name.
            let line = lit(format!("Gave {quantity} TM ")).append(move_name(&mv)).append(lit(" to ")).append(player_name(&*host, &target));
            ok(line)
        }
        ["technicalmachine", verb @ ("unlock" | "lock"), ..] => {
            let players = match cmd.argument("players") {
                Some(Arg::Players(ps)) => ps.clone(),
                _ => return Done(None, false),
            };
            let ids: Vec<String> = if lits.contains(&"all") {
                crate::items::tm::all().iter().map(|t| format!("cobblemon:{}", t.id)).collect()
            } else {
                match crate::items::tm::by_id(&text("TM")) {
                    Some(t) => vec![format!("cobblemon:{}", t.id)],
                    None => return fail(tr("cobblemon.command.technicalmachine.invalid-tm", vec![])),
                }
            };
            for p in &players {
                crate::items::tm::set_learned(host, p.uuid(), &ids, verb == "unlock");
            }
            let who = if players.len() == 1 { players[0].name(&*host).unwrap_or_default() } else { format!("{} players", players.len()) };
            let done = if verb == "unlock" { "Unlocked" } else { "Locked" };
            let what = if ids.len() == 1 && !lits.contains(&"all") { format!("TM {}", ids[0]) } else { format!("{} TMs", ids.len()) };
            ok(lit(format!("{done} {what} for {who}")))
        }
        ["technicalmachine", "check", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let mut ids: Vec<String> = party::load(host, target.uuid()).iter().flat_map(crate::items::tm::learnable_from).collect();
            ids.extend(crate::pc::with(&*host, target.uuid(), |pc| {
                (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).flat_map(crate::items::tm::learnable_from).collect::<Vec<_>>(), false)
            }));
            ids.sort();
            ids.dedup();
            crate::items::tm::set_learned(host, target.uuid(), &ids, true);
            let name = target.name(&*host).unwrap_or_default();
            ok(lit(format!("Unlocked {} TMs for {name}", ids.len())))
        }
        ["teststore", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            // PokemonStoreArgumentType: party, pc or all; anything else is the argument's own error.
            let store = text("store").to_lowercase();
            if !["party", "pc", "all"].contains(&store.as_str()) {
                return fail(tr("argument.enum.invalid", vec![lit(&store)]));
            }
            let props = Props::parse(&text("properties"));
            let mut count = 0;
            if store != "pc" {
                count += party::load(host, target.uuid()).iter().filter(|p| props.matches(p)).count();
            }
            if store != "party" {
                let Some(pc_count) = crate::pc::try_with(&*host, target.uuid(), |pc| {
                    (pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).filter(|p| props.matches(p)).count(), false)
                }) else {
                    return fail(crate::pc::unavailable());
                };
                count += pc_count;
            }
            store_outcome(count, matches!(source, CommandSource::Player { .. }))
        }
        ["boxcount", verb, ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let name = player_name(&*host, &target);
            let uuid = target.uuid();
            let Some(len) = crate::pc::try_with(&*host, uuid, |pc| (pc.boxes.len(), false)) else {
                return fail(crate::pc::unavailable());
            };
            if verb == "query" {
                return ok(tr("cobblemon.command.boxcount", vec![name, lit(len)]));
            }
            let amount = tryd!(bounded(int("amount").unwrap_or(0), 1, 1000)) as usize;
            match verb {
                "add" => set_boxes(host, &target, len + amount),
                "remove" if amount >= len => {
                    fail(tr("cobblemon.command.changeboxcount.removing_too_many_boxes", vec![name, lit(len)]))
                }
                "remove" => {
                    let empty = crate::pc::with(&*host, uuid, |pc| (pc.empty_boxes().len(), false));
                    if empty >= amount { remove_boxes(host, &target, amount) } else { not_empty(uuid, amount) }
                }
                _ if amount < len => {
                    let empty = crate::pc::with(&*host, uuid, |pc| (pc.empty_boxes().len(), false));
                    let delete = len - amount;
                    // ChangePCBoxesCommand.executeSet asks even when exactly enough boxes are empty.
                    if empty <= delete { not_empty(uuid, delete) } else { remove_boxes(host, &target, delete) }
                }
                _ => set_boxes(host, &target, amount),
            }
        }
        [l @ ("pokebox" | "pokeboxall"), ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let team = party::load(host, target.uuid());
            let mons: Vec<Pokemon> = if l == "pokebox" {
                let slot = tryd!(party_slot(host, &target, int("slot").unwrap_or(0)));
                vec![team[slot].clone()]
            } else {
                team.clone()
            };
            let b = match int("box") {
                Some(n) => Some(tryd!(bounded(n, 1, i32::MAX)) as usize),
                None => None,
            };
            pokebox(host, &target, mons, b)
        }
        ["healpokemon" | "pokeheal", ..] => {
            let Some(target) = player("player").or(me) else { return need_player() };
            if crate::battle::wild::in_battle(target.uuid()) {
                return fail(tr("cobblemon.command.pokeheal.in_battle", vec![]));
            }
            let mut team = party::load(host, target.uuid());
            team.iter_mut().for_each(Pokemon::heal);
            party::save(host, target.uuid(), &team);
            ok(tr("cobblemon.command.healpokemon.heal", vec![player_name(&*host, &target)]))
        }
        ["changewallpaper", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let b = tryd!(bounded(int("box").unwrap_or(0), 1, i32::MAX)) as usize;
            let wallpaper = text("wallpaper");
            if crate::pc::with(&*host, target.uuid(), |pc| (pc.boxes.len(), false)) < b {
                return fail(tr("cobblemon.command.pokebox.box_does_not_exist", vec![lit(b)]));
            }
            // ResourceLocation.tryParse; Cobblemon 1.8.4 never fills its per-player wallpaper list, so any id goes.
            let Some(id) = parse_location(&wallpaper) else {
                return fail(tr("cobblemon.command.changewallpaper.wallpaper_does_not_exist", vec![lit("null")]));
            };
            crate::pc::with(&*host, target.uuid(), |pc| {
                pc.boxes[b - 1].wallpaper = id;
                ((), true)
            });
            crate::pc::sync(host, target.uuid(), None);
            Done(None, true)
        }
        ["unlockpcboxwallpaper", ..] => {
            let Some(target) = player("player") else { return Done(None, false) };
            let id = text("wallpaper");
            if crate::pc::unlockable_wallpaper(&id).is_none() {
                // UnlockablePCBoxWallpaperArgumentType's refusal.
                return fail(tr("cobblemon.command.unlockablepcboxwallpaper.invalid-wallpaper", vec![]));
            }
            let full = if id.contains(':') { id.clone() } else { format!("cobblemon:{id}") };
            let sound = !matches!(cmd.argument("playsSound"), Some(Arg::Boolean(false)));
            let name = player_name(&*host, &target);
            if !crate::pc::unlock_wallpaper(host, target.uuid(), &id, sound) {
                return fail(tr("cobblemon.command.unlockboxwallpaper.already", vec![name, lit(&full)]));
            }
            ok(tr("cobblemon.command.unlockboxwallpaper.success", vec![name, lit(&full)]))
        }
        _ => Done(None, false),
    }
}

/// ChangePCBoxesCommand.set: the PC resized to `count` boxes, its size locked.
fn set_boxes(host: &mut dyn ServerHost, target: &PlayerRef, count: usize) -> Done {
    let n = crate::pc::with(&*host, target.uuid(), |pc| {
        pc.resize(count, true);
        (pc.boxes.len(), true)
    });
    crate::pc::sync(host, target.uuid(), None);
    ok(color(tr("cobblemon.command.changeboxcount", vec![player_name(&*host, target), lit(n)]), "green"))
}

/// ChangePCBoxesCommand.remove: the last `amount` empty boxes, or every empty box and then the last boxes.
fn remove_boxes(host: &mut dyn ServerHost, target: &PlayerRef, amount: usize) -> Done {
    let n = crate::pc::with(&*host, target.uuid(), |pc| {
        let empty = pc.empty_boxes();
        let len = pc.boxes.len();
        let gone: Vec<usize> = if amount <= empty.len() {
            empty[empty.len() - amount..].to_vec()
        } else {
            empty.iter().copied().chain(len.saturating_sub(amount - empty.len())..len).collect()
        };
        // At least one box stays (PCStore.resize refuses zero).
        if gone.len() < len {
            pc.remove_boxes(&gone, true);
        }
        (pc.boxes.len(), true)
    });
    crate::pc::sync(host, target.uuid(), None);
    ok(color(tr("cobblemon.command.changeboxcount", vec![player_name(&*host, target), lit(n)]), "green"))
}

/// Not enough empty boxes: the warning, with the clickable force removal.
fn not_empty(player: u128, amount: usize) -> Done {
    let force = on_click(color(tr("cobblemon.command.changeboxcount.force_remove", vec![]), "gray"), ClickAction::RemoveBoxes { player, amount });
    Done(Some(red(tr("cobblemon.command.changeboxcount.removing_not_empty_box", vec![])).append(lit("\n")).append(force)), false)
}

/// PokeboxCommand.execute: these party Pokémon (last first) into the PC, or into box `b` (1-based).
fn pokebox(host: &mut dyn ServerHost, target: &PlayerRef, mons: Vec<Pokemon>, b: Option<usize>) -> Done {
    let uuid = target.uuid();
    if let Some(b) = b {
        let free = crate::pc::with(&*host, uuid, |pc| (pc.boxes.get(b - 1).map(|bx| bx.slots.iter().filter(|s| s.is_none()).count()), false));
        match free {
            None => return fail(tr("cobblemon.command.pokebox.box_does_not_exist", vec![lit(b)])),
            Some(n) if n < mons.len() => return fail(tr("cobblemon.command.pokebox.box_is_full", vec![lit(b)])),
            _ => {}
        }
    }
    let mut result = Done(None, true);
    for p in mons.into_iter().rev() {
        let mut team = party::load(host, uuid);
        if crate::config::settings().preventCompletePartyDeposit && team.len() == 1 {
            result = Done(Some(red(tr("cobblemon.command.pokebox.last_pokemon", vec![]))), false);
            break;
        }
        let placed = crate::pc::with(&*host, uuid, |pc| {
            let at = match b {
                None => pc.boxes.iter().enumerate().find_map(|(i, bx)| bx.slots.iter().position(Option::is_none).map(|s| (i, s))),
                Some(b) => pc.boxes[b - 1].slots.iter().position(Option::is_none).map(|s| (b - 1, s)),
            };
            match at {
                Some((i, s)) => {
                    pc.boxes[i].slots[s] = Some(p.clone());
                    (true, true)
                }
                None => (false, false),
            }
        });
        if !placed {
            let err = match b {
                None => tr("cobblemon.command.pokebox.storage_is_full", vec![]),
                Some(b) => tr("cobblemon.command.pokebox.box_is_full", vec![lit(b)]),
            };
            result = fail(err);
            break;
        }
        team.retain(|t| t.uuid != p.uuid);
        party::sendout::recall(host, uuid, &p.uuid);
        party::save(host, uuid, &team);
    }
    crate::pc::sync(host, uuid, None);
    result
}

/// ResourceLocation.tryParse: `namespace:path` (minecraft by default) with the allowed characters.
fn parse_location(s: &str) -> Option<String> {
    let (ns, path) = s.split_once(':').unwrap_or(("minecraft", s));
    let ok_ns = ns.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'));
    let ok_path = path.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'));
    (ok_ns && ok_path).then(|| format!("{ns}:{path}"))
}

/// PartySlotArgumentType: 1..6 and a Pokémon in that slot (party.get(slot - 1)); its index in party::load.
fn party_slot(host: &mut dyn ServerHost, target: &PlayerRef, slot: i32) -> Result<usize, Done> {
    let slots = party::load_slots(host, target.uuid());
    let at = usize::try_from(slot - 1).ok().filter(|_| slot <= party::PARTY_SIZE as i32);
    at.and_then(|s| load_index(&slots, s)).ok_or_else(|| fail(tr("cobblemon.command.general.invalid-party-slot", vec![lit(slot)])))
}

/// The index in party::load (the compact list) of the Pokémon in slot `s`, if one is there.
fn load_index(slots: &[Option<Pokemon>], s: usize) -> Option<usize> {
    slots.get(s)?.as_ref()?;
    Some(slots[..s].iter().flatten().count())
}

/// Changes one party Pokémon and saves the party when `f` succeeds.
fn edit(host: &mut dyn ServerHost, target: &PlayerRef, slot: usize, f: impl FnOnce(&mut Pokemon) -> Done) -> Done {
    edit_with_host(host, target, slot, |p, _| f(p))
}

fn edit_with_host(host: &mut dyn ServerHost, target: &PlayerRef, slot: usize, f: impl FnOnce(&mut Pokemon, &dyn mod_api::Host) -> Done) -> Done {
    let mut team = party::load(host, target.uuid());
    let Some(p) = team.get_mut(slot) else { return fail(lit(format!("There is no Pokémon in slot {}", slot + 1))) };
    let before = p.clone();
    let done = f(p, &*host);
    if team[slot] != before {
        party::save(host, target.uuid(), &team);
    }
    done
}

/// MoveArgumentType: a Showdown move id.
fn move_arg(s: &str) -> Result<String, Done> {
    let id = s.to_lowercase();
    if move_data(&id).is_some() { Ok(id) } else { Err(fail(tr("cobblemon.command.pokespawn.invalid-move", vec![lit(s)]))) }
}

fn move_name(m: &str) -> Text {
    tr(&format!("cobblemon.move.{m}"), vec![])
}

/// A PokemonEntity: a `cobblemon:<species>` entity.
fn is_pokemon(host: &dyn ServerHost, entity: u32) -> bool {
    let Some(kind) = host.entity(entity).and_then(|e| e.kind(host)).map(|k| k.id(host).to_string()) else { return false };
    kind.strip_prefix("cobblemon:").is_some_and(|s| species(s).is_some())
}

/// traceFirstEntityCollision with no block collision (collideBlock null): the nearest entity within 10 blocks of
/// the eyes that `keep` accepts, through blocks; `p` itself is skipped.
fn traced_through(host: &dyn ServerHost, p: mod_api::EntityRef, keep: impl Fn(&dyn ServerHost, mod_api::EntityRef) -> bool) -> Option<u32> {
    const RANGE: f64 = 10.0;
    let (eye, dir, level) = (p.eye_position(host)?, p.view_vector(host)?, p.level(host)?);
    let to = std::array::from_fn(|i| eye[i] + dir[i] * RANGE);
    let hits = level.ray_trace_entities(host, eye, to, 0.0, Some(p))?;
    hits.iter().find(|h| keep(host, h.entity)).map(|h| h.entity.id())
}

/// traceFirstEntityCollision(PokemonEntity) within 10 blocks of the eyes, stopped by blocks.
fn traced_pokemon(host: &dyn ServerHost, p: mod_api::EntityRef) -> Option<u32> {
    const RANGE: f64 = 10.0;
    let (eye, dir, level) = (p.eye_position(host)?, p.view_vector(host)?, p.level(host)?);
    let block = p.pick(host, RANGE)?;
    let to = if block.miss { std::array::from_fn(|i| eye[i] + dir[i] * RANGE) } else { block.location };
    let hits = level.ray_trace_entities(host, eye, to, 0.0, Some(p))?;
    hits.iter().find_map(|h| {
        let kind = h.entity.kind(host)?.id(host).to_string();
        species(kind.strip_prefix("cobblemon:")?).map(|_| h.entity.id())
    })
}

/// One PcSearchCommand result: name and level with the details on hover, then the clickable location.
fn search_line(p: &Pokemon, who: &str, b: usize, s: usize) -> Text {
    let field = |label: &str, value: Text| color(tr(label, vec![]).append(lit(": ")).append(color(value, "yellow")), "aqua");
    let stats = |v: &[u32; 6]| format!("{}/{}/{}/{}/{}/{}", v[0], v[1], v[2], v[5], v[3], v[4]); // HP/Atk/Def/Spe/SpA/SpD
    let level = || tr("cobblemon.label.lv", vec![lit(p.level)]);
    let gender = match p.gender.as_str() {
        "M" => "male",
        "F" => "female",
        _ => "genderless",
    };
    let mut hover = lit("")
        .append(field("cobblemon.ui.info.species", p.name()))
        .append(lit(" "))
        .append(level())
        .append(lit("\n"))
        .append(field("cobblemon.ui.info.gender", tr(&format!("cobblemon.gender.{gender}"), vec![])))
        .append(lit("\n"))
        .append(field("cobblemon.ui.info.nature", tr(&format!("cobblemon.nature.{}", p.effective_nature()), vec![])))
        .append(lit("\n"))
        .append(field("cobblemon.ui.info.ability", tr(&format!("cobblemon.ability.{}", p.ability), vec![])))
        .append(lit("\n"))
        .append(color(tr("cobblemon.ui.stats.ivs", vec![]).append(lit(": ")).append(color(lit(stats(&p.ivs)), "yellow")), "aqua"))
        .append(lit("\n"))
        .append(color(tr("cobblemon.ui.stats.evs", vec![]).append(lit(": ")).append(color(lit(stats(&p.evs)), "yellow")), "aqua"));
    if p.shiny {
        hover = hover.append(lit("\n")).append(color(tr("cobblemon.command.pcsearch.tooltip.shiny", vec![]), "gold"));
    }
    let mut base = TextStyle::default();
    base.color = Some("yellow".into());
    base.hover = Some(TextHover::Text(Box::new(hover)));
    let mut loc = TextStyle::default();
    loc.color = Some("green".into());
    loc.hover = Some(TextHover::Text(Box::new(tr("cobblemon.command.pcsearch.takepokemon", vec![]))));
    loc.click = Some(TextClick::SuggestCommand(format!("/pctake {who} {b} {s}")));
    tr("cobblemon.command.pcsearch.entry", vec![p.name(), level()])
        .with_style(base)
        .append(tr("cobblemon.command.pcsearch.location", vec![lit(b), lit(s)]).with_style(loc))
}

/// CobblemonInfoCommand with CobblemonBuildDetails of the ported release.
fn info() -> Text {
    const COMMIT: &str = "b79dbcca802e10fb7eda89c568a874f7891a2d28";
    let gray = |s: &str| color(lit(s), "gray");
    let link = format!("https://gitlab.com/cable-mc/cobblemon/-/commit/{COMMIT}");
    let mut commit = TextStyle::default();
    commit.hover = Some(TextHover::Text(Box::new(lit(&link))));
    commit.click = Some(TextClick::OpenUrl(link));
    lit("")
        .append(color(lit("Cobblemon Build Details"), "#DEDE00"))
        .append(lit("\n  ")).append(gray("Version:")).append(lit(" 1.8.4"))
        .append(lit("\n  ")).append(gray("Is Snapshot:")).append(lit(" ")).append(color(lit("No"), "#C74242"))
        .append(lit("\n  ")).append(gray("Git Commit:")).append(lit(" ")).append(lit(&COMMIT[..8]).with_style(commit))
        .append(lit("\n  ")).append(gray("Branch:")).append(lit(" main"))
}

#[cfg(test)]
#[test]
fn properties() {
    let mut p = party::parse_properties("bulbasaur level=5").unwrap();
    let props = Props::parse("bulbasaur level=5");
    assert!(props.matches(&p));
    assert!(!Props::parse("charmander").matches(&p));
    assert!(!Props::parse("level=6").matches(&p));
    p.hp = p.max_hp() / 2;
    Props::parse("ivysaur level=30 shiny").apply(&mut p);
    assert_eq!((p.species.as_str(), p.level, p.shiny, p.exp), ("ivysaur", 30, true, exp_for("medium_slow", 30)));
    assert!(p.hp > 0 && p.hp <= p.max_hp());
    let can = |props: &str, m: &str| crate::npc::pokemon_fns::can_learn_any(&Props::parse(props).create().unwrap(), m);
    assert!(can("bulbasaur", "tackle") && can("bulbasaur", "swordsdance") && !can("bulbasaur", "flamethrower"));
    // the form's learnset: Alolan Vulpix learns Blizzard, Kantonian Vulpix doesn't
    assert!(can("vulpix alolan", "blizzard") && !can("vulpix", "blizzard"));
}

#[cfg(test)]
#[test]
fn party_slot_to_load_index() {
    let m = |s: &str| Some(Pokemon::new(s, 5).unwrap());
    let slots = [m("bulbasaur"), None, m("eevee"), None, None, m("pikachu")];
    let got: Vec<_> = (0..7).map(|s| load_index(&slots, s)).collect();
    assert_eq!(got, [Some(0), None, Some(1), None, None, Some(2), None]);
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("commands::CLICKS", CLICKS.lock().map_or(0, |g| g.len())));
}
