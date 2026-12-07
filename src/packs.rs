//! Cobblemon.builtinPacks, registered as CobblemonNeoForge.onAddPackFindersEvent does: each pack whose needed mods are
//! all installed, titled with its literal name, at the top; ALWAYS_ENABLED packs are required, the rest optional
//! (NeoForge selects no DEFAULT_ENABLED pack either). Files copied by tools/convert_compat.py.
use mod_api::{AddPackFindersEvent, Identifier, PackPosition, PackRegistration, PackType, RegistrationContext, text::Text};
use std::sync::OnceLock;

/// Installed mod ids, kept from registration: pack discovery's host has no `is_loaded` (it panics there).
static MODS: OnceLock<Vec<String>> = OnceLock::new();

pub fn remember_mods(cx: &RegistrationContext) {
    let _ = MODS.set(cx.mods().ids().map(str::to_owned).collect());
}

/// (id, name, type, always enabled, needed mods)
const PACKS: &[(&str, &str, PackType, bool, &[&str])] = &[
    ("adorncompatibility", "Adorn Compatibility", PackType::ClientResources, true, &["adorn"]),
    ("gyaradosjump", "Gyarados Jump Patterns", PackType::ClientResources, false, &[]),
    ("regionbiasforms", "Region Bias Forms", PackType::ClientResources, false, &[]),
    ("uniqueshinyforms", "Shinies for Magikarp Jump", PackType::ClientResources, false, &[]),
    ("repurposedstructurescobblemon", "Repurposed Structures Cobblemon", PackType::ServerData, false, &["repurposed_structures"]),
];

pub fn add_pack_finders(ev: &mut AddPackFindersEvent<'_>) {
    let installed = |m: &str| MODS.get().is_some_and(|ids| ids.iter().any(|i| i == m));
    let kind = ev.packs.pack_type();
    for &(id, name, ty, always, needed) in PACKS {
        if ty != kind || !needed.iter().all(|m| installed(m)) {
            continue;
        }
        let dir = if ty == PackType::ClientResources { "resourcepacks" } else { "datapacks" };
        let Ok(loc) = Identifier::parse(&format!("cobblemon:assets/cobblemon/{dir}/{id}")) else { continue };
        let mut pack = PackRegistration::new(loc, ty, Text::literal(name));
        pack.always_active = always;
        pack.position = PackPosition::Top;
        if let Err(e) = ev.packs.add_pack_finders(pack) {
            eprintln!("Failed to register built-in pack {id}: {e:?}");
        }
    }
}
