//! CobblemonConfig: `config/cobblemon/main.json`, read when the server starts and by `/cobblemonconfig reload`,
//! then written back with every field (Cobblemon.loadConfig/saveConfig). Same names, defaults, IntConstraint
//! clamps and LastChangedVersion resets as the Kotlin class; Gson's shapes (enums by name, ItemDropMethod and
//! IntRange as their strings, identifier sets as string lists). The client reads the same file when it starts;
//! the server sends the few fields the client must agree on in ServerSettingsPacket.
use std::sync::{Arc, RwLock};

use mod_api::{ConfigFiles, ConfigPath, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, PayloadId, ServerHost, Text};
use serde_json::{json, Map, Value};

/// Cobblemon.CONFIG_PATH without the `config/` the service adds.
const FILE: &str = "cobblemon/main.json";
/// Cobblemon.VERSION, written as lastSavedVersion.
const VERSION: &str = "1.8.4";
pub const COMMAND: &str = "cobblemonconfig";
pub const SETTINGS: &str = "cobblemon:server_settings";
pub const OPEN_SCREEN: &str = "cobblemon:open_cobblemon_config_screen";

/// One field: its json name, then its default; `clamp(min, max)` is IntConstraint, `since(v)` LastChangedVersion.
macro_rules! config {
    ($($field:ident : $ty:ty = $default:expr $(, clamp($lo:expr, $hi:expr))? $(, since($ver:expr))? ;)*) => {
        #[allow(non_snake_case)]
        #[derive(Clone, Debug, PartialEq)]
        pub struct Config {
            pub lastSavedVersion: String,
            $(pub $field: $ty,)*
        }

        impl Default for Config {
            fn default() -> Config {
                Config { lastSavedVersion: "0.0.1".into(), $($field: $default.into(),)* }
            }
        }

        impl Config {
            /// Gson's fromJson onto the defaults, then the annotations' rules.
            pub fn from_json(v: &Value) -> Config {
                let d = Config::default();
                let mut c = Config {
                    lastSavedVersion: v["lastSavedVersion"].as_str().map_or(d.lastSavedVersion.clone(), str::to_owned),
                    $($field: Field::read(&v[stringify!($field)]).unwrap_or_else(|| d.$field.clone()),)*
                };
                $(
                    $(if is_later_version($ver, &c.lastSavedVersion) { c.$field = d.$field.clone(); })?
                    $(c.$field = Clamp::clamp(c.$field, $lo, $hi);)?
                )*
                c
            }

            pub fn to_json(&self) -> Value {
                let mut m = Map::new();
                m.insert("lastSavedVersion".into(), json!(self.lastSavedVersion));
                $(m.insert(stringify!($field).into(), Field::write(&self.$field));)*
                Value::Object(m)
            }
        }
    };
}

trait Field: Sized {
    fn read(v: &Value) -> Option<Self>;
    fn write(&self) -> Value;
}

impl Field for bool {
    fn read(v: &Value) -> Option<bool> {
        v.as_bool()
    }
    fn write(&self) -> Value {
        json!(self)
    }
}

impl Field for i32 {
    fn read(v: &Value) -> Option<i32> {
        v.as_f64().map(|n| n as i32)
    }
    fn write(&self) -> Value {
        json!(self)
    }
}

impl Field for f64 {
    fn read(v: &Value) -> Option<f64> {
        v.as_f64()
    }
    fn write(&self) -> Value {
        json!(self)
    }
}

impl Field for String {
    fn read(v: &Value) -> Option<String> {
        v.as_str().map(str::to_owned)
    }
    fn write(&self) -> Value {
        json!(self)
    }
}

/// Sets of identifiers (Gson writes them as string lists).
impl Field for Vec<String> {
    fn read(v: &Value) -> Option<Vec<String>> {
        v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
    }
    fn write(&self) -> Value {
        json!(self)
    }
}

/// Maps kept as Gson wrote them (passiveStatuses: status id to an IntRange string).
impl Field for Map<String, Value> {
    fn read(v: &Value) -> Option<Map<String, Value>> {
        v.as_object().cloned()
    }
    fn write(&self) -> Value {
        Value::Object(self.clone())
    }
}

