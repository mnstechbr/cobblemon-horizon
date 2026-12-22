//! Wild Pokémon AI lives in crate::ai (the Pokémon brain, owned and wild alike); this keeps spawn's calls.
use mod_api::ServerHost;

/// LivingEntity.baseTick's breath for canBreatheUnderwater species: no air lost under water.
pub fn breathes(host: &mut dyn ServerHost, entity: u32, kind: &str) -> bool {
    crate::ai::breathes(kind, || crate::render::published(host, entity).0)
}

pub fn left(entity: u32) {
    crate::ai::left(entity);
}

pub fn tick(host: &mut dyn ServerHost, wild: &[u32]) {
    crate::ai::tick(host, wild);
    crate::interactions::tick_wild(host, wild);
}
