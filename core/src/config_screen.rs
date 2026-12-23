//! CobblemonConfigScreen (client/gui/config): `/cobblemonconfig` sends OpenCobblemonConfigScreenPacket and the
//! client opens this list of every annotated config field, grouped by category, over a copy of its local config.
//! Done saves the copy and reloads (Cobblemon.saveConfig + reloadConfig). Same header (search box), list rows
//! (label, value widget, reset button), tooltips, filter and footer as the Kotlin, drawn with vanilla widgets.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::client::hud_layout::Blend;
use mod_api::client::widgets::{Button, Outcome, TextField, WidgetId, Widgets};
use mod_api::{ClientHost, DrawContext, GuiDraw, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadHandleError, Text};
use serde_json::{json, Value};

use crate::battle::ui::{style, text};
use crate::config::{self, Config};
use crate::config_fields::{Field, Kind, ACCENTS, FIELDS, MARKS};

pub(crate) const ESSENTIALS_DETAIL: &[Field] = &[
    Field { name: "captureBattlePercent", kind: Kind::Double, category: "addon_essentials_detail", lang: "addon_captureBattlePercent", server: true },
    Field { name: "captureFieldPercent", kind: Kind::Double, category: "addon_essentials_detail", lang: "addon_captureFieldPercent", server: true },
    Field { name: "captureBattleFainted", kind: Kind::Int(Some((0, 2))), category: "addon_essentials_detail", lang: "addon_captureBattleFainted", server: true },
    Field { name: "captureFieldFainted", kind: Kind::Int(Some((0, 2))), category: "addon_essentials_detail", lang: "addon_captureFieldFainted", server: true },
    Field { name: "captureBattleAll", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_captureBattleAll", server: true },
    Field { name: "captureFieldAll", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_captureFieldAll", server: true },
    Field { name: "captureBattleEvs", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_captureBattleEvs", server: true },
    Field { name: "captureFieldEvs", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_captureFieldEvs", server: true },
    Field { name: "pastureUseExceptions", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_pastureUseExceptions", server: true },
    Field { name: "indicatorDistance", kind: Kind::Int(Some((0, 64))), category: "addon_essentials_detail", lang: "addon_indicatorDistance", server: false },
    Field { name: "indicatorTargetOnly", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorTargetOnly", server: false },
    Field { name: "pastureAllowDamage", kind: Kind::Str, category: "addon_essentials_detail", lang: "addon_pastureAllowDamage", server: true },
    Field { name: "indicatorNotify", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorNotify", server: false },
    Field { name: "indicatorOrder", kind: Kind::Str, category: "addon_essentials_detail", lang: "addon_indicatorOrder", server: false },
    Field { name: "indicatorPartyBall", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorPartyBall", server: false },
    Field { name: "indicatorStyle", kind: Kind::Int(Some((0, 47))), category: "addon_essentials_detail", lang: "addon_indicatorStyle", server: false },
    Field { name: "indicatorReveal", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorReveal", server: false },
    Field { name: "indicatorForms", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorForms", server: false },
    Field { name: "indicatorShiny", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorShiny", server: false },
    Field { name: "indicatorGender", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorGender", server: false },
    Field { name: "indicatorSize", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorSize", server: false },
    Field { name: "indicatorTraits", kind: Kind::Bool, category: "addon_essentials_detail", lang: "addon_indicatorTraits", server: false },
];

pub(crate) const BATTLE_DETAIL: &[Field] = &[
    Field { name: "moveDamagePreview", kind: Kind::Bool, category: "addon_battle", lang: "addon_moveDamagePreview", server: false },
    Field { name: "switchDamagePreview", kind: Kind::Bool, category: "addon_battle", lang: "addon_switchDamagePreview", server: false },
    Field { name: "captureBreakdown", kind: Kind::Bool, category: "addon_battle", lang: "addon_captureBreakdown", server: false },
    Field { name: "captureHideUnknown", kind: Kind::Bool, category: "addon_battle", lang: "addon_captureHideUnknown", server: false },
    Field { name: "captureComparisons", kind: Kind::Int(Some((1, 48))), category: "addon_battle", lang: "addon_captureComparisons", server: false },
    Field { name: "battlePanelOpacity", kind: Kind::Int(Some((20, 100))), category: "addon_battle", lang: "addon_battlePanelOpacity", server: false },
    Field { name: "battlePopupSeconds", kind: Kind::Int(Some((0, 10))), category: "addon_battle", lang: "addon_battlePopupSeconds", server: false },
    Field { name: "battlePlates", kind: Kind::Int(Some((0, 3))), category: "addon_battle", lang: "addon_battlePlates", server: false },
    Field { name: "battlePlateBrightness", kind: Kind::Int(Some((20, 100))), category: "addon_battle", lang: "addon_battlePlateBrightness", server: false },
    Field { name: "battleXpSummary", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleXpSummary", server: false },
    Field { name: "battleNavigation", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleNavigation", server: false },
    Field { name: "battleTeamCount", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleTeamCount", server: false },
    Field { name: "battleSkin", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleSkin", server: false },
    Field { name: "battleEffectIcons", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleEffectIcons", server: false },
    Field { name: "battleGimmickTracker", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleGimmickTracker", server: false },
    Field { name: "battleSpeedRange", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleSpeedRange", server: false },
    Field { name: "battleSwitchHint", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleSwitchHint", server: false },
    Field { name: "battleStandbyOpacity", kind: Kind::Int(Some((0, 100))), category: "addon_battle", lang: "addon_battleStandbyOpacity", server: false },
    Field { name: "battleLogExpanded", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleLogExpanded", server: false },
    Field { name: "battleLogChat", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleLogChat", server: false },
    Field { name: "battleLogFile", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleLogFile", server: false },
    Field { name: "battleInstantForfeit", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleInstantForfeit", server: false },
    Field { name: "battleInstantRun", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleInstantRun", server: true },
    Field { name: "battleAnimationSpeed", kind: Kind::Int(Some((100, 400))), category: "addon_battle", lang: "addon_battleAnimationSpeed", server: true },
    Field { name: "captureAnchor", kind: Kind::Int(Some((0, 4))), category: "addon_battle", lang: "addon_captureAnchor", server: false },
    Field { name: "captureOffsetX", kind: Kind::Int(Some((-500, 500))), category: "addon_battle", lang: "addon_captureOffsetX", server: false },
    Field { name: "captureOffsetY", kind: Kind::Int(Some((-500, 500))), category: "addon_battle", lang: "addon_captureOffsetY", server: false },
];

pub(crate) const EXPLORER_DETAIL: &[Field] = &[
    Field { name: "navHideUnknown", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navHideUnknown", server: true },
    Field { name: "navHideConditions", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navHideConditions", server: true },
    Field { name: "navHideNatural", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navHideNatural", server: true },
    Field { name: "navKnownHerd", kind: Kind::Int(Some((0, 100))), category: "addon_explorer", lang: "addon_navKnownHerd", server: true },
    Field { name: "navRadarWidth", kind: Kind::Int(Some((8, 64))), category: "addon_explorer", lang: "addon_navRadarWidth", server: true },
    Field { name: "navRadarHeight", kind: Kind::Int(Some((8, 64))), category: "addon_explorer", lang: "addon_navRadarHeight", server: true },
    Field { name: "navFindWeights", kind: Kind::Str, category: "addon_explorer", lang: "addon_navFindWeights", server: true },
    Field { name: "navSilhouettes", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navSilhouettes", server: false },
    Field { name: "navFilter", kind: Kind::Str, category: "addon_explorer", lang: "addon_navFilter", server: false },
    Field { name: "navOverlay", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navOverlay", server: false },
    Field { name: "navOverlayShape", kind: Kind::Int(Some((0, 2))), category: "addon_explorer", lang: "addon_navOverlayShape", server: false },
    Field { name: "navOverlayX", kind: Kind::Int(Some((0, 1000))), category: "addon_explorer", lang: "addon_navOverlayX", server: false },
    Field { name: "navOverlayY", kind: Kind::Int(Some((0, 1000))), category: "addon_explorer", lang: "addon_navOverlayY", server: false },
    Field { name: "navOverlayScale", kind: Kind::Int(Some((50, 200))), category: "addon_explorer", lang: "addon_navOverlayScale", server: false },
    Field { name: "navRadarNames", kind: Kind::Bool, category: "addon_explorer", lang: "addon_navRadarNames", server: false },
    Field { name: "navArrowOffset", kind: Kind::Int(Some((-200, 200))), category: "addon_explorer", lang: "addon_navArrowOffset", server: false },
];

pub(crate) const LEAGUE_DETAIL: &[Field] = &[
    Field { name: "leagueLevelCap", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueLevelCap", server: true },
    Field { name: "leagueInitialCap", kind: Kind::Int(Some((1, 100))), category: "addon_league", lang: "addon_leagueInitialCap", server: true },
    Field { name: "leagueRelativeCap", kind: Kind::Int(Some((-100, 100))), category: "addon_league", lang: "addon_leagueRelativeCap", server: true },
    Field { name: "leagueOverLeveling", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueOverLeveling", server: true },
    Field { name: "leagueSpawnPercent", kind: Kind::Int(Some((0, 100))), category: "addon_league", lang: "addon_leagueSpawnPercent", server: true },
    Field { name: "leagueSpawnMinPercent", kind: Kind::Int(Some((0, 100))), category: "addon_league", lang: "addon_leagueSpawnMinPercent", server: true },
    Field { name: "leagueSpawnInterval", kind: Kind::Int(Some((20, 72000))), category: "addon_league", lang: "addon_leagueSpawnInterval", server: true },
    Field { name: "leagueSpawnIntervalMax", kind: Kind::Int(Some((20, 72000))), category: "addon_league", lang: "addon_leagueSpawnIntervalMax", server: true },
    Field { name: "leagueDespawnTicks", kind: Kind::Int(Some((200, 72000))), category: "addon_league", lang: "addon_leagueDespawnTicks", server: true },
    Field { name: "leagueNeedsCard", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueNeedsCard", server: true },
    Field { name: "leagueAssociation", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueAssociation", server: true },
    Field { name: "leagueDistanceMin", kind: Kind::Int(Some((4, 128))), category: "addon_league", lang: "addon_leagueDistanceMin", server: true },
    Field { name: "leagueDistanceMax", kind: Kind::Int(Some((8, 128))), category: "addon_league", lang: "addon_leagueDistanceMax", server: true },
    Field { name: "leagueDistanceVertical", kind: Kind::Int(Some((2, 64))), category: "addon_league", lang: "addon_leagueDistanceVertical", server: true },
    Field { name: "leagueUniqueRadius", kind: Kind::Int(Some((0, 4096))), category: "addon_league", lang: "addon_leagueUniqueRadius", server: true },
    Field { name: "leagueMaxPerPlayer", kind: Kind::Int(Some((0, 64))), category: "addon_league", lang: "addon_leagueMaxPerPlayer", server: true },
    Field { name: "leagueMaxTotal", kind: Kind::Int(Some((0, 512))), category: "addon_league", lang: "addon_leagueMaxTotal", server: true },
    Field { name: "leagueLevelRange", kind: Kind::Int(Some((0, 100))), category: "addon_league", lang: "addon_leagueLevelRange", server: true },
    Field { name: "leagueDimensions", kind: Kind::Str, category: "addon_league", lang: "addon_leagueDimensions", server: true },
    Field { name: "leagueDimensionsBlocked", kind: Kind::Str, category: "addon_league", lang: "addon_leagueDimensionsBlocked", server: true },
    Field { name: "leagueBiomes", kind: Kind::Str, category: "addon_league", lang: "addon_leagueBiomes", server: true },
    Field { name: "leagueBiomesBlocked", kind: Kind::Str, category: "addon_league", lang: "addon_leagueBiomesBlocked", server: true },
    Field { name: "leagueSight", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueSight", server: true },
    Field { name: "leagueSightDistance", kind: Kind::Int(Some((2, 32))), category: "addon_league", lang: "addon_leagueSightDistance", server: true },
    Field { name: "leagueSightTicks", kind: Kind::Int(Some((0, 1200))), category: "addon_league", lang: "addon_leagueSightTicks", server: true },
    Field { name: "leagueSightLevels", kind: Kind::Int(Some((0, 100))), category: "addon_league", lang: "addon_leagueSightLevels", server: true },
    Field { name: "leagueChatMessages", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueChatMessages", server: true },
    Field { name: "leagueBubbles", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueBubbles", server: true },
    Field { name: "leagueFreeroamLock", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueFreeroamLock", server: true },
    Field { name: "leagueTypeColors", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueTypeColors", server: false },
    Field { name: "leagueTypeSymbols", kind: Kind::Bool, category: "addon_league", lang: "addon_leagueTypeSymbols", server: false },
];

pub(crate) const OPTIONAL: &[Field] = &[
    Field { name: "captureTeamXp", kind: Kind::Bool, category: "addon_essentials", lang: "addon_captureTeamXp", server: true },
    Field { name: "safePastures", kind: Kind::Bool, category: "addon_essentials", lang: "addon_safePastures", server: true },
    Field { name: "catchIndicator", kind: Kind::Bool, category: "addon_essentials", lang: "addon_catchIndicator", server: false },
    Field { name: "battleExtras", kind: Kind::Bool, category: "addon_battle", lang: "addon_battleExtras", server: true },
    Field { name: "catchRateDisplay", kind: Kind::Bool, category: "addon_battle", lang: "addon_catchRateDisplay", server: true },
    Field { name: "moveInspector", kind: Kind::Bool, category: "addon_battle", lang: "addon_moveInspector", server: false },
    Field { name: "localHabitat", kind: Kind::Bool, category: "addon_explorer", lang: "addon_localHabitat", server: true },
    Field { name: "trainerLeague", kind: Kind::Bool, category: "addon_league", lang: "addon_trainerLeague", server: true },
];

const MOD: &str = "cobblemon";
const HEADER: f32 = 45.0;
const FOOTER: f32 = 33.0;
const SLOT_W: f32 = 340.0;
const SLOT_H: f32 = 22.0;
const RESET_W: f32 = 40.0;
const PADDING: f32 = 4.0;
const WIDGET_W: f32 = 110.0 - RESET_W - PADDING;
const WIDGET_H: f32 = SLOT_H - PADDING;
const LABEL_MAX_W: f32 = SLOT_W - RESET_W - WIDGET_W - PADDING * 2.0;
/// EditBox's default text colour and ChatFormatting.RED.
const TEXT_COLOR: u32 = 0xFFE0E0E0;
const RED: u32 = 0xFFFF5555;

struct Row {
    /// None for a category row (its lang id in `cat`).
    field: Option<&'static Field>,
    cat: &'static str,
    widget: Option<WidgetId>,
    reset: Option<WidgetId>,
    /// The edit box's last accepted text (its filter rejects the rest).
    last: String,
    /// An int's constraint error replaces the tooltip.
    error: bool,
}

struct State {
    clone: Value,
    default: Value,
    hide_server: bool,
    rows: Vec<Row>,
    search: String,
    scroll: f32,
    size: [f32; 2],
    chrome: Widgets,
    search_id: WidgetId,
    done_id: WidgetId,
    list: Widgets,
    dragging_bar: bool,
    ticks: u32,
    close: bool,
    order: Option<Order>,
}

/// Label element order editor, over the list: drag a row or use its arrows.
struct Order {
    items: [usize; 6],
    widgets: Widgets,
    up: [WidgetId; 6],
    down: [WidgetId; 6],
    done: WidgetId,
    dragging: Option<usize>,
}

const ORDER_ROW: f32 = 20.0;
const ORDER_W: f32 = 200.0;

impl Order {
    fn new(raw: &str) -> Order {
        let mut widgets = Widgets::new();
        let mut button = |label: Text| widgets.add_button(Button::new([0.0; 4], label));
        let up = std::array::from_fn(|_| button(Text::literal("↑")));
        let down = std::array::from_fn(|_| button(Text::literal("↓")));
        let done = button(Text::translate("gui.done", vec![]));
        Order { items: crate::essentials_api::label_order(raw), widgets, up, down, done, dragging: None }
    }

    fn origin(size: [f32; 2]) -> [f32; 2] {
        [((size[0] - ORDER_W) / 2.0).floor(), ((size[1] - ORDER_ROW * 6.0) / 2.0 - 4.0).floor().max(38.0)]
    }

    fn row_at(size: [f32; 2], mouse: [f32; 2]) -> Option<usize> {
        let [x, y] = Order::origin(size);
        let i = ((mouse[1] - y) / ORDER_ROW).floor();
        (mouse[0] >= x && mouse[0] < x + ORDER_W && (0.0..6.0).contains(&i)).then_some(i as usize)
    }

    fn layout(&mut self, size: [f32; 2]) {
        let [x, y] = Order::origin(size);
        for i in 0..6 {
            let top = y + i as f32 * ORDER_ROW + 1.0;
            for (id, left, on) in [(self.up[i], x + ORDER_W - 40.0, i > 0), (self.down[i], x + ORDER_W - 20.0, i < 5)] {
                if let Some(b) = self.widgets.button_mut(id) {
                    b.rect = [left, top, 18.0, ORDER_ROW - 2.0];
                    b.active = on;
                }
            }
        }
        if let Some(b) = self.widgets.button_mut(self.done) {
            b.rect = [x, y + ORDER_ROW * 6.0 + 6.0, ORDER_W, 20.0];
        }
    }

    /// Moves one row to another place, the rows between shifting by one.
    fn shift(&mut self, from: usize, to: usize) {
        if from < to { self.items[from..=to].rotate_left(1); } else { self.items[to..=from].rotate_right(1); }
    }

    fn text(&self) -> String {
        self.items.map(|i| crate::essentials_api::LABEL_ELEMENTS[i]).join(",")
    }

    fn draw(&mut self, host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2], settings: &Value) {
        let size = d.size();
        self.layout(size);
        let [x, y] = Order::origin(size);
        let cx = (size[0] / 2.0).floor();
        let mut centred = |d: &mut dyn DrawContext, t: Text, y: f32| {
            let w = host.text_width(&t).unwrap_or(0) as f32;
            text(d, t, cx - (w / 2.0).floor(), y, 1.0, 1.0, true, None);
        };
        centred(d, Text::translate("cobblemon.essentials.order.title", vec![]), y - 32.0);
        let mut config = Config::from_json(settings);
        config.indicatorOrder = self.text();
        let aspects = ["shiny".to_owned(), "alpha".to_owned(), "female".to_owned()];
        let name = Text::translate("cobblemon.species.eevee.name", vec![]);
        if let Some((label, _)) = crate::essentials_api::hooks().and_then(|h| (h.badge)(2, &aspects, 1.0, name, false, &config)) {
            let w = host.text_width(&label).unwrap_or(0) as f32;
            d.fill([cx - (w / 2.0).floor() - 3.0, y - 18.0, w + 6.0, 12.0], 0x80000000);
            centred(d, label, y - 16.0);
        }
        for (i, item) in self.items.iter().enumerate() {
            let top = y + i as f32 * ORDER_ROW;
            let held = self.dragging == Some(i);
            d.fill([x, top + 1.0, ORDER_W, ORDER_ROW - 2.0], if held { 0xC0606070 } else { 0xA0202028 });
            let key = format!("cobblemon.essentials.order.{}", crate::essentials_api::LABEL_ELEMENTS[*item]);
            text(d, Text::translate(key, vec![]), x + 6.0, top + 6.0, 1.0, 1.0, true, None);
        }
        let _ = self.widgets.draw(d, host, mouse);
    }

    /// True once the editor is finished.
    fn outcome(&mut self, o: Outcome) -> bool {
        let Outcome::Pressed(id) = o else { return false };
        if let Some(i) = self.up.iter().position(|b| *b == id).filter(|i| *i > 0) {
            self.shift(i, i - 1);
        } else if let Some(i) = self.down.iter().position(|b| *b == id).filter(|i| *i < 5) {
            self.shift(i, i + 1);
        }
        id == self.done
    }
}

#[test]
fn label_order_editor_moves_rows_and_saves_every_element() {
    let mut o = Order::new("name,ball");
    assert_eq!(o.text(), "name,ball,shiny,alpha,gender,size");
    o.shift(0, 5);
    assert_eq!(o.text(), "ball,shiny,alpha,gender,size,name");
    o.shift(4, 1);
    assert_eq!(o.text(), "ball,size,shiny,alpha,gender,name");
    let up = o.up;
    assert!(!o.outcome(Outcome::Pressed(up[0])) && !o.outcome(Outcome::Pressed(up[5])));
    assert_eq!(o.text(), "ball,size,shiny,alpha,name,gender");
    assert!(o.outcome(Outcome::Pressed(o.done)));
    let [x, y] = Order::origin([427.0, 240.0]);
    assert_eq!(Order::row_at([427.0, 240.0], [x + 5.0, y + ORDER_ROW * 2.5]), Some(2));
    assert_eq!(Order::row_at([427.0, 240.0], [x + 5.0, y - 1.0]), None);
}

/// Closes the editor and stores its order in the settings being edited.
fn finish_order(host: &dyn ClientHost, s: &mut State) {
    if let Some(o) = s.order.take() {
        s.clone["indicatorOrder"] = json!(o.text());
        filter(host, s);
    }
}

static S: Mutex<Option<State>> = Mutex::new(None);
static OPENING: AtomicBool = AtomicBool::new(false);

pub struct OpenHandler;

impl IPayloadHandler for OpenHandler {
    /// OpenCobblemonConfigScreenHandler.
    fn handle(&self, _: PayloadBytes, _: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        OPENING.store(true, Ordering::Relaxed);
        Ok(())
    }
}

pub fn is_open() -> bool {
    S.lock().unwrap().is_some()
}

pub fn client_tick(host: &mut dyn ClientHost) {
    // Cobblemon's client init reads the config; config files are not reachable during client_setup.
    static LOADED: AtomicBool = AtomicBool::new(false);
    if !LOADED.swap(true, Ordering::Relaxed) {
        crate::config::load_files(host.config_files());
    }
    if OPENING.swap(false, Ordering::Relaxed) {
        let mut chrome = Widgets::new();
        let mut field = TextField::new([0.0; 4], 250);
        field.rect[3] = WIDGET_H;
        let search_id = chrome.add_text_field(field);
        let done_id = chrome.add_button(Button::new([0.0, 0.0, SLOT_W / 2.0, 20.0], Text::translate("gui.done", vec![])));
        let mut s = State {
            clone: config::saved().to_json(),
            default: Config::default().to_json(),
            hide_server: host.client_session().client_server().is_some_and(|c| !c.integrated_local),
            rows: vec![],
            search: String::new(),
            scroll: 0.0,
            size: [0.0; 2],
            chrome,
            search_id,
            done_id,
            list: Widgets::new(),
            dragging_bar: false,
            ticks: 0,
            close: false,
            order: None,
        };
        filter(&*host, &mut s);
        *S.lock().unwrap() = Some(s);
        host.mod_screen_open(MOD);
        return;
    }
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    s.ticks += 1;
    if s.close {
        *g = None;
        drop(g);
        host.mod_screen_close(MOD);
    } else if s.ticks > 2 && host.mod_screen() != Some(MOD) {
        *g = None;
    }
}

/// CobblemonConfigVariable.filter: the translated label without accents (NFD minus \p{M}) contains the text,
/// case ignored.
fn matches(host: &dyn ClientHost, f: &Field, text: &str) -> bool {
    let key = format!("cobblemon.config.ui.{}", f.lang);
    let label: String = host.translate(&key).unwrap_or(key).chars().filter_map(strip).collect();
    label.to_lowercase().contains(&text.to_lowercase())
}

fn strip(c: char) -> Option<char> {
    if MARKS.iter().any(|&(a, b)| (a..=b).contains(&(c as u32))) {
        return None;
    }
    Some(ACCENTS.binary_search_by_key(&c, |p| p.0).map_or(c, |i| ACCENTS[i].1))
}

/// The value as its widget shows it (getConfigValueAsString), or the button's label.
fn shown(host: &dyn ClientHost, f: &Field, v: &Value) -> String {
    match f.kind {
        Kind::Bool => host.translate(if v.as_bool() == Some(true) { "gui.yes" } else { "gui.no" }).unwrap_or_default(),
        Kind::Int(_) => v.as_i64().unwrap_or(0).to_string(),
        Kind::Float => format!("{:?}", v.as_f64().unwrap_or(0.0) as f32),
        Kind::Double => format!("{:?}", v.as_f64().unwrap_or(0.0)),
        Kind::Str => v.as_str().unwrap_or("").to_owned(),
        Kind::Enum(values) => {
            let name = values.iter().find(|e| Some(e.0) == v.as_str()).map_or("", |e| e.1).to_lowercase();
            let key = format!("cobblemon.config.ui.{}.{name}", f.lang);
            host.translate(&key).unwrap_or(key)
        }
    }
}

/// The value the default config has (Float compared as the Kotlin Float).
fn is_default(s: &State, f: &Field) -> bool {
    let (a, b) = (&s.clone[f.name], &s.default[f.name]);
    match f.kind {
        Kind::Float => a.as_f64().map(|x| x as f32) == b.as_f64().map(|x| x as f32),
        _ => a == b,
    }
}

/// filterConfigurations: a category shows when the text is blank or one of its variables matches, with the
/// variables that match; then the scroll is kept within the new maximum. The rows' widgets are rebuilt.
fn filter(host: &dyn ClientHost, s: &mut State) {
    let text = s.search.clone();
    let blank = text.trim().is_empty();
    s.rows.clear();
    s.list = Widgets::new();
    let fields: Vec<&'static Field> = FIELDS.iter().chain(OPTIONAL).chain(BATTLE_DETAIL).chain(EXPLORER_DETAIL).chain(LEAGUE_DETAIL).chain(ESSENTIALS_DETAIL).filter(|f| crate::addons::visible(f.category) && !(s.hide_server && f.server)).collect();
    let mut i = 0;
    while i < fields.len() {
        let cat = fields[i].category;
        let vars: Vec<&'static Field> = fields[i..].iter().take_while(|f| f.category == cat).copied().collect();
        i += vars.len();
        let shown_vars: Vec<&'static Field> = vars.into_iter().filter(|f| blank || matches(host, f, &text)).collect();
        if shown_vars.is_empty() && !blank {
            continue;
        }
        s.rows.push(Row { field: None, cat, widget: None, reset: None, last: String::new(), error: false });
        for f in shown_vars {
            let value = shown(host, f, &s.clone[f.name]);
            let widget = match f.kind {
                _ if f.name == "indicatorOrder" => s.list.add_button(Button::new([0.0, 0.0, WIDGET_W, WIDGET_H], Text::translate("cobblemon.essentials.order.edit", vec![]))),
                Kind::Bool | Kind::Enum(_) => s.list.add_button(Button::new([0.0, 0.0, WIDGET_W, WIDGET_H], Text::literal(value.clone()))),
                _ => {
                    let mut t = TextField::new([0.0, 0.0, WIDGET_W, WIDGET_H], 250);
                    t.set_value(&value);
                    s.list.add_text_field(t)
                }
            };
            let reset = s.list.add_button(Button::new([0.0, 0.0, RESET_W, WIDGET_H], Text::translate("cobblemon.config.ui.reset", vec![])));
            s.rows.push(Row { field: Some(f), cat, widget: Some(widget), reset: Some(reset), last: value, error: false });
        }
    }
    for r in 0..s.rows.len() {
        update_reset(s, r);
    }
    s.scroll = s.scroll.min(max_scroll(s));
}

fn update_reset(s: &mut State, r: usize) {
    let (Some(f), Some(id)) = (s.rows[r].field, s.rows[r].reset) else { return };
    let on = !is_default(s, f);
    if let Some(b) = s.list.button_mut(id) {
        b.active = on;
    }
}

fn list_rect(s: &State) -> [f32; 4] {
    [0.0, HEADER, s.size[0], s.size[1] - HEADER - FOOTER]
}

fn max_scroll(s: &State) -> f32 {
    (s.rows.len() as f32 * SLOT_H - (list_rect(s)[3] - 4.0)).max(0.0)
}

fn row_top(s: &State, i: usize) -> f32 {
    HEADER + 4.0 - s.scroll + i as f32 * SLOT_H
}

/// Places the header, footer and rows for the current size and scroll.
fn layout(s: &mut State, size: [f32; 2]) {
    s.size = size;
    s.scroll = s.scroll.clamp(0.0, max_scroll(s));
    let cx = (size[0] / 2.0).floor();
    if let Some(t) = s.chrome.text_field_mut(s.search_id) {
        t.rect = [cx - SLOT_W / 4.0, 18.0, SLOT_W / 2.0, WIDGET_H];
    }
    if let Some(b) = s.chrome.button_mut(s.done_id) {
        b.rect = [cx - SLOT_W / 4.0, size[1] - FOOTER + 6.0, SLOT_W / 2.0, 20.0];
    }
    let x = cx - SLOT_W / 2.0;
    for i in 0..s.rows.len() {
        let top = row_top(s, i);
        let (w, r) = (s.rows[i].widget, s.rows[i].reset);
        if let Some(r) = r.and_then(|id| s.list.button_mut(id)) {
            r.rect = [x + SLOT_W - RESET_W, top, RESET_W, WIDGET_H];
        }
        let wr = [x + SLOT_W - RESET_W - WIDGET_W - PADDING, top, WIDGET_W, WIDGET_H];
        if let Some(id) = w {
            if let Some(b) = s.list.button_mut(id) {
                b.rect = wr;
            } else if let Some(t) = s.list.text_field_mut(id) {
                t.rect = wr;
            }
        }
    }
}

/// The hovered row's tooltip (CobblemonConfigVariableList.renderWidget).
fn tooltip(host: &dyn ClientHost, s: &State, mouse: [f32; 2]) -> Option<Text> {
    let l = list_rect(s);
    let cx = (s.size[0] / 2.0).floor();
    if !(mouse[0] >= cx - SLOT_W / 2.0 && mouse[0] <= cx + SLOT_W / 2.0 && mouse[1] >= l[1] && mouse[1] <= l[1] + l[3]) {
        return None;
    }
    let i = ((mouse[1] - l[1] + s.scroll - 4.0) / SLOT_H).floor();
    let row = s.rows.get(usize::try_from(i as i64).ok()?)?;
    let f = row.field?;
    let key = format!("cobblemon.config.ui.{}.tooltip", f.lang);
    if let Kind::Enum(values) = f.kind {
        let name = values.iter().find(|e| Some(e.0) == s.clone[f.name].as_str()).map_or("", |e| e.1).to_lowercase();
        let k = format!("cobblemon.config.ui.{}.{name}.tooltip", f.lang);
        return Some(Text::literal(host.translate(&k).unwrap_or(k)));
    }
    if row.error {
        let (lo, hi) = match f.kind {
            Kind::Int(Some(bounds)) => bounds,
            Kind::Double if matches!(f.name, "captureBattlePercent" | "captureFieldPercent") => (0, 1000),
            _ => return None,
        };
        let err = Text::translate("cobblemon.config.ui.error.int_constraint", vec![Text::literal(lo.to_string()), Text::literal(hi.to_string())])
            .with_style(style(false, false, Some("red")));
        if host.translate(&key).is_none() { return Some(err); }
        return Some(Text::translate(key, vec![]).append(Text::literal("\n")).append(err));
    }
    if f.name == "indicatorStyle" {
        let index = s.clone[f.name].as_i64().unwrap_or_default() as i32;
        let ball = crate::render::indicator_ball(index);
        return Some(Text::translate(format!("item.cobblemon.{ball}"), vec![]));
    }
    host.translate(&key).map(|_| Text::translate(key, vec![]))
}

/// AbstractWidget.renderScrollingString: centred in [x0, x1], or sliding back and forth when wider.
fn scrolling_text(host: &dyn ClientHost, d: &mut dyn DrawContext, t: Text, r: [f32; 4]) {
    let w = host.text_width(&t).unwrap_or(0) as f32;
    let y = ((r[1] * 2.0 + r[3] - 9.0) / 2.0).floor() + 1.0;
    let avail = r[2];
    if w > avail {
        let over = w - avail;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64) / 1000.0;
        // RenderHelper.renderScrollingString with minScrollVelocity 10.
        let period = (over as f64 * 0.5).max(3.0).min(2.0 * over as f64 / 10.0);
        let a = ((std::f64::consts::FRAC_PI_2) * (std::f64::consts::TAU * secs / period).cos()).sin() / 2.0 + 0.5;
        let off = (a * over as f64) as i32;
        if d.push_clip(r).is_ok() {
            text(d, t, r[0] - off as f32, y, 1.0, 1.0, true, None);
            let _ = d.pop_clip();
        }
    } else {
        let c = ((r[0] + r[0] + avail) / 2.0).floor().clamp(r[0] + (w / 2.0).floor(), r[0] + avail - (w / 2.0).floor());
        text(d, t, c - (w / 2.0).floor(), y, 1.0, 1.0, true, None);
    }
}

/// A blit of a repeating 32-wide texture over `r` from texel `uv` on: the engine's GUI textures do not wrap, so the
/// area is cut at the texture's edges into one blit per piece.
pub(crate) fn tile(out: &mut Vec<GuiDraw>, tex: &'static str, r: [f32; 4], uv: [f32; 2], th: i32) {
    let [x0, y0, x1, y1] = [r[0] as i32, r[1] as i32, (r[0] + r[2]) as i32, (r[1] + r[3]) as i32];
    let (tw, u0, v0) = (32, uv[0] as i32, uv[1] as i32);
    let mut y = y0;
    while y < y1 {
        let v = (v0 + y - y0).rem_euclid(th);
        let h = (th - v).min(y1 - y);
        let mut x = x0;
        while x < x1 {
            let u = (u0 + x - x0).rem_euclid(tw);
            let w = (tw - u).min(x1 - x);
            out.push(GuiDraw::Blit { texture: tex.into(), blend: Blend::Textured, x, y, w, h, uv: [u as f32, v as f32], src: [w, h], tex: [tw, th], color: 0xFFFFFFFF });
            x += w;
        }
        y += h;
    }
}

pub fn draw(host: &dyn ClientHost, d: &mut dyn DrawContext, mouse: [f32; 2]) {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    let size = d.size();
    layout(s, size);
    let (w, h) = (size[0], size[1]);
    let cx = (w / 2.0).floor();
    host.apply_screen_blur();
    d.draw_menu_background([0.0, 0.0, w, h], true);
    if let Some(mut o) = s.order.take() {
        o.draw(host, d, mouse, &s.clone);
        s.order = Some(o);
        return;
    }
    let l = list_rect(s);
    // renderListBackground and renderListSeparators.
    let mut quads = vec![];
    tile(&mut quads, "gui/inworld_menu_list_background", l, [l[0] + l[2], l[1] + l[3] + s.scroll.floor()], 32);
    tile(&mut quads, "gui/inworld_header_separator", [0.0, l[1] - 2.0, w, 2.0], [0.0, 0.0], 2);
    tile(&mut quads, "gui/inworld_footer_separator", [0.0, l[1] + l[3], w, 2.0], [0.0, 0.0], 2);
    let _ = d.gui_paint(&quads);
    text(d, Text::translate("cobblemon.config.ui.search_configurations", vec![]), cx - SLOT_W / 4.0, 9.0, 1.0, 1.0, true, None);
    let _ = s.chrome.draw(d, host, mouse);
    if d.push_clip(l).is_ok() {
        let x = cx - SLOT_W / 2.0;
        for (i, row) in s.rows.iter().enumerate() {
            let top = row_top(s, i);
            if top + SLOT_H < l[1] || top > l[1] + l[3] {
                continue;
            }
            match row.field {
                None => {
                    let t = Text::translate(format!("cobblemon.config.ui.category.{}", row.cat), vec![]).with_style(style(false, false, Some("yellow")));
                    let tw = host.text_width(&t).unwrap_or(0) as f32;
                    text(d, t, cx, top + 4.0, 1.0, 1.0, true, Some(tw));
                }
                Some(f) => scrolling_text(host, d, Text::translate(format!("cobblemon.config.ui.{}", f.lang), vec![]), [x, top, LABEL_MAX_W, WIDGET_H]),
            }
        }
        let inside = mouse[1] >= l[1] && mouse[1] <= l[1] + l[3];
        let _ = s.list.draw(d, host, if inside { mouse } else { [-1.0, -1.0] });
        let _ = d.pop_clip();
    }
    crate::commands::editor::scrollbar(d, l, s.rows.len() as f32 * SLOT_H, s.scroll, cx - SLOT_W / 2.0 + SLOT_W + PADDING);
    if let Some(t) = tooltip(host, s, mouse) {
        let lines = host.text_split(&t, 170).unwrap_or_default();
        let _ = d.gui_tooltip(&lines, mouse);
    }
}

fn in_list(s: &State, mouse: [f32; 2]) -> bool {
    let l = list_rect(s);
    mouse[1] >= l[1] && mouse[1] < l[1] + l[3]
}

fn bar_x(s: &State) -> f32 {
    (s.size[0] / 2.0).floor() - SLOT_W / 2.0 + SLOT_W + PADDING
}

pub fn click(host: &dyn ClientHost, mouse: [f32; 2], mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if let Some(o) = &mut s.order {
        let pressed = o.widgets.mouse_pressed(host, mouse, 0, mods);
        if matches!(pressed, Outcome::Pressed(_)) {
            if o.outcome(pressed) { finish_order(host, s); }
        } else {
            o.dragging = Order::row_at(s.size, mouse);
        }
        return true;
    }
    if in_list(s, mouse) {
        s.chrome.set_focus(host, None);
        if max_scroll(s) > 0.0 && mouse[0] >= bar_x(s) && mouse[0] < bar_x(s) + 6.0 {
            s.dragging_bar = true;
            return true;
        }
        let o = s.list.mouse_pressed(host, mouse, 0, mods);
        list_outcome(host, s, o);
    } else {
        s.list.set_focus(host, None);
        let o = s.chrome.mouse_pressed(host, mouse, 0, mods);
        chrome_outcome(host, s, o);
    }
    true
}

pub fn release() {
    if let Some(s) = S.lock().unwrap().as_mut() {
        s.dragging_bar = false;
        if let Some(o) = &mut s.order {
            o.dragging = None;
            o.widgets.mouse_released(0);
        }
        s.list.mouse_released(0);
        s.chrome.mouse_released(0);
    }
}

pub fn drag(host: &dyn ClientHost, mouse: [f32; 2], delta: [f32; 2]) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if let Some(o) = &mut s.order {
        if let (Some(from), Some(to)) = (o.dragging, Order::row_at(s.size, mouse)) && from != to {
            o.shift(from, to);
            o.dragging = Some(to);
        }
        return true;
    }
    if s.dragging_bar {
        // AbstractScrollArea's drag: the content moves max/(height - scroller) per pixel.
        let l = list_rect(s);
        let rows = s.rows.len() as f32 * SLOT_H;
        let len = (l[3] * l[3] / rows).floor().clamp(32.0, l[3] - 8.0);
        let k = (max_scroll(s) / (l[3] - len)).max(1.0);
        s.scroll = (s.scroll + delta[1] * k).clamp(0.0, max_scroll(s));
        return true;
    }
    s.list.mouse_dragged(host, mouse, 0).handled() | s.chrome.mouse_dragged(host, mouse, 0).handled()
}

pub fn scroll(mouse: [f32; 2], dy: f64) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if s.order.is_none() && in_list(s, mouse) {
        s.scroll = (s.scroll - dy as f32 * SLOT_H / 2.0).clamp(0.0, max_scroll(s));
    }
    true
}

pub fn key(host: &dyn ClientHost, key: &str, mods: u32) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if let Some(o) = &mut s.order {
        let done = if key == "key.keyboard.escape" { true } else {
            let pressed = o.widgets.key_pressed(host, key, mods);
            o.outcome(pressed)
        };
        if done { finish_order(host, s); }
        return true;
    }
    if key == "key.keyboard.escape" {
        return false;
    }
    let o = s.chrome.key_pressed(host, key, mods);
    chrome_outcome(host, s, o);
    let o = s.list.key_pressed(host, key, mods);
    list_outcome(host, s, o);
    true
}

pub fn char_typed(host: &dyn ClientHost, ch: char) -> bool {
    let mut g = S.lock().unwrap();
    let Some(s) = g.as_mut() else { return false };
    if s.order.is_some() { return true; }
    let o = s.chrome.char_typed(host, ch);
    chrome_outcome(host, s, o);
    let o = s.list.char_typed(host, ch);
    list_outcome(host, s, o);
    true
}

fn chrome_outcome(host: &dyn ClientHost, s: &mut State, o: Outcome) {
    match o {
        Outcome::Changed(id) if id == s.search_id => {
            s.search = s.chrome.text_field(id).map(|t| t.value().to_owned()).unwrap_or_default();
            filter(host, s);
        }
        Outcome::Pressed(id) if id == s.done_id => {
            // doneButtonClick: saveConfig(clonedConfig), reloadConfig, close.
            let files = host.config_files();
            config::save(files, Config::from_json(&s.clone));
            config::load_files(files);
            if host.client_session().client_server().is_some_and(|c| c.integrated_local) {
                config::clear_server_settings();
            }
            crate::spawn::best_config::load(files);
            s.close = true;
        }
        _ => {}
    }
}

/// Whether `t` passes the edit box's filter for `kind`.
fn accepts(kind: &Kind, t: &str) -> bool {
    match kind {
        Kind::Int(_) => t.parse::<i32>().is_ok() || t.trim().is_empty() || t == "-",
        Kind::Float => t.parse::<f32>().is_ok() || t.trim().is_empty() || t == "." || t == "-",
        Kind::Double => t.parse::<f64>().is_ok() || t.trim().is_empty() || t == "." || t == "-",
        _ => true,
    }
}

fn list_outcome(host: &dyn ClientHost, s: &mut State, o: Outcome) {
    let id = match o {
        Outcome::Pressed(id) | Outcome::Changed(id) => id,
        _ => return,
    };
    let Some(r) = s.rows.iter().position(|row| row.widget == Some(id) || row.reset == Some(id)) else { return };
    let f = s.rows[r].field.expect("variable row");
    if s.rows[r].reset == Some(id) {
        // The reset button: the default value, shown again.
        s.clone[f.name] = s.default[f.name].clone();
        if f.name == "indicatorOrder" { update_reset(s, r); return; }
        let v = shown(host, f, &s.clone[f.name]);
        set_display(s, r, &v);
        s.rows[r].last = v;
        // setValue runs the int responder again: a default is within its constraint.
        s.rows[r].error = false;
        if let Some(tf) = s.list.text_field_mut(id_of(s, r)) {
            tf.text_color = TEXT_COLOR;
        }
    } else if f.name == "indicatorOrder" {
        s.order = Some(Order::new(s.clone[f.name].as_str().unwrap_or("")));
        return;
    } else if let Kind::Bool | Kind::Enum(_) = f.kind {
        s.clone[f.name] = match f.kind {
            Kind::Enum(values) => {
                let i = values.iter().position(|e| Some(e.0) == s.clone[f.name].as_str()).unwrap_or(0);
                json!(values[(i + 1) % values.len()].0)
            }
            _ => json!(s.clone[f.name].as_bool() != Some(true)),
        };
        let v = shown(host, f, &s.clone[f.name]);
        set_display(s, r, &v);
    } else {
        let t = s.list.text_field(id).map(|t| t.value().to_owned()).unwrap_or_default();
        if !accepts(&f.kind, &t) {
            let last = s.rows[r].last.clone();
            set_display(s, r, &last);
            return;
        }
        s.rows[r].last = t.clone();
        // The responders: a parseable value is stored, as the field's type.
        match f.kind {
            Kind::Str => s.clone[f.name] = json!(t),
            Kind::Int(clamp) => {
                let Ok(n) = t.parse::<i32>() else { return };
                s.clone[f.name] = json!(n);
                if let Some((lo, hi)) = clamp {
                    let ok = (lo..=hi).contains(&(n as i64));
                    s.rows[r].error = !ok;
                    if let Some(tf) = s.list.text_field_mut(id) {
                        tf.text_color = if ok { TEXT_COLOR } else { RED };
                    }
                }
            }
            Kind::Float => match t.parse::<f32>() {
                Ok(x) => s.clone[f.name] = json!(x as f64),
                Err(_) => return,
            },
            Kind::Double => match t.parse::<f64>() {
                Ok(x) if matches!(f.name, "captureBattlePercent" | "captureFieldPercent") => {
                    let ok = (0.0..=1000.0).contains(&x);
                    s.rows[r].error = !ok;
                    if let Some(tf) = s.list.text_field_mut(id) {
                        tf.text_color = if ok { TEXT_COLOR } else { RED };
                    }
                    if ok { s.clone[f.name] = json!(x); }
                }
                Ok(x) if x.is_finite() => s.clone[f.name] = json!(x),
                _ => return,
            },
            _ => {}
        }
    }
    update_reset(s, r);
}

fn id_of(s: &State, r: usize) -> WidgetId {
    s.rows[r].widget.expect("variable row")
}

fn set_display(s: &mut State, r: usize, v: &str) {
    let Some(id) = s.rows[r].widget else { return };
    if let Some(b) = s.list.button_mut(id) {
        b.label = Text::literal(v.to_owned());
    } else if let Some(t) = s.list.text_field_mut(id) {
        t.set_value(v);
    }
}

#[cfg(test)]
#[test]
fn filters_like_the_edit_boxes() {
    assert!(accepts(&Kind::Int(None), "-") && accepts(&Kind::Int(None), "") && !accepts(&Kind::Int(None), "1.5"));
    assert!(accepts(&Kind::Float, ".") && accepts(&Kind::Float, "1.") && !accepts(&Kind::Float, "1a"));
    assert_eq!(strip('é'), Some('e'));
    assert_eq!(strip('\u{301}'), None);
    assert_eq!(format!("{:?}", 0.1f64 as f32), "0.1");
}
