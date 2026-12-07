//! Cobblemon's packed team string (BattleRegistry.kt `packTeam`), the layout Cobblemon's Showdown fork reads:
//! NAME||UUID|HP|STATUS|STATUS_TURNS|ITEM|ABILITY|MOVES|PP|NATURE|EVS|GENDER|IVS|SHINY|LEVEL|HAPPINESS,BALL,HPTYPE,GMAX,DMAX,TERA,

#[derive(Clone, Debug, PartialEq)]
pub struct MoveSlot {
    pub id: String,
    pub pp: u32,
    pub max_pp: u32,
}

pub struct BattleMon {
    pub uuid: String,
    pub species: String,
    pub level: u32,
    pub ability: String,
    pub moves: Vec<MoveSlot>,
    /// None = full health.
    pub hp: Option<u32>,
    pub nature: String,
    /// M, F or N.
    pub gender: String,
    /// "hp,atk,def,spa,spd,spe", empty for Showdown's default.
    pub ivs: String,
    /// Showdown item id (HeldItemProvider.provideShowdownId), empty for none.
    pub item: String,
    /// Showdown status name (par, slp, ...), empty for none.
    pub status: String,
    /// "hp,atk,def,spa,spd,spe", empty for Showdown's default.
    pub evs: String,
    pub happiness: u32,
}

impl BattleMon {
    /// For tests: hardy, male, default IVs. Real Pokémon come from `party::Pokemon::to_battle`.
    pub fn new(species: &str, level: u32, ability: &str, moves: &[(&str, u32)]) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        BattleMon {
            uuid: format!("00000000-0000-0000-0000-{n:012x}"),
            species: species.into(),
            level,
            ability: ability.into(),
            moves: moves.iter().map(|&(id, pp)| MoveSlot { id: id.into(), pp, max_pp: pp }).collect(),
            hp: None,
            nature: "hardy".into(),
            gender: "M".into(),
            ivs: String::new(),
            item: String::new(),
            status: String::new(),
            evs: String::new(),
            happiness: 70,
        }
    }
}

fn id(s: &str) -> String {
    s.replace('_', "")
}

pub fn pack_team(team: &[BattleMon]) -> String {
    team.iter()
        .map(|p| {
            let moves = p.moves.iter().map(|m| id(&m.id)).collect::<Vec<_>>().join(",");
            let pp = p.moves.iter().map(|m| format!("{}/{}", m.pp, m.max_pp)).collect::<Vec<_>>().join(",");
            let hp = p.hp.map(|h| h.to_string()).unwrap_or_default();
            // BattleRegistry.packTeam: sleep and freeze last 2 turns, the others until cured.
            let turns = if matches!(p.status.as_str(), "slp" | "frz") { "2" } else { "-1" };
            format!(
                "{}||{}|{hp}|{}|{turns}|{}|{}|{moves}|{pp}|{}|{}|{}|{}||{}|{},pokeball,,,,,",
                id(&p.species), p.uuid, p.status, p.item, id(&p.ability), p.nature, p.evs, p.gender, p.ivs, p.level, p.happiness
            )
        })
        .collect::<Vec<_>>()
        .join("]")
}

#[cfg(test)]
#[test]
fn packs_like_kotlin() {
    let mut m = BattleMon::new("bulbasaur", 5, "overgrow", &[("tackle", 35), ("vine_whip", 25)]);
    m.uuid = "u".into();
    assert_eq!(pack_team(&[m]), "bulbasaur||u|||-1||overgrow|tackle,vinewhip|35/35,25/25|hardy||M|||5|70,pokeball,,,,,");
    let mut m = BattleMon::new("bulbasaur", 5, "overgrow", &[("tackle", 35)]);
    (m.uuid, m.item, m.status, m.evs, m.happiness) = ("u".into(), "leftovers".into(), "slp".into(), "4,0,0,0,0,0".into(), 90);
    assert_eq!(pack_team(&[m]), "bulbasaur||u||slp|2|leftovers|overgrow|tackle|35/35|hardy|4,0,0,0,0,0|M|||5|90,pokeball,,,,,");
}
