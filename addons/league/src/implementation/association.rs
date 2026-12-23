//! The Trainer Association's envoy: a trader that sells the card and opens journeys.
use super::{api, league, world};
use league::{distance, location, tr};
use mod_api::{Compound, ItemCost, ItemStack, MerchantOffer, ServerHost, Tag, Text};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;

const DATA: &str = "cobblemon_league_journey";
const AREA: f64 = 96.0;

struct Stock {
    until: u64,
    uses: HashMap<String, i32>,
    limit: i32,
    price: u32,
}
/// Each envoy's own prices and stock, and when it was last near a player.
static STOCK: Mutex<Option<HashMap<u32, Stock>>> = Mutex::new(None);
static SEEN: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);
/// Journeys bought in the trade screen, applied on the next tick.
static BOUGHT: Mutex<Vec<(u128, String)>> = Mutex::new(vec![]);

pub(super) fn stop() {
    *STOCK.lock().unwrap() = None;
    *SEEN.lock().unwrap() = None;
    BOUGHT.lock().unwrap().clear();
}

fn stock<T>(npc: u32, f: impl FnOnce(&mut Stock) -> T) -> T {
    let mut all = STOCK.lock().unwrap();
    let s = all.get_or_insert_with(HashMap::new).entry(npc).or_insert(Stock { until: 0, uses: HashMap::new(), limit: 2, price: 1 });
    if s.until <= world::now() {
        *s = Stock { until: world::now() + 6000 + u64::from(api::rand(18_001)), uses: HashMap::new(), limit: 2 + api::rand(3) as i32, price: 1 + api::rand(8) };
    }
    f(s)
}

fn item(host: &dyn ServerHost, id: &str, count: u32) -> Option<ItemStack> {
    mod_api::Identifier::parse(id).ok().and_then(|i| host.item_key(&i)).and_then(|k| ItemStack::new(k, count))
}
fn pass(host: &dyn ServerHost, id: &str, title: &str) -> Option<ItemStack> {
    let mut stack = item(host, league::CARD, 1)?;
    let mut data = Compound::new();
    data.insert(DATA.into(), Tag::String(id.into()));
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_data".into(), Tag::Compound(data));
    patch.insert("minecraft:custom_name".into(), Tag::String(title.into()));
    stack.set_components(patch).ok()?;
    Some(stack)
}
fn journey_of(stack: &ItemStack) -> Option<String> {
    let Some(Tag::Compound(data)) = stack.components()?.as_nbt().get(&"minecraft:custom_data".into()) else { return None };
    let Some(Tag::String(id)) = data.get(&DATA.into()) else { return None };
    Some(id.to_string_lossy().to_string())
}

/// Prepares what this envoy offers this player; true opens the trade screen.
pub(super) fn open(host: &mut dyn ServerHost, player: u128, npc: u32) -> bool {
    let Some(p) = host.player(player) else { return false };
    if !api::enabled() {
        let _ = p.tell(host, tr("disabled", vec![]));
        return false;
    }
    if api::in_battle(player) || api::player_in_dialogue(player) {
        let _ = p.tell(host, tr("interaction", vec![]));
        return false;
    }
    let (Some(merchant), Some(data)) = (host.entity(npc).and_then(|e| host.merchant(e)), p.persistent_data(&*host)) else {
        let _ = p.tell(host, tr("save_error", vec![]));
        return false;
    };
    if merchant.trading_player(&*host).is_some() {
        let _ = p.tell(host, tr("busy", vec![]));
        return false;
    }
    let (price, limit, uses) = stock(npc, |s| (s.price, s.limit, s.uses.clone()));
    let mut offers = vec![];
    let offer = |host: &dyn ServerHost, card: bool, emeralds: u32, result: ItemStack, id: &str| {
        let emeralds = ItemCost::new(item(host, "minecraft:emerald", emeralds)?);
        let (a, b) = if card { (ItemCost::new(item(host, league::CARD, 1)?), Some(emeralds)) } else { (emeralds, None) };
        let mut o = MerchantOffer::new(a, b, result, limit, 0, 0.0);
        o.uses = uses.get(id).copied().unwrap_or(0).min(limit);
        o.reward_exp = false;
        Some(o)
    };
    if let Some(card) = item(&*host, league::CARD, 1) {
        offers.extend(offer(&*host, false, 1, card, ""));
    }
    for (id, title) in league::journeys(&data) {
        if let Some(result) = pass(&*host, &id, &title) {
            offers.extend(offer(&*host, true, price, result, &id));
        }
    }
    // The first write makes the trader roll its own goods, which are then taken away.
    let Some(first) = offers.first().cloned() else { return false };
    if !matches!(merchant.add_offer(host, first), Ok(true)) {
        let reply = league::association(host, player, "");
        let _ = p.tell(host, reply);
        return false;
    }
    for i in (0..merchant.offers(&*host).map_or(0, |o| o.len())).rev() {
        merchant.remove_offer(host, i as u32);
    }
    for o in offers {
        if let Err(e) = merchant.add_offer(host, o) {
            eprintln!("[cobblemon] League offer refused: {e:?}");
        }
    }
    true
}