trait Clamp {
    fn clamp(self, lo: i32, hi: i32) -> Self;
}

impl Clamp for f64 {
    fn clamp(self, lo: i32, hi: i32) -> f64 {
        f64::clamp(self, lo as f64, hi as f64)
    }
}

impl Clamp for i32 {
    fn clamp(self, lo: i32, hi: i32) -> i32 {
        Ord::clamp(self, lo, hi)
    }
}

/// Statuses' configEntry: every persistent status at 180-300 seconds.
fn passive_statuses() -> Map<String, Value> {
    ["poison", "poisonbadly", "paralysis", "frozen", "sleep", "burn"].iter().map(|s| (format!("cobblemon:{s}"), json!("180-300"))).collect()
}

config! {
    maxPokemonLevel: i32 = 100, clamp(1, 1000);
    maxPokemonFriendship: i32 = 255, clamp(0, 1000);
    announceDropItems: bool = true;
    defaultDropItemMethod: String = "on-entity";
    dropAfterDeathAnimation: bool = false;
    ambientPokemonCryTicks: i32 = 1080, since("1.4.0");
    defaultKeyItems: Vec<String> = Vec::<String>::new();
    defaultBoxCount: i32 = 40, clamp(1, 1000), since("1.7.0");
    pokemonSaveIntervalSeconds: i32 = 30, clamp(1, 120);
    storageFormat: String = "nbt";
    preventCompletePartyDeposit: bool = false;
    mongoDBConnectionString: String = "mongodb://localhost:27017";
    mongoDBDatabaseName: String = "cobblemon";
    maxVerticalCorrectionBlocks: i32 = 64, clamp(1, 200);
    minimumLevelRangeMax: i32 = 10, clamp(1, 1000);
    enableSpawning: bool = true;
    worldSpawningBlocklist: Vec<String> = Vec::<String>::new();
    minimumDistanceBetweenEntities: f64 = 8.0;
    maxNearbyBlocksHorizontalRange: i32 = 4;
    maxNearbyBlocksVerticalRange: i32 = 2;
    maxVerticalSpace: i32 = 8;
    spawningZoneDiameter: i32 = 8;
    spawningZoneHeight: i32 = 16;
    ticksBetweenSpawnAttempts: f64 = 20.0;
    minimumSpawningZoneDistanceFromPlayer: f64 = 16.0;
    maximumSpawningZoneDistanceFromPlayer: f64 = 64.0;
    maximumSpawnsPerPass: i32 = 8;
    exportSpawnConfig: bool = false;
    savePokemonToWorld: bool = true;
    exportStarterConfig: bool = false;
    autoUpdateShowdown: bool = true;
    defaultFleeDistance: f64 = 32.0;
    allowExperienceFromPvP: bool = true;
    experienceShareMultiplier: f64 = 0.5;
    awardExperienceToFaintedPokemon: bool = false;
    awardExperienceOnBattleLoss: bool = false;
    luckyEggMultiplier: f64 = 1.5;
    allowSpectating: bool = true;
    experienceMultiplier: f64 = 2.0;
    predationChance: f64 = 0.05;
    pokemonPerChunk: f64 = 1.0;
    pokeSnackPokemonPerChunk: f64 = 2.0;
    passiveStatuses: Map<String, Value> = passive_statuses();
    infiniteHealerCharge: bool = false;
    maxHealerCharge: f64 = 6.0;
    secondsToChargeHealingMachine: f64 = 900.0;
    defaultFaintTimer: i32 = 300;
    faintAwakenHealthPercent: f64 = 0.2;
    healPercent: f64 = 0.05;
    healTimer: i32 = 60;
    baseApricornTreeGenerationChance: f64 = 0.1;
    displayEntityLevelLabel: bool = true;
    displayEntityNameLabel: bool = true;
    displayNameForUnknownPokemon: bool = false;
    displayEntityLabelsWhenCrouchingOnly: bool = false;
    shoulderMountArmorOffsetBlacklist: Vec<String> = Vec::<String>::new();
    shinyRate: f64 = 8192.0;
    fossilMachineAlphaChance: i32 = 20;
    fossilMachineShinyChance: i32 = 100;
    honeySlatherAlphaChance: i32 = 100;
    honeySlatherShinyChance: i32 = 4000;
    shinyNoticeParticlesDistance: f64 = 24.0;
    captureCalculator: String = "cobblemon";
    playerDamagePokemon: bool = true;
    pokemonIntrinsicSizeMin: f64 = 0.95;
    pokemonIntrinsicSizeMax: f64 = 1.05;
    babyPokemonLevelDuration: i32 = 9;
    babyPokemonSizeMultiplier: f64 = 0.9;
    minimumRidingScale: f64 = 0.75;
    appleLeftoversChance: f64 = 0.025;
    maxRootsInArea: i32 = 9, since("1.7.0");
    bigRootPropagationChance: f64 = 0.5, since("1.7.0");
    energyRootChance: f64 = 0.25;
    maxDynamaxLevel: i32 = 10, clamp(0, 10);
    teraTypeRate: f64 = 20.0;
    defaultPasturedPokemonLimit: i32 = 16;
    pastureBlockUpdateTicks: i32 = 40;
    pastureMaxWanderDistance: i32 = 32;
    pastureMaxPerChunk: f64 = 4.0;
    maxInsertedFossilItems: i32 = 2;
    walkingInBattleAnimations: bool = false;
    battleWildMaxDistance: f64 = 12.0;
    tradeMaxDistance: f64 = 12.0;
    battlePvPMaxDistance: f64 = 32.0;
    battleSpectateMaxDistance: f64 = 64.0;
    maxPokedexScanningDetectionRange: f64 = 10.0;
    unlockAllMoveDexMovesByDefault: bool = false;
    infiniteTmUses: bool = false;
    hideUnimplementedPokemonInThePokedex: bool = false;
    summaryPokemonFollowCursor: bool = true;
    partyPortraitAnimations: String = "NEVER_ANIMATE";
    pcProfileAnimations: String = "ANIMATE_SELECTED";
    summaryProfileAnimations: String = "ANIMATE_SELECTED";
    animateBattleTiles: bool = false;
    thirdPersonViewBobbing: bool = true;
    invertPitch: bool = false;
    invertYaw: bool = false;
    xAxisSensitivity: f64 = 1.0;
    yAxisSensitivity: f64 = 1.0;
    swapXAndYAxes: bool = false;
    disableRoll: bool = false;
    displayControlSeconds: i32 = 0;
    infiniteRideStamina: bool = false;
    rememberRidingCamera: bool = false;
    enableInFlightDismounting: bool = false;
    captureBattlePercent: f64 = 100.0, clamp(0, 1000);
    captureFieldPercent: f64 = 100.0, clamp(0, 1000);
    captureBattleAll: bool = false;
    captureBattleFainted: i32 = 1, clamp(0, 2);
    captureFieldFainted: i32 = 1, clamp(0, 2);
    captureFieldAll: bool = false;
    captureBattleEvs: bool = false;
    captureFieldEvs: bool = false;
    pastureUseExceptions: bool = true;
    pastureAllowDamage: String = "";
    indicatorTargetOnly: bool = true;
    indicatorDistance: i32 = 64, clamp(0, 64);
    indicatorNotify: bool = false;
    indicatorOrder: String = "ball,shiny,alpha,gender,size,name";
    indicatorPartyBall: bool = false;
    indicatorStyle: i32 = 0, clamp(0, 47);
    indicatorReveal: bool = false;
    indicatorForms: bool = true;
    indicatorShiny: bool = true;
    indicatorGender: bool = true;
    indicatorSize: bool = true;
    indicatorTraits: bool = true;
    captureTeamXp: bool = true;
    safePastures: bool = true;
    catchIndicator: bool = true;
    battleExtras: bool = true;
    catchRateDisplay: bool = true;
    moveInspector: bool = true;
    captureAnchor: i32 = 0, clamp(0,4);
    captureOffsetX: i32 = 0, clamp(-500,500);
    captureOffsetY: i32 = 0, clamp(-500,500);
    moveDamagePreview: bool = true;
    switchDamagePreview: bool = true;
    captureBreakdown: bool = true;
    captureHideUnknown: bool = false;
    captureComparisons: i32 = 6, clamp(1, 48);
    battlePanelOpacity: i32 = 90, clamp(20, 100);
    battlePopupSeconds: i32 = 3, clamp(0, 10);
    battlePlates: i32 = 1, clamp(0, 3);
    battlePlateBrightness: i32 = 100, clamp(20, 100);
    battleXpSummary: bool = true;
    battleNavigation: bool = true;
    battleTeamCount: bool = true;
    battleSkin: bool = true;
    battleEffectIcons: bool = true;
    battleGimmickTracker: bool = true;
    battleSpeedRange: bool = true;
    battleSwitchHint: bool = true;
    battleStandbyOpacity: i32 = 50, clamp(0, 100);
    battleLogExpanded: bool = false;
    battleLogChat: bool = false;
    battleLogFile: bool = false;
    battleInstantForfeit: bool = false;
    battleInstantRun: bool = false;
    battleAnimationSpeed: i32 = 100, clamp(100, 400);
    localHabitat: bool = true;
    navHideUnknown: bool = false;
    navHideConditions: bool = false;
    navHideNatural: bool = true;
    navKnownHerd: i32 = 50, clamp(0, 100);
    navRadarWidth: i32 = 32, clamp(8, 64);
    navRadarHeight: i32 = 32, clamp(8, 64);
    navFindWeights: String = "shiny=10,ivs=1,ability=2,egg=2";
    navSilhouettes: bool = true;
    navFilter: String = "";
    navOverlay: bool = true;
    navOverlayShape: i32 = 0, clamp(0, 2);
    navOverlayX: i32 = 1000, clamp(0, 1000);
    navOverlayY: i32 = 600, clamp(0, 1000);
    navOverlayScale: i32 = 100, clamp(50, 200);
    navRadarNames: bool = false;
    navArrowOffset: i32 = 0, clamp(-200, 200);
    trainerLeague: bool = true;
    leagueLevelCap: bool = true;
    leagueInitialCap: i32 = 15, clamp(1, 100);
    leagueRelativeCap: i32 = 0, clamp(-100, 100);
    leagueOverLeveling: bool = false;
    leagueSpawnPercent: i32 = 85, clamp(0, 100);
    leagueSpawnMinPercent: i32 = 10, clamp(0, 100);
    leagueSpawnInterval: i32 = 180, clamp(20, 72000);
    leagueSpawnIntervalMax: i32 = 2400, clamp(20, 72000);
    leagueDespawnTicks: i32 = 6000, clamp(200, 72000);
    leagueNeedsCard: bool = false;
    leagueAssociation: bool = true;
    leagueDistanceMin: i32 = 25, clamp(4, 128);
    leagueDistanceMax: i32 = 70, clamp(8, 128);
    leagueDistanceVertical: i32 = 30, clamp(2, 64);
    leagueUniqueRadius: i32 = 500, clamp(0, 4096);
    leagueMaxPerPlayer: i32 = 12, clamp(0, 64);
    leagueMaxTotal: i32 = 60, clamp(0, 512);
    leagueLevelRange: i32 = 25, clamp(0, 100);
    leagueDimensions: String = "minecraft:overworld";
    leagueDimensionsBlocked: String = "";
    leagueBiomes: String = "";
    leagueBiomesBlocked: String = "";
    leagueSight: bool = true;
    leagueSightDistance: i32 = 8, clamp(2, 32);
    leagueSightTicks: i32 = 60, clamp(0, 1200);
    leagueSightLevels: i32 = 16, clamp(0, 100);
    leagueChatMessages: bool = true;
    leagueBubbles: bool = true;
    leagueFreeroamLock: bool = true;
    leagueTypeColors: bool = true;
    leagueTypeSymbols: bool = false;
    enableDebugKeys: bool = false;
    despawnerNearDistance: f64 = 32.0;
    despawnerFarDistance: f64 = 96.0;
    despawnerMinAgeTicks: i32 = 600;
    despawnerMaxAgeTicks: i32 = 3600;
    monitorAlphaRate: i32 = 40;
    monitorShinyRate: i32 = 200;
    typeGemMaxConnected: i32 = 16;
    typeGemMinGrowth: i32 = 8;
    typeGemGrowthChance: f64 = 0.1;
    typeGemInitialExpansionCycles: i32 = 100;
    typeGemTickChance: f64 = 1.0;
}

