//! CobbledStarterHandler, the starter fields of GeneralPlayerData and OpenStarterScreenCommand, with the default
//! StarterConfig categories (allowStarterOnJoin and promptStarterOnceOnly on).
pub mod client;

use std::sync::Mutex;

use mod_api::{AttachmentCodec, AttachmentType, CommandArgumentValue, CommandInvocation, Compound, Holder, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Tag, Text};
use serde_json::json;

use crate::battle::ui::style;
use crate::party;

/// S→C: `{prompt, locked, selected, open, party_tutorial}` (ClientGeneralPlayerData's starter fields and
/// partySelectTutorialDone; `open` is OpenStarterUIPacket).
pub const SYNC: &str = "cobblemon:starter";
/// C→S: `request` (RequestStarterScreenPacket), `select <category> <index>` (SelectStarterPacket) or `party_tutorial`
/// (PartyTutorialPacket).
pub const ACTION: &str = "cobblemon:starter_action";
pub const COMMAND: &str = "openstarterscreen";

pub(crate) struct Category {
    pub name: &'static str,
    /// The `cobblemon.starterselection.category.<key>` lang key.
    pub key: &'static str,
    pub pokemon: &'static [&'static str],
    pub random: bool,
}

const fn cat(name: &'static str, key: &'static str, pokemon: &'static [&'static str]) -> Category {
    Category { name, key, pokemon, random: false }
}

/// StarterConfig.starters (data packs add none: Cobblemon ships no data/cobblemon/starters).
pub(crate) const CATEGORIES: &[Category] = &[
    cat("Kanto", "kanto", &["bulbasaur level=10", "charmander level=10", "squirtle level=10"]),
    cat("Johto", "johto", &["chikorita level=10", "cyndaquil level=10", "totodile level=10"]),
    cat("Hoenn", "hoenn", &["treecko level=10", "torchic level=10", "mudkip level=10"]),
    cat("Sinnoh", "sinnoh", &["turtwig level=10", "chimchar level=10", "piplup level=10"]),
    cat("Unova", "unova", &["snivy level=10", "tepig level=10", "oshawott level=10"]),
    cat("Kalos", "kalos", &["chespin level=10", "fennekin level=10", "froakie level=10"]),
    cat("Alola", "alola", &["rowlet level=10", "litten level=10", "popplio level=10"]),
    cat("Galar", "galar", &["grookey level=10", "scorbunny level=10", "sobble level=10"]),
    cat("Hisui Bias", "hisui_bias", &["rowlet region_bias=hisui level=10 pokeball=ancient_poke_ball", "cyndaquil region_bias=hisui level=10 pokeball=ancient_poke_ball", "oshawott region_bias=hisui level=10 pokeball=ancient_poke_ball"]),
    cat("Paldea", "paldea", &["sprigatito level=10", "fuecoco level=10", "quaxly level=10"]),
    Category { name: "Special", key: "special", pokemon: &["pikachu level=10", "eevee level=10"], random: true },
];

static DATA: AttachmentType<Compound> = AttachmentType {
    namespace: "cobblemon",
    name: "starter",
    default: Compound::new,
    codec: Some(AttachmentCodec { encode: |c| Ok(c.clone()), decode: |c| Ok(c.clone()) }),
    copy_on_death: true,
    sync: false,
};

enum Job {
    Request(u128),
    Select(u128, String, usize),
    Tutorial(u128),
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(vec![]);

pub struct ActionHandler;

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, ctx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = ctx.player() else { return Ok(()) };
        let text = String::from_utf8_lossy(&payload.0);
        // The category name may hold spaces ("Hisui Bias"): the index is the last word.
        let job = match text.split_once(' ') {
            None if text == "request" => Some(Job::Request(player.uuid())),
            None if text == "party_tutorial" => Some(Job::Tutorial(player.uuid())),
            Some(("select", rest)) => rest.rsplit_once(' ').and_then(|(c, i)| Some(Job::Select(player.uuid(), c.into(), i.parse().ok()?))),
            _ => None,
        };
        JOBS.lock().unwrap().extend(job);
        Ok(())
    }
}

fn data(host: &mut dyn ServerHost, player: u128) -> Compound {
    DATA.get_existing(host, Holder::Player(player)).ok().flatten().unwrap_or_default()
}

fn flag(c: &Compound, k: &str) -> bool {
    matches!(c.get(&k.into()), Some(Tag::Byte(1)))
}

/// GeneralPlayerData.starterSelected and starterUUID.
pub fn chosen(host: &mut dyn ServerHost, player: u128) -> (bool, Option<String>) {
    let c = data(host, player);
    let uuid = match c.get(&"uuid".into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    };
    (flag(&c, "selected"), uuid)
}

/// GeneralPlayerData.battleTheme (q.player.set_battle_theme): the music this player's PvP opponents hear.
pub fn battle_theme(host: &mut dyn ServerHost, player: u128) -> Option<String> {
    match data(host, player).get(&"battleTheme".into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

pub fn set_battle_theme(host: &mut dyn ServerHost, player: u128, id: &str) {
    set(host, player, |c| _ = c.insert("battleTheme".into(), Tag::String(id.into())));
}

fn set(host: &mut dyn ServerHost, player: u128, f: impl FnOnce(&mut Compound)) {
    let mut c = data(host, player);
    f(&mut c);
    if let Err(e) = DATA.set(host, Holder::Player(player), c) {
        eprintln!("[cobblemon] starter data not saved: {e:?}");
    }
}

/// GeneralPlayerData.sendToPlayer, plus OpenStarterUIPacket when `open`.
fn send(host: &mut dyn ServerHost, player: u128, open: bool) {
    let c = data(host, player);
    let v = json!({ "prompt": !flag(&c, "prompted"), "locked": flag(&c, "locked"), "selected": flag(&c, "selected"), "open": open, "party_tutorial": flag(&c, "party_tutorial") });
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(v.to_string().into_bytes()));
    }
}