pub(crate) fn traded(host: &mut dyn ServerHost, npc: u32, offer: &MerchantOffer) {
    if api::identity(host, npc).is_none_or(|(class, _)| class != league::ENVOY) {
        return;
    }
    let id = journey_of(&offer.result);
    stock(npc, |s| *s.uses.entry(id.clone().unwrap_or_default()).or_default() = offer.uses);
    if let (Some(id), Some(p)) = (id, host.players().acting_player()) {
        BOUGHT.lock().unwrap().push((p.uuid(), id));
    }
}

fn envoys(host: &dyn ServerHost) -> Vec<(u32, String, [f64; 3], bool)> {
    api::identities()
        .into_iter()
        .filter(|(_, class, _)| class == league::ENVOY)
        .filter_map(|(id, _, marker)| {
            let e = host.entity(id).filter(|_| api::is_npc(host, id))?;
            Some((id, e.level(host)?.dimension().id(host)?.to_string(), e.position(host)?, marker.is_some_and(|m| m["visitor"] == true)))
        })
        .collect()
}

pub(super) fn put(host: &mut dyn ServerHost, level: mod_api::LevelRef, at: [f64; 3], visitor: bool) -> Option<u32> {
    let e = level.spawn_mob(host, api::KIND, at, mod_api::SpawnReason::MobSummoned)?;
    api::initialize(host, e.id(), league::ENVOY, 1, json!({"type":"league_association","visitor":visitor}), None);
    Some(e.id())
}

pub(super) fn tick(host: &mut dyn ServerHost, now: u64, enabled: bool) {
    let bought = std::mem::take(&mut *BOUGHT.lock().unwrap());
    for (player, id) in bought {
        let reply = league::select_journey(host, player, &id);
        if let Some(p) = host.player(player) {
            let _ = p.tell(host, reply);
        }
    }
    if now % 200 != 0 {
        return;
    }
    let players: Vec<(u128, String, [f64; 3])> = host.players().server_players().into_iter().filter_map(|p| location(&*host, p.uuid()).map(|(d, at)| (p.uuid(), d, at))).collect();
    let mut here = envoys(&*host);
    let c = api::settings();
    here.retain(|(id, dim, at, visitor)| {
        let near = players.iter().any(|p| p.1 == *dim && distance(p.2, *at) <= AREA);
        let mut seen = SEEN.lock().unwrap();
        let last = seen.get_or_insert_with(HashMap::new).entry(*id).or_insert(now);
        if near && enabled {
            *last = now;
        }
        if !visitor || enabled && now - *last < c.leagueDespawnTicks as u64 {
            return true;
        }
        seen.as_mut().map(|s| s.remove(id));
        drop(seen);
        if let Some(e) = host.entity(*id) {
            e.discard(host);
        }
        false
    });
    if !enabled || !c.leagueAssociation || !api::spawning_enabled() {
        return;
    }
    for (player, dim, pos) in players {
        if api::rand(5) != 0 || here.iter().any(|e| e.1 == dim && distance(e.2, pos) <= AREA) {
            continue;
        }
        let Some(p) = host.player(player) else { continue };
        let (Some(level), Some(data)) = (p.level(&*host), p.persistent_data(&*host)) else { continue };
        let village = || {
            level
                .entities_in(&*host, [pos[0] - 48.0, pos[1] - 24.0, pos[2] - 48.0], [pos[0] + 48.0, pos[1] + 24.0, pos[2] + 48.0])
                .is_some_and(|all| all.iter().filter(|e| host.merchant(**e).is_some_and(|m| m.profession(&*host).is_some())).count() >= 3)
        };
        if !(league::choosing(&data) && world::has_card(&*host, player) || village()) {
            continue;
        }
        let Some(at) = world::around(&*host, level, pos, 10, 30, 12) else { continue };
        if let Some(id) = put(host, level, at, true) {
            here.push((id, dim, at, true));
            let _ = p.tell(host, tr("envoy_near", vec![Text::literal(at.map(|v| (v.floor() as i32).to_string()).join(" "))]));
        }
    }
}
