//! The player's PC (Cobblemon's PCStore): 30 boxes of 30, kept in `horizon-mod-data/cobblemon/pc/<uuid>.json`,
//! cached here and written on the player's save, every level save and server stop. The PC block, `/pc`,
//! `/clearpc`, the party overflow, and the server half of PCGUI's moves and releases. `/boxcount` resizes it and
//! locks the size; Pokémon of removed boxes go to free slots or the backup store, and come back when it grows.
pub mod block;
pub mod client;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use mod_api::{
    CommandSource, ConfigPath, IPayloadContext, IPayloadHandler, LevelRef, PayloadBytes, PayloadHandleError, PayloadId,
    PlayerRef, ServerHost, Text,
};
use serde_json::{json, Map, Value};

use crate::party::{self, Pokemon};

/// Cobblemon config defaultBoxCount and PCBox.POKEMON_PER_BOX.
pub const BOXES: usize = 30;
pub const PER_BOX: usize = 30;
/// Sâ†’C: the PC's boxes, and whether to open the screen (`open`, `box`, `silent`) or close it (`close`).
pub const SYNC: &str = "cobblemon:pc";
/// Câ†’S: `move <from> <to>`, `release <pos>`, `wallpaper <box> <name> <alt>`, `wallpapers_seen <name>...`, `close`; a position is `p<slot>` or `b<box>.<slot>`.
pub const ACTION: &str = "cobblemon:pc_action";
pub const COMMAND: &str = "pc";
pub const CLEAR: &str = "clearpc";
/// PCBox's wallpaper default; the client draws PCBoxWallpaperRepository's default for it.
const WALLPAPER: &str = "cobblemon:textures/gui/pc/pc_screen_overlay.png";
/// ProximityPCLink.maxDistance, and PCBlockEntity's "a player is using it" radius.
const LINK_DISTANCE: f64 = 10.0;
const ON_DISTANCE: f64 = 5.0;