fn say(host: &mut dyn ServerHost, player: u128, key: &str) {
    if let Some(p) = host.player(player) {
        let _ = p.action_bar(host, Text::translate(format!("cobblemon.ui.starter.{key}"), vec![]).with_style(style(false, false, Some("red"))));
    }
}

pub fn logged_in(host: &mut dyn ServerHost, player: u128) {
    send(host, player, false);
}

/// requestStarterChoice.
fn request(host: &mut dyn ServerHost, player: u128) {
    let c = data(host, player);
    if flag(&c, "selected") {
        send(host, player, false);
        say(host, player, "alreadyselected");
    } else if flag(&c, "locked") {
        say(host, player, "cannotchoose");
    } else {
        set(host, player, |c| _ = c.insert("prompted".into(), Tag::Byte(1)));
        send(host, player, true);
    }
}

/// The properties `index` picks in `category`: the category's own, or at index == size a random one from every
/// category.
fn pick(category: &str, index: usize, roll: impl FnOnce(u32) -> u32) -> Option<&'static str> {
    let cat = CATEGORIES.iter().find(|c| c.name == category)?;
    if index < cat.pokemon.len() {
        return Some(cat.pokemon[index]);
    }
    // Cobblemon accepts index == size in any category, random flag or not.
    if index > cat.pokemon.len() {
        return None;
    }
    let all: Vec<&str> = CATEGORIES.iter().flat_map(|c| c.pokemon.iter().copied()).collect();
    Some(all[roll(all.len() as u32) as usize])
}

/// chooseStarter.
fn choose(host: &mut dyn ServerHost, player: u128, category: &str, index: usize) {
    let c = data(host, player);
    if flag(&c, "selected") {
        return say(host, player, "alreadyselected");
    } else if flag(&c, "locked") {
        return say(host, player, "cannotchoose");
    }
    let Some(mut p) = pick(category, index, party::rand).and_then(party::parse_properties) else { return };
    if crate::gamerules::of_player(&*host, player, crate::gamerules::DO_SHINY_STARTERS, false) {
        p.shiny = true;
    }
    let (uuid, picked) = (p.uuid.clone(), p.clone());
    crate::pc::give(host, player, p);
    crate::advancements::starter_picked(host, player, &picked);
    set(host, player, |c| {
        c.insert("selected".into(), Tag::Byte(1));
        c.insert("uuid".into(), Tag::String(uuid.as_str().into()));
    });
    send(host, player, false);
}

pub fn tick(host: &mut dyn ServerHost) {
    let jobs = std::mem::take(&mut *JOBS.lock().unwrap());
    for job in jobs {
        match job {
            Job::Request(p) => request(host, p),
            Job::Select(p, c, i) => choose(host, p, &c, i),
            // PartyTutorialPacketHandler
            Job::Tutorial(p) => if !flag(&data(host, p), "party_tutorial") {
                set(host, p, |c| _ = c.insert("party_tutorial".into(), Tag::Byte(1)));
                send(host, p, false);
            },
        }
    }
}

/// PokemonRestartCommand's starter part: prompted and locked off, selected unless `reset_starters`, then re-sent.
pub fn restart(host: &mut dyn ServerHost, player: u128, reset_starters: bool) {
    set(host, player, |c| {
        c.insert("prompted".into(), Tag::Byte(0));
        c.insert("locked".into(), Tag::Byte(0));
        c.insert("selected".into(), Tag::Byte(!reset_starters as i8));
    });
    send(host, player, false);
}

/// OpenStarterScreenCommand: None on success (it sends no feedback then).
pub fn run_command(host: &mut dyn ServerHost, command: &CommandInvocation) -> Option<Text> {
    let Some(CommandArgumentValue::Player(target)) = command.argument("player").cloned() else { return None };
    let player = target.uuid();
    if flag(&data(host, player), "selected") {
        let name = Text::literal(target.name(&*host).unwrap_or_default());
        return Some(Text::translate("cobblemon.ui.starter.hasalreadychosen", vec![name]).with_style(style(false, false, Some("red"))));
    }
    set(host, player, |c| {
        c.insert("locked".into(), Tag::Byte(0));
        c.insert("prompted".into(), Tag::Byte(1));
    });
    send(host, player, true);
    None
}

#[cfg(test)]
#[test]
fn picks() {
    assert_eq!(pick("Kanto", 1, |_| 0), Some("charmander level=10"));
    assert_eq!(pick("Kanto", 3, |n| n - 1), Some("eevee level=10"));
    assert_eq!(pick("Kanto", 4, |_| 0), None);
    assert_eq!(pick("Nowhere", 0, |_| 0), None);
    for c in CATEGORIES {
        for p in c.pokemon {
            assert!(party::parse_properties(p).is_some(), "{p}");
        }
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("starter::JOBS", JOBS.lock().map_or(0, |g| g.len())));
}
