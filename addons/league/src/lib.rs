//! Optional native extension for Cobblemon. Linked by the Horizon launcher.
use mod_api::{Hooks, RegistrationContext};

mod implementation;

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _cx: &RegistrationContext) {
        implementation::blocks::register(r);
        implementation::install();
        cobblemon::addons::activate(cobblemon::addons::LEAGUE);
    }
    fn right_click_block(&self, side: mod_api::HostSide<'_>, ev: &mut mod_api::RightClickBlockEvent<'_>) -> mod_api::Flow {
        implementation::blocks::click(side, ev)
    }
    fn trade_with_villager(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::TradeWithVillagerEvent<'_>) {
        implementation::traded(host, ev.merchant, ev.offer);
    }
    fn server_stopping(&self, host: &mut dyn mod_api::ServerHost, _: &mut mod_api::ServerStoppingEvent) {
        implementation::stop(host);
    }
}