/// CobblemonUnlockableWallpapers: data/cobblemon/unlockable_pc_box_wallpapers/<id>.json by id path.
const UNLOCKABLE_WALLPAPERS: &[(&str, &str)] = &[
    ("biome_cave", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/biome_cave.json")),
    ("biome_forest", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/biome_forest.json")),
    ("biome_nether", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/biome_nether.json")),
    ("biome_ocean", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/biome_ocean.json")),
    ("biome_the_end", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/biome_the_end.json")),
    ("pokemon_alpha", include_str!("../../data/cobblemon/unlockable_pc_box_wallpapers/pokemon_alpha.json")),
];

/// The wallpapers the client's resources hold (PCBoxWallpaperRepository.findWallpapers: every
/// `textures/gui/pc/wallpaper/**.png` outside `alt/` and `glow/`, in listResources' sorted order), by path under
/// `wallpaper/` without `.png`. Each has an `alt/` and a `glow/` texture of the same file name.
pub const WALLPAPERS: &[&str] = &[
    "basic/wallpaper_basic_01", "basic/wallpaper_basic_02", "basic/wallpaper_basic_03", "basic/wallpaper_basic_04",
    "basic/wallpaper_basic_05", "basic/wallpaper_basic_06", "basic/wallpaper_basic_07", "basic/wallpaper_basic_08",
    "basic/wallpaper_basic_09", "basic/wallpaper_basic_10", "basic/wallpaper_basic_11",
    "biome/wallpaper_biome_cave", "biome/wallpaper_biome_forest", "biome/wallpaper_biome_nether",
    "biome/wallpaper_biome_ocean", "biome/wallpaper_biome_the_end", "misc/wallpaper_pokemon_alpha",
];
const WALLPAPER_DIR: &str = "cobblemon:textures/gui/pc/wallpaper/";

/// A wallpaper name (`basic/wallpaper_basic_05`) as its texture id, or its `alt/` texture.
pub fn wallpaper_texture(name: &str, alt: bool) -> String {
    match name.rsplit_once('/') {
        Some((dir, file)) if alt => format!("{WALLPAPER_DIR}{dir}/alt/{file}.png"),
        _ => format!("{WALLPAPER_DIR}{name}.png"),
    }
}

/// The wallpaper name of a texture id (the inverse of [`wallpaper_texture`] without `alt`).
pub fn wallpaper_name(texture: &str) -> Option<&str> {
    texture.strip_prefix(WALLPAPER_DIR)?.strip_suffix(".png")
}

/// Every unlockable wallpaper: (id, texture, enabled).
fn unlockables() -> Vec<(String, String, bool)> {
    UNLOCKABLE_WALLPAPERS.iter().filter_map(|(n, json)| {
        let v: Value = serde_json::from_str(json).ok()?;
        Some((format!("cobblemon:{n}"), v["texture"].as_str()?.to_string(), v["enabled"].as_bool().unwrap_or(true)))
    }).collect()
}

/// An unlockable wallpaper by id (`cobblemon:biome_cave`, the namespace optional): its texture, when enabled.
pub fn unlockable_wallpaper(id: &str) -> Option<String> {
    let path = id.strip_prefix("cobblemon:").unwrap_or(id);
    let (_, json) = UNLOCKABLE_WALLPAPERS.iter().find(|(n, _)| *n == path)?;
    let v: Value = serde_json::from_str(json).ok()?;
    v["enabled"].as_bool().unwrap_or(true).then(|| v["texture"].as_str().map(Into::into))?
}

/// UnlockablePCWallpaper.displayName (a translation key) of an unlockable wallpaper, for its unlock toast.
pub fn wallpaper_display_name(id: &str) -> Option<String> {
    let path = id.strip_prefix("cobblemon:").unwrap_or(id);
    let (_, json) = UNLOCKABLE_WALLPAPERS.iter().find(|(n, _)| *n == path)?;
    let v: Value = serde_json::from_str(json).ok()?;
    v["displayName"].as_str().filter(|s| !s.is_empty()).map(Into::into)
}

#[derive(Clone, Debug, PartialEq)]
pub struct PcBox {
    pub name: Option<String>,
    pub wallpaper: String,
    pub slots: Vec<Option<Pokemon>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pc {
    pub boxes: Vec<PcBox>,
    /// lockedSize: the box count was set by `/boxcount` and survives a different defaultBoxCount.
    pub locked: bool,
    /// backupStore: Pokémon evicted from removed boxes with nowhere to go.
    pub backup: Vec<Pokemon>,
    /// UnlockablePCBoxWallpapers unlocked (ids), and the unlocked textures not yet seen.
    pub unlocked_wallpapers: Vec<String>,
    pub unseen_wallpapers: Vec<String>,
}

impl Default for Pc {
    fn default() -> Pc {
        Pc {
            boxes: (0..BOXES).map(|_| PcBox::new()).collect(),
            locked: false,
            backup: vec![],
            unlocked_wallpapers: vec![],
            unseen_wallpapers: vec![],
        }
    }
}

impl PcBox {
    fn new() -> PcBox {
        PcBox { name: None, wallpaper: WALLPAPER.into(), slots: vec![None; PER_BOX] }
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
}

impl Pc {
    /// PCStore.saveToJSON's layout: BoxCount, Box<i> with BoxName, BoxWallpaper and Slot<j>.
    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("BoxCount".into(), json!(self.boxes.len()));
        o.insert("BoxCountLocked".into(), json!(self.locked));
        let mut backup = Map::new();
        for (i, p) in self.backup.iter().enumerate() {
            backup.insert(format!("Slot{i}"), p.to_json());
        }
        o.insert("BackupStore".into(), Value::Object(backup));
        o.insert("UnlockedWallpapers".into(), json!(self.unlocked_wallpapers));
        o.insert("UnseenWallpapers".into(), json!(self.unseen_wallpapers));
        for (i, b) in self.boxes.iter().enumerate() {
            let mut bo = Map::new();
            if let Some(n) = &b.name {
                bo.insert("BoxName".into(), json!(n));
            }
            bo.insert("BoxWallpaper".into(), json!(b.wallpaper));
            for (j, p) in b.slots.iter().enumerate() {
                if let Some(p) = p {
                    bo.insert(format!("Slot{j}"), p.to_json());
                }
            }
            o.insert(format!("Box{i}"), Value::Object(bo));
        }
        Value::Object(o)
    }

    fn from_json(v: &Value) -> Option<Pc> {
        let count = usize::try_from(v["BoxCount"].as_u64()?).ok()?;
        let root = v.as_object()?;
        if count == 0 || count > root.len() || root.keys().any(|k| {
            k.strip_prefix("Box").and_then(|n| n.parse::<usize>().ok()).is_some_and(|i| i >= count)
        }) {
            return None;
        }
        let mut pc = Pc { boxes: (0..count).map(|_| PcBox::new()).collect(), ..Pc::default() };
        for (i, b) in pc.boxes.iter_mut().enumerate() {
            let bv = &v[format!("Box{i}")];
            b.name = bv["BoxName"].as_str().map(Into::into);
            b.wallpaper = bv["BoxWallpaper"].as_str().unwrap_or(WALLPAPER).into();
            for (key, value) in bv.as_object()? {
                if let Some(index) = key.strip_prefix("Slot") {
                    let j = index.parse::<usize>().ok()?;
                    if index != j.to_string() { return None }
                    *b.slots.get_mut(j)? = Some(Pokemon::from_json(value)?);
                }
            }
        }
        let strings = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(Into::into)).collect()).unwrap_or_default();
        pc.unlocked_wallpapers = strings("UnlockedWallpapers");
        pc.unseen_wallpapers = strings("UnseenWallpapers");
        if let Some(backup) = v.get("BackupStore") {
            for i in 0..backup.as_object()?.len() {
                pc.backup.push(Pokemon::from_json(&backup[format!("Slot{i}")])?);
            }
        }
        pc.locked = v["BoxCountLocked"].as_bool().unwrap_or(false);
        // PCStore.loadFromJSON: an unlocked PC follows defaultBoxCount.
        if !pc.locked && pc.boxes.len() != BOXES {
            pc.resize(BOXES, false);
        } else {
            pc.restore_backup();
        }
        Some(pc)
    }

    /// PCStore.resize: fewer boxes evict the last ones' Pokémon (relocateEvictedBoxPokemon), more boxes take back
    /// backed-up ones.
    pub fn resize(&mut self, count: usize, lock: bool) {
        let count = count.max(1);
        self.locked = lock;
        if self.boxes.len() > count {
            let gone = self.boxes.split_off(count);
            self.relocate(gone);
        } else {
            self.boxes.resize_with(count, PcBox::new);
            self.restore_backup();
        }
    }

    /// PCStore.removeListOfBoxes (by index), with the size locked as `/boxcount` does.
    pub fn remove_boxes(&mut self, indices: &[usize], lock: bool) {
        self.locked = lock;
        let mut gone = vec![];
        for i in (0..self.boxes.len()).rev() {
            if indices.contains(&i) {
                gone.push(self.boxes.remove(i));
            }
        }
        gone.reverse();
        self.relocate(gone);
    }

    /// relocateEvictedBoxPokemon for every Pokémon of these boxes.
    fn relocate(&mut self, gone: Vec<PcBox>) {
        for p in gone.into_iter().flat_map(|b| b.slots).flatten() {
            if let Err(p) = self.add_or_back(p) {
                self.backup.push(p);
            }
        }
    }

    fn add_or_back(&mut self, p: Pokemon) -> Result<(), Pokemon> {
        match self.first_free() {
            Some((b, s)) => {
                self.boxes[b].slots[s] = Some(p);
                Ok(())
            }
            None => Err(p),
        }
    }

    /// tryRestoreBackedUpPokemon.
    fn restore_backup(&mut self) {
        while !self.backup.is_empty() && self.first_free().is_some() {
            let p = self.backup.remove(0);
            let _ = self.add_or_back(p);
        }
    }

    /// PCStore.unlockWallpaper: false when unknown, disabled or already unlocked.
    pub fn unlock_wallpaper(&mut self, id: &str) -> bool {
        let Some(texture) = unlockable_wallpaper(id) else { return false };
        let id = if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") };
        if self.unlocked_wallpapers.contains(&id) {
            return false;
        }
        self.unlocked_wallpapers.push(id);
        if !self.unseen_wallpapers.contains(&texture) {
            self.unseen_wallpapers.push(texture);
        }
        true
    }

    /// PCBoxWallpapersHandler: the client's wallpapers less the unlockables not unlocked (or disabled), then the
    /// unlocked ones; by name.
    pub fn available_wallpapers(&self) -> Vec<String> {
        let all = unlockables();
        let open = |t: &str| all.iter().find(|(_, tex, _)| tex == t).is_none_or(|(id, _, on)| *on && self.unlocked_wallpapers.contains(id));
        let mut out: Vec<String> = WALLPAPERS.iter().filter(|n| open(&wallpaper_texture(n, false))).map(|n| n.to_string()).collect();
        for (id, tex, on) in &all {
            if *on && self.unlocked_wallpapers.contains(id) {
                if let Some(n) = wallpaper_name(tex).filter(|n| !out.iter().any(|o| o == n)) {
                    out.push(n.to_string());
                }
            }
        }
        out
    }

    /// RequestChangePCBoxWallpaperHandler: an available wallpaper (or its alt) on box `b`.
    pub fn set_wallpaper(&mut self, b: usize, name: &str, alt: bool) -> bool {
        if b >= self.boxes.len() || !self.available_wallpapers().iter().any(|n| n == name) {
            return false;
        }
        self.boxes[b].wallpaper = wallpaper_texture(name, alt);
        true
    }

    /// PCStore.markWallpapersSeen: the listed wallpapers (by name) are seen; unseen ones no longer unlockable go too.
    pub fn mark_wallpapers_seen(&mut self, names: &[&str]) -> bool {
        let before = self.unseen_wallpapers.len();
        let known = unlockables();
        self.unseen_wallpapers.retain(|t| known.iter().any(|u| u.1 == *t) && !wallpaper_name(t).is_some_and(|n| names.contains(&n)));
        self.unseen_wallpapers.len() != before
    }

    /// Indices of the boxes with nothing in them.
    pub fn empty_boxes(&self) -> Vec<usize> {
        (0..self.boxes.len()).filter(|&i| self.boxes[i].is_empty()).collect()
    }

    /// PCStore.getFirstAvailablePosition: boxes in order, slots in order.
    fn first_free(&self) -> Option<(usize, usize)> {
        self.boxes.iter().enumerate().find_map(|(b, bx)| bx.slots.iter().position(Option::is_none).map(|s| (b, s)))
    }

    /// PCStore.add.
    pub fn add(&mut self, p: Pokemon) -> bool {
        let Some((b, s)) = self.first_free() else { return false };
        self.boxes[b].slots[s] = Some(p);
        true
    }

    fn client_view(&self) -> Value {
        Value::Array(self.boxes.iter().map(PcBox::client_view).collect())
    }

    // A successful edit between PC slots only changes these boxes. A full
    // snapshot still initializes the screen and reconciles rejected edits.
    fn box_updates(&self, first: usize, second: usize) -> Option<Vec<Value>> {
        let packet = |i: usize| {
            let mut v = json!({"set": i});
            v["box"] = self.boxes.get(i)?.client_view();
            Some(v)
        };
        let mut packets = vec![packet(first)?];
        if second != first {
            packets.push(packet(second)?);
        }
        Some(packets)
    }
}

impl PcBox {
    fn client_view(&self) -> Value {
        let mut slots = Map::new();
        for (j, p) in self.slots.iter().enumerate() {
            if let Some(p) = p {
                slots.insert(j.to_string(), p.client_view());
            }
        }
        let mut v = json!({"name": self.name, "wallpaper": self.wallpaper});
        v["slots"] = Value::Object(slots);
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pos {
    Party(usize),
    Box(usize, usize),
}

impl Pos {
    fn parse(s: &str) -> Option<Pos> {
        if let Some(n) = s.strip_prefix('p') {
            let i: usize = n.parse().ok()?;
            return (i < party::PARTY_SIZE).then_some(Pos::Party(i));
        }
        let (b, s) = s.strip_prefix('b')?.split_once('.')?;
        let (b, s): (usize, usize) = (b.parse().ok()?, s.parse().ok()?);
        (s < PER_BOX).then_some(Pos::Box(b, s))
    }
}

fn get(pc: &Pc, team: &[Option<Pokemon>], at: Pos) -> Option<Pokemon> {
    match at {
        Pos::Party(i) => team.get(i)?.clone(),
        Pos::Box(b, s) => pc.boxes.get(b)?.slots.get(s)?.clone(),
    }
}

fn set(pc: &mut Pc, team: &mut [Option<Pokemon>], at: Pos, p: Option<Pokemon>) {
    let slot = match at {
        Pos::Party(i) => team.get_mut(i),
        Pos::Box(b, s) => pc.boxes.get_mut(b).and_then(|bx| bx.slots.get_mut(s)),
    };
    if let Some(slot) = slot {
        // Pokemon.storeCoordinates: leaving the PC ends its pasture tether.
        *slot = if matches!(at, Pos::Party(_)) { p.map(|p| Pokemon { tethering: String::new(), ..p }) } else { p };
    }
}

/// MovePCPokemon / SwapPCPokemon / MovePartyPokemonToPC / MovePCPokemonToParty / SwapPCPartyPokemon / the party's
/// own swap in one, on the party's slots: what is at `from` goes to `to`, and what was at `to` (if anything) to
/// `from`. Refused when nothing is at `from`, or when it would leave the party empty.
pub fn apply_move(pc: &mut Pc, team: &mut [Option<Pokemon>], from: Pos, to: Pos) -> bool {
    let Some(a) = get(pc, team, from) else { return false };
    if matches!(to, Pos::Box(b, s) if pc.boxes.get(b).is_none_or(|bx| s >= bx.slots.len())) || matches!(to, Pos::Party(j) if j >= team.len()) {
        return false;
    }
    let b = get(pc, team, to);
    let last = team.iter().flatten().count() == 1;
    if from == to || matches!(from, Pos::Party(_)) && matches!(to, Pos::Box(..)) && b.is_none() && last && crate::config::get().preventCompletePartyDeposit {
        return false;
    }
    set(pc, team, to, Some(a));
    set(pc, team, from, b);
    true
}

// ---- store -----------------------------------------------------------------------------------------------------

struct Entry {
    pc: Pc,
    dirty: bool,
}

static STORE: Mutex<Option<HashMap<u128, Entry>>> = Mutex::new(None);

fn path(player: u128) -> Option<ConfigPath> {
    ConfigPath::new(&format!("pc/{}.json", uuid_string(player))).ok()
}

use crate::party::uuid_string;

// Only a confirmed missing file permits creating an empty PC. Errors are never cached.
fn load_pc<E: std::fmt::Display>(exists: Result<bool, E>, read: impl FnOnce() -> Result<Vec<u8>, E>) -> Result<Pc, String> {
    if !exists.map_err(|err| err.to_string())? { return Ok(Pc::default()) }
    let bytes = read().map_err(|err| err.to_string())?;
    let v = serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    Pc::from_json(&v).ok_or_else(|| "invalid PC contents".into())
}

pub(crate) fn unavailable() -> Text {
    red(Text::literal("PC unavailable. Check the server log before trying again."))
}

/// Runs `f` only on a successfully loaded PC. A failed read cannot create a dirty entry.
pub(crate) fn try_with<R>(host: &dyn ServerHost, player: u128, f: impl FnOnce(&mut Pc) -> (R, bool)) -> Option<R> {
    let mut g = STORE.lock().unwrap();
    let map = g.get_or_insert_default();
    let e = match map.entry(player) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let p = path(player)?;
            let files = host.world_data_files();
            let pc = load_pc(files.stat(&p).map(|s| s.is_some()), || files.read(&p))
                .inspect_err(|err| eprintln!("[cobblemon] PC of {} not loaded: {err}", uuid_string(player))).ok()?;
            entry.insert(Entry { pc, dirty: false })
        }
    };
    let (r, changed) = f(&mut e.pc);
    e.dirty |= changed;
    Some(r)
}

/// For callers where false, None, zero or an empty collection means no operation.
pub fn with<R: Default>(host: &dyn ServerHost, player: u128, f: impl FnOnce(&mut Pc) -> (R, bool)) -> R {
    try_with(host, player, f).unwrap_or_default()
}

/// Writes changed PCs (one player's, or all) to the world's data folder.
pub fn flush(host: &dyn ServerHost, only: Option<u128>) {
    let mut g = STORE.lock().unwrap();
    let Some(map) = g.as_mut() else { return };
    for (&player, e) in map.iter_mut().filter(|(p, e)| e.dirty && only.is_none_or(|o| o == **p)) {
        let Some(p) = path(player) else { continue };
        match host.world_data_files().write(&p, e.pc.to_json().to_string().as_bytes()) {
            Ok(()) => e.dirty = false,
            Err(err) => eprintln!("[cobblemon] PC of {} not saved: {err}", uuid_string(player)),
        }
    }
    drop(g);
    if only.is_none() {
        crate::pasture::flush(host);
    }
}

/// Server stop: a last write, then forget everything (the next world has its own PCs).
pub fn stop(host: &mut dyn ServerHost) {
    flush(host, None);
    *STORE.lock().unwrap() = None;
    *LINKS.lock().unwrap() = HashMap::new();
    LIT.lock().unwrap().clear();
    crate::pasture::stop();
}

pub(crate) fn tell(host: &mut dyn ServerHost, player: u128, t: Text) {
    if let Some(p) = host.player(player) {
        let _ = p.tell(host, t);
    }
}

pub(crate) fn red(t: Text) -> Text {
    t.with_style(crate::battle::ui::style(false, false, Some("#FF5555")))
}

/// PlayerPartyStore.add: into the party, or when it is full into the PC with Cobblemon's overflow message.
/// False when both are full (the Pokémon is lost, as in Cobblemon).
pub fn give(host: &mut dyn ServerHost, player: u128, mut p: Pokemon) -> bool {
    p.claim(&*host, player);
    crate::pokedex::obtain(host, player, &[&p]);
    crate::items::tm::sync(host, player, &p);
    let mut team = party::load(host, player);
    if team.len() < party::PARTY_SIZE {
        team.push(p);
        party::save(host, player, &team);
        return true;
    }
    let pc_name = Text::translate("cobblemon.your_pc", vec![]);
    let name = p.name();
    let Some(added) = try_with(host, player, |pc| { let ok = pc.add(p); (ok, ok) }) else {
        tell(host, player, unavailable());
        return false;
    };
    if added {
        tell(host, player, Text::translate("cobblemon.overflow_to_pc", vec![name, pc_name]));
        sync(host, player, None);
        true
    } else {
        tell(host, player, Text::translate("cobblemon.overflow_no_space", vec![pc_name]));
        false
    }
}

// ---- links and the client --------------------------------------------------------------------------------------

/// PCLinkManager: who may change their PC now; the PC block's level and base position for a ProximityPCLink, None for
/// `/pc`'s PermissiblePcLink.
static LINKS: LazyLock<Mutex<HashMap<u128, Option<(LevelRef, [i32; 3])>>>> = LazyLock::new(Default::default);
/// PC blocks currently drawn `on=true`.
static LIT: Mutex<Vec<(LevelRef, [i32; 3])>> = Mutex::new(vec![]);

/// Sends the PC; `open` is Some((box, silent)) to open PCGUI (OpenPCPacket).
pub(crate) fn sync(host: &mut dyn ServerHost, player: u128, open: Option<(Option<usize>, bool)>) {
    let Some((boxes, wallpapers, unseen)) = try_with(host, player, |pc| {
        let unseen: Vec<String> = pc.unseen_wallpapers.iter().filter_map(|t| wallpaper_name(t).map(Into::into)).collect();
        ((pc.client_view(), pc.available_wallpapers(), unseen), false)
    }) else { return tell(host, player, unavailable()) };
    let mut v = json!({"pasture": crate::pasture::view(host, player), "wallpapers": wallpapers, "unseen": unseen});
    v["boxes"] = boxes;
    if let Some((b, silent)) = open {
        v["open"] = json!(true);
        v["box"] = json!(b);
        v["silent"] = json!(silent);
    }
    send(host, player, v);
}

/// The PC goes as InitializePCPacket (box count and the rest) then one SetPCBoxPacket per box, as Cobblemon's
/// PCStore.sendTo does; the open request comes last.
pub(crate) fn send(host: &mut dyn ServerHost, player: u128, mut v: Value) {
    let Some(p) = host.player(player) else { return };
    let mut out = |v: &Value| { let _ = p.send_payload(host, &PayloadId(SYNC.into()), PayloadBytes(v.to_string().into_bytes())); };
    if let Some(Value::Array(boxes)) = v.as_object_mut().and_then(|o| o.remove("boxes")) {
        let open = v.as_object_mut().map(|o| (o.remove("open"), o.remove("box"), o.remove("silent")));
        v["init"] = json!(boxes.len());
        out(&v);
        for (i, b) in boxes.into_iter().enumerate() {
            let mut packet = json!({"set": i});
            packet["box"] = b;
            out(&packet);
        }
        if let Some((Some(o), b, s)) = open {
            out(&json!({"open": o, "box": b, "silent": s}));
        }
        return;
    }
    out(&v);
}

/// PCStore.unlockWallpaper on a player's PC: unlocked and synced, with the toast and sound when `notify`.
/// False when unknown, disabled or already unlocked.
pub fn unlock_wallpaper(host: &mut dyn ServerHost, player: u128, id: &str, notify: bool) -> bool {
    if !with(&*host, player, |pc| { let ok = pc.unlock_wallpaper(id); (ok, ok) }) {
        return false;
    }
    sync(host, player, None);
    if notify {
        crate::toast::wallpaper_unlocked(host, player, wallpaper_display_name(id).as_deref());
        if let Some(p) = host.player(player) {
            let _ = p.play_sound(host, "cobblemon:pc.wallpaper.unlock", mod_api::SoundSource::Master, 1.0, 1.0);
        }
    }
    true
}

/// PCStore.hasUnlockedWallpaper.
pub fn has_unlocked_wallpaper(host: &dyn ServerHost, player: u128, id: &str) -> bool {
    let full = if id.contains(':') { id.to_string() } else { format!("cobblemon:{id}") };
    with(host, player, |pc| (pc.unlocked_wallpapers.contains(&full), false))
}

/// The PC block (or pasture) this player is linked through, if any.
pub fn link(player: u128) -> Option<(LevelRef, [i32; 3])> {
    LINKS.lock().unwrap().get(&player).copied().flatten()
}

pub(crate) fn close_removed_pasture(host: &mut dyn ServerHost, player: u128) {
    LINKS.lock().unwrap().remove(&player);
    send(host, player, json!({"close": true}));
}

/// PCBlock.useWithoutItem / PcCommand: link the player and open their PC.
pub fn open(host: &mut dyn ServerHost, player: u128, at: Option<(LevelRef, [i32; 3])>, b: Option<usize>, silent: bool) -> bool {
    if crate::battle::wild::in_battle(player) {
        tell(host, player, red(Text::translate("cobblemon.pc.inbattle", vec![])));
        return false;
    }
    if try_with(host, player, |_| ((), false)).is_none() {
        tell(host, player, unavailable());
        return false;
    }
    LINKS.lock().unwrap().insert(player, at);
    sync(host, player, Some((b, silent)));
    true
}

pub struct ActionHandler;

/// Client actions, run on the next server tick.
static ACTIONS: Mutex<Vec<(u128, String)>> = Mutex::new(vec![]);

impl IPayloadHandler for ActionHandler {
    fn handle(&self, payload: PayloadBytes, cx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let Ok(player) = cx.player() else { return Ok(()) };
        let msg: String = String::from_utf8_lossy(&payload.0).chars().take(64).collect(); // room for "unpasture <uuid>"
        ACTIONS.lock().unwrap().push((player.uuid(), msg));
        Ok(())
    }
}

/// PokemonSortMode, in its order (the PC's sort buttons left to right).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SortMode {
    Name,
    Level,
    Type,
    PokedexNumber,
    Gender,
}

impl SortMode {
    pub const ALL: [SortMode; 5] = [SortMode::Name, SortMode::Level, SortMode::Type, SortMode::PokedexNumber, SortMode::Gender];

    /// The lowercase enum name the buttons, tooltips and packet use.
    pub fn id(self) -> &'static str {
        match self {
            SortMode::Name => "name",
            SortMode::Level => "level",
            SortMode::Type => "type",
            SortMode::PokedexNumber => "pokedex_number",
            SortMode::Gender => "gender",
        }
    }

    pub fn parse(s: &str) -> Option<SortMode> {
        SortMode::ALL.into_iter().find(|m| m.id() == s)
    }
}

/// The value PokemonSortMode's mapper reads, as a comparable key.
#[derive(PartialEq, PartialOrd)]
enum SortKey {
    Text(String),
    Number(u32),
}

fn sort_key(p: &Pokemon, mode: SortMode) -> SortKey {
    match mode {
        // getDisplayName().string on the server: the en_us name (Fabric loads mod lang there).
        SortMode::Name if !p.nickname.is_empty() => SortKey::Text(p.nickname.clone()),
        SortMode::Name => {
            let key = format!("cobblemon.species.{}.name", p.species);
            SortKey::Text(crate::npc::pokemon_fns::en(&key).unwrap_or(key))
        }
        SortMode::Level => SortKey::Number(p.level),
        SortMode::Type => {
            let aspects = p.all_aspects();
            let t = crate::pokedex::data().species.get(p.species.as_str()).and_then(|s| s.form(&aspects).types.first().copied());
            SortKey::Text(t.unwrap_or("normal").to_string())
        }
        SortMode::PokedexNumber => SortKey::Number(crate::pokedex::data().species.get(p.species.as_str()).map_or(0, |s| s.dex)),
        // Gender's enum order: MALE, FEMALE, GENDERLESS.
        SortMode::Gender => SortKey::Number(match p.gender.as_str() { "MALE" => 0, "FEMALE" => 1, _ => 2 }),
    }
}

/// PCBox.sort: a stable sort with the empty slots last, ascending or descending by the mode's value.
pub fn sort_box(slots: &mut [Option<Pokemon>], mode: SortMode, descending: bool) {
    slots.sort_by(|a, b| match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => {
            let o = sort_key(a, mode).partial_cmp(&sort_key(b, mode)).unwrap_or(std::cmp::Ordering::Equal);
            if descending { o.reverse() } else { o }
        }
    });
}

/// Search.of's pieces (lowercased, trimmed, split on spaces) as (inverted, filter).
pub(crate) fn search_pieces(q: &str) -> Vec<(bool, String)> {
    if q.trim().is_empty() {
        return vec![];
    }
    q.to_lowercase().trim().split(' ').map(|p| match p.strip_prefix('!') {
        Some(f) => (true, f.to_string()),
        None => (false, p.to_string()),
    }).collect()
}

/// The part of a search piece that needs the Pokémon itself (the client adds the species and display name checks):
/// a keyword's test, else whether the piece's non-empty PokemonProperties match.
fn piece_hit(p: &Pokemon, filter: &str) -> bool {
    let label = |l: &str| crate::npc::pokemon_fns::extra(&p.species, crate::npc::pokemon_fns::form(p).map_or("Normal", |f| f.name)).is_some_and(|e| e.labels.contains(&l));
    match filter {
        "holding" | "helditem" | "held_item" => !p.held_item.is_empty(),
        "fainted" => p.hp == 0,
        "legendary" => label("legendary"),
        "mythical" => label("mythical"),
        "ultrabeast" | "ultra_beast" => label("ultra_beast"),
        "" => true,
        f => {
            // asString().isNotEmpty(): words no feature provider takes are not properties.
            let mut props = crate::properties::Properties::parse(f);
            props.features.retain(|(k, _)| crate::aspects::known_feature(k));
            props.matches(p) && crate::properties::Properties { original: String::new(), ..props } != Default::default()
        }
    }
}

/// `search <query>`: per piece, the uuids of the PC and party Pokémon whose own data passes it (inversion left to
/// the client, which also checks the names in its language).
fn search(host: &mut dyn ServerHost, player: u128, q: &str) {
    let team = party::load(host, player);
    let pieces = search_pieces(q);
    let hits: Vec<Vec<String>> = with(host, player, |pc| {
        let mons: Vec<&Pokemon> = pc.boxes.iter().flat_map(|b| b.slots.iter().flatten()).chain(team.iter()).collect();
        (pieces.iter().map(|(_, f)| mons.iter().filter(|m| piece_hit(m, f)).map(|m| m.uuid.clone()).collect()).collect(), false)
    });
    send(host, player, json!({"search": q, "hits": hits}));
}

fn action(host: &mut dyn ServerHost, player: u128, msg: &str) {
    let words: Vec<&str> = msg.split_whitespace().collect();
    if words.first() == Some(&"close") {
        LINKS.lock().unwrap().remove(&player);
        return;
    }
    if !LINKS.lock().unwrap().contains_key(&player) || crate::battle::wild::in_battle(player) {
        return;
    }
    if let Some(q) = msg.strip_prefix("search ") {
        return search(host, player, q);
    }
    let mut team = party::load_slots(host, player);
    let before = team.clone();
    let mut undo_box = None;
    let mut edited = None;
    let changed = match words.as_slice() {
        ["move", a, b] => match (Pos::parse(a), Pos::parse(b)) {
            (Some(from), Some(to)) => with(host, player, |pc| {
                // A party transfer touches at most one PC slot. Keep its original tether too.
                if let (Pos::Party(_), slot @ Pos::Box(..)) | (slot @ Pos::Box(..), Pos::Party(_)) = (from, to) {
                    undo_box = Some((slot, get(pc, &team, slot)));
                }
                if let (Pos::Box(a, _), Pos::Box(b, _)) = (from, to) {
                    edited = Some((a, b));
                }
                let ok = apply_move(pc, &mut team, from, to);
                (ok, ok)
            }),
            _ => false,
        },
        // ReleasePCPokemonHandler / ReleasePartyPokemonHandler: the last party member only without ServerSettings.preventCompletePartyDeposit.
        ["release", a] => match Pos::parse(a) {
            Some(Pos::Party(i)) if !(crate::config::settings().preventCompletePartyDeposit && team.iter().flatten().count() <= 1) => {
                team.get_mut(i).and_then(Option::take).is_some()
            }
            Some(Pos::Box(b, s)) => with(host, player, |pc| {
                let had = pc.boxes.get_mut(b).and_then(|bx| bx.slots[s].take()).is_some();
                (had, had)
            }),
            _ => false,
        },
        // RequestChangePCBoxWallpaperPacket: `wallpaper <box> <name> <alt 0|1>`.
        ["wallpaper", b, name, alt] => match b.parse::<usize>() {
            Ok(b) => with(host, player, |pc| { edited = Some((b, b)); let ok = pc.set_wallpaper(b, name, *alt == "1"); (ok, ok) }),
            Err(_) => false,
        },
        // SortPCBoxPacket: `sort <box> <mode> <descending 0|1>`.
        ["sort", b, mode, desc] => match (b.parse::<usize>(), SortMode::parse(mode)) {
            (Ok(b), Some(mode)) => with(host, player, |pc| {
                edited = Some((b, b));
                let ok = pc.boxes.get_mut(b).is_some_and(|bx| { sort_box(&mut bx.slots, mode, *desc == "1"); true });
                (ok, ok)
            }),
            _ => false,
        },
        // RequestRenamePCBoxPacket: `rename <box> <name...>`; over 19 chars is refused, blank clears it.
        ["rename", b, ..] => match b.parse::<usize>() {
            Ok(b) => {
                let name = msg.splitn(3, ' ').nth(2).unwrap_or("").to_string();
                name.chars().count() <= 19 && with(host, player, |pc| {
                    edited = Some((b, b));
                    let ok = pc.boxes.get_mut(b).is_some_and(|bx| { bx.name = Some(name.clone()).filter(|n| !n.trim().is_empty()); true });
                    (ok, ok)
                })
            }
            Err(_) => false,
        },
        // MarkPCBoxWallpapersSeenPacket.
        ["wallpapers_seen", names @ ..] => with(host, player, |pc| { let ok = pc.mark_wallpapers_seen(names); (ok, ok) }),
        _ => crate::pasture::action(host, player, &words),
    };
    if !changed {
        return sync(host, player, None);
    }
    if let Some((a, b)) = edited {
        if crate::pasture::linked(host, player).is_none() {
            if let Some(packets) = with(host, player, |pc| (pc.box_updates(a, b), false)) {
                for packet in packets {
                    send(host, player, packet);
                }
                return;
            }
        }
    }
    if team != before {
        if !party::try_store_slots(host, player, &team) {
            if let Some((slot, original)) = undo_box {
                with(host, player, |pc| {
                    set(pc, &mut team, slot, original);
                    ((), true)
                });
            }
            party::sync(host, player, &before.into_iter().flatten().collect::<Vec<_>>());
            return sync(host, player, None);
        }
        // Only recall after the party attachment has accepted the change.
        for gone in before.iter().flatten().filter(|p| !team.iter().flatten().any(|t| t.uuid == p.uuid)) {
            party::sendout::recall(host, player, &gone.uuid);
        }
        party::notify_slots_saved(host, player, &team);
    }
    sync(host, player, None);
}

/// Every tick: links out of reach end (closing the screen), and PC blocks light up while a linked player is near.
pub fn tick(host: &mut dyn ServerHost) {
    let jobs = std::mem::take(&mut *ACTIONS.lock().unwrap());
    for (player, msg) in jobs {
        action(host, player, &msg);
    }
    let links: Vec<(u128, (LevelRef, [i32; 3]))> =
        LINKS.lock().unwrap().iter().filter_map(|(p, l)| l.map(|l| (*p, l))).collect();
    let mut lit = vec![];
    for (player, (level, pos)) in links {
        let center = [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5];
        let dist = host.player(player).and_then(|p| {
            let e = p.entity();
            (e.level(&*host)? == level).then_some(())?;
            let at = e.position(&*host)?;
            Some(((at[0] - center[0]).powi(2) + (at[1] - center[1]).powi(2) + (at[2] - center[2]).powi(2)).sqrt())
        });
        match dist {
            Some(d) if d < LINK_DISTANCE => {
                if d <= ON_DISTANCE && block::is_base(host, level, pos) {
                    lit.push((level, pos));
                }
            }
            _ => {
                LINKS.lock().unwrap().remove(&player);
                send(host, player, json!({"close": true}));
            }
        }
    }
    let old = std::mem::replace(&mut *LIT.lock().unwrap(), lit.clone());
    for l in &old {
        if !lit.contains(l) {
            block::set_on(host, l.0, l.1, false);
        }
    }
    for l in &lit {
        if !old.contains(l) {
            block::set_on(host, l.0, l.1, true);
        }
    }
}

pub fn logged_out(player: u128) {
    LINKS.lock().unwrap().remove(&player);
}

// ---- commands --------------------------------------------------------------------------------------------------

/// `/pc [box]` (PcCommand): an error line, or None when the PC opened.
pub fn run_pc(host: &mut dyn ServerHost, source: &CommandSource, b: Option<i32>) -> Option<Text> {
    let CommandSource::Player { player, .. } = source else { return Some(Text::literal("A player must run this.")) };
    let uuid = player.uuid();
    if crate::battle::wild::in_battle(uuid) {
        return Some(red(Text::translate("cobblemon.pc.inbattle", vec![])));
    }
    let Some(count) = try_with(host, uuid, |pc| (pc.boxes.len(), false)) else { return Some(unavailable()) };
    if let Some(n) = b {
        if n < 1 || n as usize > count {
            return Some(red(Text::translate("cobblemon.command.pc.invalid-box", vec![Text::literal(n.to_string()), Text::literal(count.to_string())])));
        }
    }
    open(host, uuid, None, b.map(|n| n as usize - 1), true);
    None
}

/// `/clearpc <player>` (ClearPCCommand).
pub fn run_clear(host: &mut dyn ServerHost, target: PlayerRef) -> Text {
    let uuid = target.uuid();
    // pc.toList().forEach(pc::remove): the Pokémon go, boxes, names and wallpapers stay.
    let Some(()) = try_with(host, uuid, |pc| {
        pc.boxes.iter_mut().flat_map(|b| b.slots.iter_mut()).for_each(|s| *s = None);
        ((), true)
    }) else { return unavailable() };
    if LINKS.lock().unwrap().contains_key(&uuid) {
        sync(host, uuid, None);
    }
    Text::translate("cobblemon.command.clearpc.cleared", vec![Text::literal(target.name(&*host).unwrap_or_default())])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(s: &str) -> Pokemon {
        party::parse_properties(s).unwrap()
    }

    #[test]
    fn pc_patches_match_the_full_screen_after_moves_and_renames() {
        let mut pc = Pc::default();
        pc.boxes[0].slots[0] = Some(mon("pikachu"));
        let mut view = pc.client_view();
        let before = pc.clone();
        assert!(!apply_move(&mut pc, &mut [], Pos::Box(0, 0), Pos::Box(1, PER_BOX)));
        assert_eq!(pc, before);
        assert!(apply_move(&mut pc, &mut [], Pos::Box(0, 0), Pos::Box(1, 2)));
        for (a, b, n) in [(0, 1, 2), (1, 1, 1)] {
            if a == b { pc.boxes[1].name = Some("Test".into()); }
            let packets = pc.box_updates(a, b).unwrap();
            assert_eq!(packets.len(), n);
            for packet in packets {
                view[packet["set"].as_u64().unwrap() as usize] = packet["box"].clone();
            }
            assert_eq!(view, pc.client_view());
        }
        assert!(pc.box_updates(0, pc.boxes.len()).is_none());
    }

    #[test]
    fn only_missing_files_create_empty_pcs() {
        assert_eq!(load_pc::<&str>(Ok(false), || panic!()).unwrap(), Pc::default());
        assert!(load_pc(Err("stat failed"), || panic!()).is_err());
        assert!(load_pc(Ok(true), || Err("read failed")).is_err());
        for data in ["", "{", "null", "{}", r#"{"BoxCount":1}"#, r#"{"BoxCount":1,"Box0":{"Slot0":{}}}"#,
                     r#"{"BoxCount":1,"Box0":{},"BackupStore":{"Slot1":{}}}"#] {
            assert!(load_pc::<&str>(Ok(true), || Ok(data.as_bytes().to_vec())).is_err());
        }
        let mut pc = Pc::default();
        pc.boxes[0].slots[0] = Some(mon("pikachu"));
        assert_eq!(load_pc::<&str>(Ok(true), || Ok(pc.to_json().to_string().into_bytes())).unwrap(), pc);
    }

    #[test]
    fn search_filters() {
        assert_eq!(search_pieces("  "), vec![]);
        let mut f = crate::properties::Properties::parse("pika");
        f.features.retain(|(k, _)| crate::aspects::known_feature(k));
        assert!(crate::properties::Properties { original: String::new(), ..f } == Default::default());
        assert!(crate::aspects::known_feature("gimmighoul_coins") && !crate::aspects::known_feature("pika"));
        assert_eq!(search_pieces(" Shiny !Fainted"), vec![(false, "shiny".into()), (true, "fainted".into())]);
        let mut a = mon("pikachu level=30 shiny");
        a.held_item = "cobblemon:leftovers".into();
        let b = mon("mewtwo level=5");
        assert!(piece_hit(&a, "shiny") && !piece_hit(&b, "shiny"));
        assert!(piece_hit(&a, "helditem") && !piece_hit(&b, "holding"));
        assert!(piece_hit(&b, "legendary") && !piece_hit(&a, "legendary"));
        assert!(piece_hit(&a, "") && piece_hit(&a, "level=30") && !piece_hit(&b, "level=30"));
        // A word that parses to nothing passes no Pokémon on its own (only the names can match it).
        assert!(!piece_hit(&a, "pika"));
    }

    #[test]
    fn sorting() {
        let mut slots = vec![None, Some(mon("pikachu level=30")), None, Some(mon("bulbasaur level=5")), Some(mon("charmander level=12"))];
        let ids = |s: &[Option<Pokemon>]| s.iter().map(|p| p.as_ref().map_or("-".to_string(), |p| p.species.clone())).collect::<Vec<_>>();
        sort_box(&mut slots, SortMode::Level, false);
        assert_eq!(ids(&slots), ["bulbasaur", "charmander", "pikachu", "-", "-"]);
        sort_box(&mut slots, SortMode::PokedexNumber, true);
        assert_eq!(ids(&slots), ["pikachu", "charmander", "bulbasaur", "-", "-"]);
        sort_box(&mut slots, SortMode::Type, false);
        assert_eq!(ids(&slots), ["pikachu", "charmander", "bulbasaur", "-", "-"]);
        assert_eq!(SortMode::parse("pokedex_number"), Some(SortMode::PokedexNumber));
    }

    #[test]
    fn wallpapers() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/data/cobblemon/unlockable_pc_box_wallpapers");
        let mut files: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        files.sort();
        let listed: Vec<String> = UNLOCKABLE_WALLPAPERS.iter().map(|(n, _)| format!("{n}.json")).collect();
        assert_eq!(files, listed);
        let mut pc = Pc::default();
        assert!(pc.unlock_wallpaper("cobblemon:biome_cave") && !pc.unlock_wallpaper("biome_cave") && !pc.unlock_wallpaper("nope"));
        assert_eq!(pc.unseen_wallpapers, ["cobblemon:textures/gui/pc/wallpaper/biome/wallpaper_biome_cave.png"]);
        assert_eq!(Pc::from_json(&pc.to_json()).unwrap().unlocked_wallpapers, ["cobblemon:biome_cave"]);
        // The shipped wallpapers, sorted, each with alt and glow textures.
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/cobblemon/textures/gui/pc/wallpaper");
        let mut found = vec![];
        for dir in std::fs::read_dir(root).unwrap() {
            let dir = dir.unwrap();
            for f in std::fs::read_dir(dir.path()).unwrap() {
                let name = f.unwrap().file_name().into_string().unwrap();
                if let Some(file) = name.strip_suffix(".png") {
                    let d = dir.file_name().into_string().unwrap();
                    for sub in ["alt", "glow"] {
                        assert!(dir.path().join(sub).join(&name).exists(), "{d}/{sub}/{name}");
                    }
                    found.push(format!("{d}/{file}"));
                }
            }
        }
        found.sort();
        assert_eq!(found, WALLPAPERS);
        // Locked unlockables are hidden; unlocked ones are listed.
        let fresh = Pc::default().available_wallpapers();
        assert_eq!(fresh.len(), 11);
        assert!(pc.available_wallpapers().iter().any(|n| n == "biome/wallpaper_biome_cave"));
        assert!(!pc.set_wallpaper(0, "biome/wallpaper_biome_forest", false) && pc.set_wallpaper(0, "biome/wallpaper_biome_cave", true));
        assert_eq!(pc.boxes[0].wallpaper, "cobblemon:textures/gui/pc/wallpaper/biome/alt/wallpaper_biome_cave.png");
        // markWallpapersSeen drops only the listed ones.
        assert!(pc.unlock_wallpaper("biome_ocean") && pc.unseen_wallpapers.len() == 2);
        assert!(!pc.mark_wallpapers_seen(&["nope"]) && pc.unseen_wallpapers.len() == 2);
        assert!(pc.mark_wallpapers_seen(&["biome/wallpaper_biome_cave"]) && pc.unseen_wallpapers.len() == 1);
    }

    #[test]
    fn box_count() {
        let mut pc = Pc::default();
        pc.boxes[29].slots[3] = Some(mon("pidgey"));
        pc.resize(29, true);
        assert_eq!((pc.boxes.len(), pc.locked, pc.boxes[0].slots[0].as_ref().map(|p| p.species.as_str())), (29, true, Some("pidgey")));
        // Nowhere to go: the backup store, back when boxes are added.
        let mut full = Pc::default();
        full.resize(1, true);
        full.boxes[0].slots.iter_mut().for_each(|s| *s = Some(mon("bulbasaur")));
        full.boxes.push(PcBox::new());
        full.boxes[1].slots[0] = Some(mon("squirtle"));
        full.remove_boxes(&[1], true);
        assert_eq!((full.boxes.len(), full.backup.len()), (1, 1));
        let round = Pc::from_json(&full.to_json()).unwrap();
        assert_eq!((round.boxes.len(), round.locked, round.backup.len()), (1, true, 1));
        full.resize(2, true);
        assert_eq!((full.backup.len(), full.boxes[1].slots[0].as_ref().unwrap().species.as_str()), (0, "squirtle"));
        assert_eq!(full.empty_boxes(), Vec::<usize>::new());
        // An unlocked PC goes back to the default count.
        let mut small = Pc::default();
        small.resize(3, false);
        assert_eq!(Pc::from_json(&small.to_json()).unwrap().boxes.len(), BOXES);
    }

    #[test]
    fn moves_and_round_trip() {
        let mut pc = Pc::default();
        let mut team = vec![Some(mon("bulbasaur")), Some(mon("charmander")), None, None, None, None];
        let at = |t: &[Option<Pokemon>]| t.iter().map(|p| p.as_ref().map(|p| p.species.clone())).collect::<Vec<_>>();
        let sp = |n: &str| Some(n.to_string());
        assert!(pc.add(mon("squirtle")));
        assert_eq!(pc.first_free(), Some((0, 1)));
        // box to an empty party slot: it lands in that slot.
        assert!(apply_move(&mut pc, &mut team, Pos::Box(0, 0), Pos::Party(5)));
        assert_eq!((at(&team), pc.boxes[0].slots[0].is_none()), (vec![sp("bulbasaur"), sp("charmander"), None, None, None, sp("squirtle")], true));
        // party to an empty box slot: the party slot stays empty.
        assert!(apply_move(&mut pc, &mut team, Pos::Party(0), Pos::Box(2, 7)));
        assert_eq!(at(&team), [None, sp("charmander"), None, None, None, sp("squirtle")]);
        assert_eq!(pc.boxes[2].slots[7].as_ref().unwrap().species, "bulbasaur");
        // swap box with party.
        assert!(apply_move(&mut pc, &mut team, Pos::Box(2, 7), Pos::Party(1)));
        assert_eq!(team[1].as_ref().unwrap().species, "bulbasaur");
        assert_eq!(pc.boxes[2].slots[7].as_ref().unwrap().species, "charmander");
        // party to an empty party slot; nothing at `from` or past the party is refused.
        assert!(apply_move(&mut pc, &mut team, Pos::Party(1), Pos::Party(3)));
        assert_eq!(at(&team), [None, None, None, sp("bulbasaur"), None, sp("squirtle")]);
        assert!(!apply_move(&mut pc, &mut team, Pos::Party(0), Pos::Party(2)) && !apply_move(&mut pc, &mut team, Pos::Party(3), Pos::Party(6)));
        // the last member leaves (preventCompletePartyDeposit is off by default).
        let mut one = vec![Some(mon("pidgey")), None];
        assert!(apply_move(&mut pc, &mut one, Pos::Party(0), Pos::Box(0, 0)));
        assert!(!apply_move(&mut pc, &mut one, Pos::Box(5, 5), Pos::Party(1)));
        pc.boxes[3].name = Some("Fav".into());
        assert_eq!(Pc::from_json(&pc.to_json()).unwrap(), pc);
        assert_eq!(Pos::parse("b29.29"), Some(Pos::Box(29, 29)));
        assert_eq!(Pos::parse("b30.0"), Some(Pos::Box(30, 0)));
        assert_eq!(Pos::parse("b0.30"), None);
        assert_eq!(Pos::parse("p6"), None);
        assert_eq!(uuid_string(0x0123456789abcdef0123456789abcdef), "01234567-89ab-cdef-0123-456789abcdef");
    }
}

/// Table lengths for stats.rs (local leak check).
pub(crate) fn table_sizes(out: &mut Vec<(&'static str, usize)>) {
    out.push(("pc::STORE", STORE.lock().map_or(0, |g| g.as_ref().map_or(0, |m| m.len()))));
    out.push(("pc::LIT", LIT.lock().map_or(0, |g| g.len())));
    out.push(("pc::ACTIONS", ACTIONS.lock().map_or(0, |g| g.len())));
}
