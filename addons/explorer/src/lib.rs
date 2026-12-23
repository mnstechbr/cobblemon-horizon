//! Optional native extension for Cobblemon. Linked by the Horizon launcher.
use mod_api::{Hooks, RegistrationContext};

mod implementation;

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, _r: &mut dyn mod_api::Registrar, _cx: &RegistrationContext) {
        implementation::install();
        cobblemon::addons::activate(cobblemon::addons::EXPLORER);
    }
    fn loot_table_load(
        &self,
        _: &dyn mod_api::DataLoadContext,
        ev: &mut mod_api::LootTableLoadEvent<'_>,
    ) {
        implementation::loot::load(ev);
    }
}