/// Gson's SerializedName alternates: the old names the spawning fields had.
const ALTERNATES: &[(&str, &str)] = &[
    ("worldSliceDiameter", "spawningZoneDiameter"),
    ("worldSliceHeight", "spawningZoneHeight"),
    ("minimumSliceDistanceFromPlayer", "minimumSpawningZoneDistanceFromPlayer"),
    ("maximumSliceDistanceFromPlayer", "maximumSpawningZoneDistanceFromPlayer"),
    ("BattlePvPMaxDistance", "battlePvPMaxDistance"),
];

/// String.isLaterVersion, including its quirk of answering by length when every shared part is equal.
fn is_later_version(this: &str, other: &str) -> bool {
    if this == other {
        return false;
    }
    let (a, b): (Vec<&str>, Vec<&str>) = (this.split('.').collect(), other.split('.').collect());
    let this_smaller = a.len() <= b.len();
    for i in 0..a.len().min(b.len()) {
        let (Ok(v1), Ok(v2)) = (a[i].parse::<i64>(), b[i].parse::<i64>()) else { return false };
        if v1 > v2 {
            return true;
        } else if v2 > v1 {
            return false;
        }
    }
    !this_smaller
}

static SAVED: RwLock<Option<Arc<Config>>> = RwLock::new(None);
pub(crate) fn saved() -> Arc<Config> { SAVED.read().unwrap().clone().unwrap_or_else(get) }

