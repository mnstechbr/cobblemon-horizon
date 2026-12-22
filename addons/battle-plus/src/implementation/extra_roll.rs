// Non-default base priorities and critical denominators from the embedded
// Showdown Moves table and Gen 9 critical roll. No hidden item or ability modifiers.
fn base_roll(id: &str, status: bool) -> (i8, u8) {
    match id {
        "trickroom" => (-7, 0),
        "roar" | "teleport" | "whirlwind" => (-6, 0),
        "circlethrow" | "dragontail" => (-6, 24),
        "counter" | "mirrorcoat" => (-5, 0),
        "avalanche" | "revenge" => (-4, 24),
        "beakblast" | "focuspunch" | "shelltrap" => (-3, 24),
        "vitalthrow" => (-1, 24),
        "comeuppance" | "endeavor" | "finalgambit" | "guardianofalola" | "metalburst"
        | "naturesmadness" | "psywave" | "ruination" | "superfang" | "dragonrage" | "fissure"
        | "guillotine" | "horndrill" | "nightshade" | "seismictoss" | "sheercold" | "sonicboom" => {
            (0, 0)
        }
        "flowertrick" | "frostbreath" | "stormthrow" | "surgingstrikes" | "wickedblow" => (0, 1),
        "10000000voltthunderbolt" => (0, 2),
        "aeroblast" | "aircutter" | "aquacutter" | "attackorder" | "blazekick" | "crabhammer"
        | "crosschop" | "crosspoison" | "drillrun" | "esperwing" | "ivycudgel" | "karatechop"
        | "leafblade" | "nightslash" | "poisontail" | "psychocut" | "razorleaf" | "razorwind"
        | "shadowclaw" | "skyattack" | "slash" | "snipeshot" | "spacialrend" | "stoneedge"
        | "triplearrows" => (0, 8),
        "bide" | "babydolleyes" | "iondeluge" | "powder" => (1, 0),
        "accelerock" | "aquajet" | "bulletpunch" | "iceshard" | "jetpunch" | "machpunch"
        | "quickattack" | "shadowsneak" | "suckerpunch" | "thunderclap" | "vacuumwave"
        | "watershuriken" => (1, 24),
        "allyswitch" | "followme" | "ragepowder" => (2, 0),
        "extremespeed" | "feint" | "firstimpression" | "zippyzap" => (2, 24),
        "craftyshield" | "quickguard" | "spotlight" | "wideguard" => (3, 0),
        "fakeout" | "upperhand" => (3, 24),
        "banefulbunker" | "burningbulwark" | "detect" | "endure" | "kingsshield" | "magiccoat"
        | "maxguard" | "obstruct" | "protect" | "silktrap" | "snatch" | "spikyshield" => (4, 0),
        "helpinghand" => (5, 0),
        _ if status => (0, 0),
        _ => (0, 24),
    }
}