static CONFIG: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// Cobblemon.config: the loaded config, or the defaults before the server read the file (and on clients).
pub fn get() -> Arc<Config> {
    if let Some(c) = CONFIG.read().unwrap().as_ref() {
        return c.clone();
    }
    let c = Arc::new(Config::default());
    *CONFIG.write().unwrap() = Some(c.clone());
    c
}

/// Parses main.json's text; a broken file gives the defaults, as Cobblemon's catch does.
fn parse(text: &[u8]) -> Config {
    match serde_json::from_slice::<Value>(text) {
        Ok(mut v) if v.is_object() => {
            for (old, new) in ALTERNATES {
                if v.get(new).is_none() {
                    if let Some(x) = v.get(old).cloned() {
                        v[new] = x;
                    }
                }
            }
            Config::from_json(&v)
        }
        _ => {
            eprintln!("[cobblemon] Failed to load the config! Using default config until the following has been addressed: {FILE} is not a JSON object");
            Config::default()
        }
    }
}

/// Registration precedes ConfigFiles. Only inspect our local flag on native clients.
/// Never create or rewrite the config here. The first client tick loads it normally.
pub fn register_debug_keys(cx: &mod_api::RegistrationContext) -> bool {
    if cx.dist() != mod_api::Dist::Client {
        return false;
    }
    let root = match cx.instance_dir() {
        #[cfg(all(unix, not(target_family = "wasm")))]
        Ok(mod_api::InstanceDirectory::Unix(bytes)) => {
            use std::os::unix::ffi::OsStringExt;
            std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes.clone()))
        }
        #[cfg(windows)]
        Ok(mod_api::InstanceDirectory::Windows(wide)) => {
            use std::os::windows::ffi::OsStringExt;
            std::path::PathBuf::from(std::ffi::OsString::from_wide(wide))
        }
        _ => return false,
    };
    debug_keys_at(&root).unwrap_or(false)
}

fn debug_keys_at(root: &std::path::Path) -> Option<bool> {
    fn ordinary(path: &std::path::Path) -> Option<std::fs::Metadata> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { // FILE_ATTRIBUTE_REPARSE_POINT
                return None;
            }
        }
        (!meta.is_symlink()).then_some(meta)
    }

    if !root.is_absolute() || !ordinary(root)?.is_dir() {
        return None;
    }
    let config = root.join("config");
    let file = config.join(FILE);
    if !ordinary(&config)?.is_dir() || !ordinary(file.parent()?)?.is_dir() {
        return None;
    }
    let meta = ordinary(&file)?;
    if !meta.is_file() || meta.len() > mod_api::CONFIG_FILE_MAX {
        return None;
    }
    debug_key_flag(std::fs::File::open(file).ok()?)
}

fn debug_key_flag(reader: impl std::io::Read) -> Option<bool> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader.take(mod_api::CONFIG_FILE_MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > mod_api::CONFIG_FILE_MAX {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).ok()?.get("enableDebugKeys")?.as_bool()
}

#[test]
fn only_an_explicit_local_boolean_enables_debug_keys() {
    assert_eq!(debug_key_flag(&br#"{"enableDebugKeys":true}"#[..]), Some(true));
    assert_eq!(debug_key_flag(&br#"{"enableDebugKeys":false}"#[..]), Some(false));
    assert_eq!(debug_key_flag(&br#"{"enableDebugKeys":"true"}"#[..]), None);
    assert_eq!(debug_key_flag(&b"{}"[..]), None);
    assert_eq!(debug_key_flag(&b"{"[..]), None);
    assert_eq!(debug_keys_at(std::path::Path::new(".")), None);
    assert_eq!(debug_key_flag(std::io::repeat(b' ')), None);
}

/// Cobblemon.initializeConfig: read main.json (defaults when missing), then save it with lastSavedVersion set.
pub fn load_files(files: &dyn ConfigFiles) {
    let Ok(path) = ConfigPath::new(FILE) else { return };
    let c = match files.read(&path) {
        Ok(bytes) => parse(&bytes),
        Err(_) => Config::default(),
    };
    save(files, c.clone());
    let raw = Config { lastSavedVersion: VERSION.into(), ..c };
    *SAVED.write().unwrap() = Some(Arc::new(raw.clone()));
    *CONFIG.write().unwrap() = Some(Arc::new(crate::addons::runtime(raw)));
}

/// Cobblemon.saveConfig: the config with every field, lastSavedVersion set.
pub fn save(files: &dyn ConfigFiles, mut c: Config) {
    c.lastSavedVersion = VERSION.into();
    let Ok(path) = ConfigPath::new(FILE) else { return };
    let text = serde_json::to_string_pretty(&c.to_json()).unwrap_or_default();
    if let Err(e) = files.write(&path, text.as_bytes()) {
        eprintln!("[cobblemon] Failed to save the config! {e}");
    }
}

/// Changes this client's saved preferences outside the settings screen.
pub fn update(files: &dyn ConfigFiles, change: impl FnOnce(&mut Config)) {
    let mut c = (*saved()).clone();
    change(&mut c);
    save(files, c);
    load_files(files);
}

/// Cobblemon.reloadConfig on the server: the config, then the best spawner's.
pub fn load(host: &dyn ServerHost) {
    load_files(host.config_files());
    crate::spawn::best_config::load(host.config_files());
    crate::npc::load_league(host.config_files());
    crate::pokedex::load_explorer(host.config_files());
}

pub fn register_commands(out: &mut Vec<mod_api::Command>) {
    out.push(mod_api::Command::new(COMMAND));
    out.push(mod_api::Command::op(&format!("{COMMAND} reload"), 2));
}

/// CobblemonConfigCommand: bare, OpenCobblemonConfigScreenPacket to the player (no feedback); `reload`,
/// Cobblemon.reloadConfig, the settings to every player, then the feedback line.
pub fn run_command(host: &mut dyn ServerHost, source: &mod_api::CommandSource, reload: bool) -> Option<Text> {
    if !reload {
        let mod_api::CommandSource::Player { player, .. } = source else { return None };
        if let Some(p) = host.player(player.uuid()) {
            let _ = p.send_payload(host, &PayloadId(OPEN_SCREEN.into()), PayloadBytes(vec![]));
        }
        return None;
    }
    load(&*host);
    for p in host.players().server_players() {
        send_settings(host, p.uuid());
    }
    Some(Text::translate("cobblemon.command.cobblemon_config.reload", vec![]))
}

/// Cobblemon.sendServerSettingsPacketToPlayer.
pub fn send_settings(host: &mut dyn ServerHost, player: u128) {
    let c = get();
    let msg = json!([c.preventCompletePartyDeposit, c.displayEntityLevelLabel, c.displayEntityNameLabel, c.maxPokemonLevel,
        c.maxPokemonFriendship, c.maxDynamaxLevel, c.unlockAllMoveDexMovesByDefault,
        c.pokemonIntrinsicSizeMin as f32, c.pokemonIntrinsicSizeMax as f32, c.localHabitat, c.catchRateDisplay]);
    if let Some(p) = host.player(player) {
        let _ = p.send_payload(host, &PayloadId(SETTINGS.into()), PayloadBytes(msg.to_string().into_bytes()));
    }
}

static SERVER_SETTINGS: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// ServerSettings: the local config with the server's synced fields over it, once a ServerSettingsPacket came.
pub fn settings() -> Arc<Config> {
    SERVER_SETTINGS.read().unwrap().clone().unwrap_or_else(get)
}

/// Clear per-server overrides on disconnect or after editing the integrated server config.
pub(crate) fn clear_server_settings() {
    *SERVER_SETTINGS.write().unwrap() = None;
}

/// ServerSettings with a packet's fields over the local config.
fn apply_settings(mut c: Config, v: &Value) -> Option<Config> {
    let b = |i: usize| v[i].as_bool();
    let n = |i: usize| v[i].as_i64().map(|n| n as i32);
    let f = |i: usize| v[i].as_f64().map(|x| x as f32 as f64);
    c.preventCompletePartyDeposit = b(0)?;
    c.displayEntityLevelLabel = b(1)?;
    c.displayEntityNameLabel = b(2)?;
    c.maxPokemonLevel = n(3)?;
    c.maxPokemonFriendship = n(4)?;
    c.maxDynamaxLevel = n(5)?;
    c.unlockAllMoveDexMovesByDefault = b(6)?;
    c.pokemonIntrinsicSizeMin = f(7)?;
    c.pokemonIntrinsicSizeMax = f(8)?;
    c.localHabitat = b(9).unwrap_or(false);
    c.catchRateDisplay = b(10).unwrap_or(false);
    Some(c)
}

pub struct SettingsHandler;

impl IPayloadHandler for SettingsHandler {
    /// ServerSettingsPacketHandler.
    fn handle(&self, payload: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        let v: Value = serde_json::from_slice(&payload.0).unwrap_or_default();
        if let Some(c) = apply_settings((*get()).clone(), &v) {
            *SERVER_SETTINGS.write().unwrap() = Some(Arc::new(crate::addons::runtime(c)));
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn reads_clamps_and_resets() {
    let c = parse(br#"{"lastSavedVersion":"1.6.0","maxPokemonLevel":5000,"defaultBoxCount":12,"shinyRate":4096,"worldSliceDiameter":12,"enableSpawning":false}"#);
    assert_eq!(c.maxPokemonLevel, 1000);
    // defaultBoxCount changed in 1.7.0, after the 1.6.0 save: back to its default.
    assert_eq!(c.defaultBoxCount, 40);
    assert_eq!((c.shinyRate, c.spawningZoneDiameter, c.enableSpawning), (4096.0, 12, false));
    let c2 = parse(br#"{"lastSavedVersion":"1.8.4","defaultBoxCount":12}"#);
    assert_eq!(c2.defaultBoxCount, 12);
    assert_eq!(parse(b"not json"), Config::default());
    // A full round trip keeps every field.
    let mut d = Config::default();
    d.lastSavedVersion = VERSION.into();
    assert_eq!(Config::from_json(&d.to_json()), d);
    assert!(is_later_version("1.7.0", "1.6.0") && !is_later_version("1.7.0", "1.8.4") && !is_later_version("1.7.0", "1.7.0"));
    assert_eq!(d.to_json()["passiveStatuses"]["cobblemon:sleep"], "180-300");
    let s = apply_settings(Config::default(), &json!([true, false, true, 50, 100, 5, true, 0.9, 1.1])).unwrap();
    assert!(s.preventCompletePartyDeposit && !s.displayEntityLevelLabel && s.unlockAllMoveDexMovesByDefault);
    assert_eq!((s.maxPokemonLevel, s.maxDynamaxLevel, s.pokemonIntrinsicSizeMax), (50, 5, 1.1f32 as f64));
    assert!(apply_settings(Config::default(), &json!([true])).is_none());
}

#[test]
fn addons_start_on_and_the_core_alone_stays_plain() {
    let old = Config::from_json(&json!({"lastSavedVersion":"1.8.4"}));
    let mut v = old.to_json();
    let plain = crate::addons::runtime(old.clone()).to_json();
    for f in crate::config_screen::OPTIONAL {
        // On as soon as its addon is installed; without the addon it never runs.
        assert_eq!((&v[f.name], &plain[f.name]), (&json!(true), &json!(false)), "{}", f.name);
        // Turning it off is remembered.
        v[f.name] = json!(false);
        assert_eq!(Config::from_json(&v).to_json()[f.name], false);
    }
    let mut enabled = old;
    enabled.localHabitat = true;
    let legacy = json!([true,false,true,50,100,5,true,0.9,1.1]);
    assert!(!apply_settings(enabled, &legacy).unwrap().localHabitat);
}

#[test]
fn optional_settings_are_independent_and_have_one_owner() {
    use crate::config_screen::OPTIONAL;
    assert_eq!(OPTIONAL.len(),8);
    let detail=Config::from_json(&json!({"captureComparisons":99,"captureAnchor":5,"captureOffsetY":-600,"battlePanelOpacity":0}));
    assert_eq!((detail.captureComparisons,detail.captureAnchor,detail.captureOffsetY,detail.battlePanelOpacity),(48,4,-500,20));
    let mut names = std::collections::HashSet::new();
    for f in crate::config_fields::FIELDS.iter().chain(OPTIONAL).chain(crate::config_screen::BATTLE_DETAIL).chain(crate::config_screen::EXPLORER_DETAIL).chain(crate::config_screen::LEAGUE_DETAIL).chain(crate::config_screen::ESSENTIALS_DETAIL) {
        assert!(names.insert(f.name), "duplicate setting {}", f.name);
    }
    let mut config = Config::default().to_json();
    for mask in 0..(1usize << OPTIONAL.len()) {
        for (i, field) in OPTIONAL.iter().enumerate() {
            config[field.name] = json!(mask & (1 << i) != 0);
        }
        let saved = Config::from_json(&config).to_json();
        for field in OPTIONAL {
            assert_eq!(saved[field.name], config[field.name], "{}", field.name);
        }
    }
}

#[test]
fn essentials_accepts_decimal_xp_and_legacy_settings() {
    let c = Config::from_json(&json!({"captureBattlePercent":87.625, "captureFieldPercent":50,
        "pastureAllowDamage":"minecraft:lava", "indicatorDistance":900}));
    assert_eq!((c.captureBattlePercent, c.captureFieldPercent), (87.625, 50.0));
    assert!(c.pastureUseExceptions && c.indicatorTargetOnly);
    assert_eq!(c.indicatorDistance, 64);
    let d = Config::from_json(&json!({"captureBattlePercent":-1.2,"captureFieldPercent":1000.5, "indicatorDistance":-1}));
    assert_eq!((d.captureBattlePercent,d.captureFieldPercent,d.indicatorDistance), (0.,1000.,0));
}
