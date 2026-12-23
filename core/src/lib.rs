//! Cobblemon port. Blocks/items/worldgen come from content files; plants.rs grows berries and apricorns;
//! render.rs draws every Pokémon (entity types in data/cobblemon/horizon/entity_type/) with Cobblemon's
//! own Bedrock models, animations, posers and resolvers.
#![recursion_limit = "256"]
/// eprintln! that never panics: the game may run with stderr closed (a broken pipe panicked the server tick).
macro_rules! eprintln {
    ($($t:tt)*) => {{ use std::io::Write as _; let _ = writeln!(std::io::stderr(), $($t)*); }};
}
/// A named scope in Horizon's profiler (`horizon-ctl profile`), so a capture shows which part of a tick costs; idle otherwise.
macro_rules! timed {
    ($($f:ident)::+ ($($a:expr),*)) => {{ let _g = mod_api::profiling::guard(concat!("cobblemon:", stringify!($($f)::+))); $($f)::+($($a),*) }};
}

/// Full sky and block light in Horizon's packing (sky*16 in bits 0..8, block*16 in 8..16), not vanilla's 0xF000F0.
pub(crate) const FULL_BRIGHT: u32 = 0xF0F0;

pub mod addons;
pub mod essentials_api;
pub mod league_api;
pub mod explorer_api;
pub mod battle_api;
mod advancements;
mod ball;
mod boat;
mod bug_report;
mod aspects;
mod ai;
mod battle;
mod blocks;
mod capture;
mod commands;
mod config;
mod config_fields;
mod config_screen;
mod cosmetics;
mod dispenser;
mod cooking;
mod evolution;
#[doc(hidden)]
pub use evolution::capture_structure_references;
mod fishing;
mod healing;
mod fossil;
mod gamerules;
mod gilded;
mod interactions;
mod items;
mod molang;
mod npc;
mod particles;
mod party;
mod pc;
mod plants;
mod pokedex;
mod properties;
mod render;
mod riding;
mod shoulder;
mod spawn;
#[doc(hidden)]
pub use spawn::capture_state_solidity;
mod species;
mod starter;
mod trade;
mod pasture;
mod packs;
mod world;
mod toast;
mod sound;
mod safe_pos;
mod stats;

use std::sync::Arc;

use mod_api::{
    AddClientReloadListenersEvent, ClientHost, FileToIdConverter, Hooks, Identifier, LoopContext, PlaySoundEvent,
    RegisterEntityRenderersEvent, RegistrationContext,
};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn component_types(&self, _: &RegistrationContext, event: &mut mod_api::ComponentTypesEvent<'_>) {
        event.types.extend(cooking::COMPONENTS.map(str::to_owned));
        event.types.push(cooking::CRAFTED.to_owned());
        event.types.extend(["cobblemon:tm_move".to_owned(), "cobblemon:bait".to_owned()]);
    }

    fn register(&self, r: &mut dyn mod_api::Registrar, cx: &RegistrationContext) {
        packs::remember_mods(cx);
        bug_report::remember(cx);
        // The CobblemonGameRules this port reads; 26.x rule ids are snake_case.
        let _ = r.game_rule_bool("cobblemon:healers_heal_pc", "minecraft:misc", false);
        let _ = r.game_rule_bool("cobblemon:do_pokemon_loot", "minecraft:drops", true);
        gamerules::register(r);
        plants::register(r);
        fishing::register(r);
        pokedex::scan::register(r);
        particles::register(r);
        ai::register_food_particles(r);
        pc::block::register(r);
        healing::register(r);
        boat::register(r);
        gilded::register(r);
        fossil::block::register(r);
        cooking::register(r);
        spawn::influence::register(r);
        spawn::habitat::register(r);
        items::brewing::register(r);
        items::stackable::register(r);
        items::stackable::register_six_face(r);
        items::eject_button::register(r);
        items::display::register(r);
        items::tm_machine::register(r);
        blocks::register(r);
        r.register_key_mapping(mod_api::KeyRegistration::new(battle::ui::KEY, "key.keyboard.r").label("key.cobblemon.throwpartypokemon"));
        r.register_key_mapping(mod_api::KeyRegistration::new(riding::client::FREELOOK, "key.keyboard.left.alt").label("key.cobblemon.ridingfreelook"));
        for (id, key) in [(party::client::UP, "key.keyboard.up"), (party::client::DOWN, "key.keyboard.down"), (party::client::SUMMARY, "key.keyboard.m"), (party::client::HIDE, "key.keyboard.o")] {
            r.register_key_mapping(mod_api::KeyRegistration::new(id, key).label(&format!("key.cobblemon.{id}")));
        }
        commands::editor::register_keys(r, cx);
        r.payload_handlers()
            .registrar("1")
            .optional()
            .play_to_server(mod_api::PayloadId(battle::wild::ACTION.into()), Arc::new(battle::wild::ActionHandler))
            .play_to_server(mod_api::PayloadId(commands::tools::SAVE_NPC.into()), Arc::new(commands::tools::SaveNpcHandler))
            .play_to_server(mod_api::PayloadId(commands::tools::SET_BEHAVIOURS.into()), Arc::new(commands::tools::SetBehavioursHandler))
            .play_to_client(mod_api::PayloadId(commands::dev::OVERRIDES.into()), Some(Arc::new(commands::dev::OverridesHandler)))
            .play_to_client(mod_api::PayloadId(commands::tools::OPEN_NPC.into()), Some(Arc::new(commands::editor::OpenNpcHandler)))
            .play_to_client(mod_api::PayloadId(commands::tools::CLOSE_NPC.into()), Some(Arc::new(commands::editor::CloseHandler)))
            .play_to_client(mod_api::PayloadId(commands::tools::OPEN_BEHAVIOURS.into()), Some(Arc::new(commands::editor::OpenBehavioursHandler)))
            .play_to_server(mod_api::PayloadId(battle::challenge::REQUEST.into()), Arc::new(battle::challenge::RequestHandler))
            .play_to_client(mod_api::PayloadId(battle::challenge::NOTIFY.into()), Some(Arc::new(battle::request_ui::NotifyHandler)))
            .play_to_server(mod_api::PayloadId(evolution::ACTION.into()), Arc::new(evolution::ActionHandler))
            .play_to_client(mod_api::PayloadId(battle::wild::STATE.into()), Some(Arc::new(battle::ui::StateHandler)))
            .play_to_client(mod_api::PayloadId(battle::music::MUSIC.into()), Some(Arc::new(battle::music::MusicHandler)))
            .play_to_client(mod_api::PayloadId(party::SYNC.into()), Some(Arc::new(party::client::SyncHandler)))
            .play_to_client(mod_api::PayloadId(interactions::SOUND.into()), Some(Arc::new(interactions::SoundHandler)))
            .play_to_server(mod_api::PayloadId(party::ACTION.into()), Arc::new(party::ActionHandler))
            .play_to_client(mod_api::PayloadId(ball::ANIM.into()), Some(Arc::new(ball::AnimHandler)))
            .play_to_client(mod_api::PayloadId(party::sendout::RECALL.into()), Some(Arc::new(party::sendout::RecallHandler)))
            .play_to_client(mod_api::PayloadId(particles::PLAY.into()), Some(Arc::new(particles::PlayHandler)))
            .play_to_client(mod_api::PayloadId(render::ANIM.into()), Some(Arc::new(render::AnimHandler)))
            .play_to_client(mod_api::PayloadId(toast::TOAST.into()), Some(Arc::new(toast::ToastHandler)))
            .play_to_client(mod_api::PayloadId(config::SETTINGS.into()), Some(Arc::new(config::SettingsHandler)))
            .play_to_client(mod_api::PayloadId(config::OPEN_SCREEN.into()), Some(Arc::new(config_screen::OpenHandler)))
            .play_to_client(mod_api::PayloadId(bug_report::OPEN.into()), Some(Arc::new(bug_report::OpenHandler)))
            .play_to_client(mod_api::PayloadId(riding::debug::OPEN.into()), Some(Arc::new(riding::debug_client::OpenHandler)))
            .play_to_server(mod_api::PayloadId(riding::debug::REQUEST.into()), Arc::new(riding::debug::Handler))
            .play_to_server(mod_api::PayloadId(riding::debug::UPDATE.into()), Arc::new(riding::debug::Handler))
            .play_to_client(mod_api::PayloadId(fishing::render::SYNC.into()), Some(Arc::new(fishing::render::SyncHandler)))
            .play_to_server(mod_api::PayloadId(pc::ACTION.into()), Arc::new(pc::ActionHandler))
            .play_to_client(mod_api::PayloadId(pc::SYNC.into()), Some(Arc::new(pc::client::SyncHandler)))
            .play_to_server(mod_api::PayloadId(items::ACTION.into()), Arc::new(items::ActionHandler))
            .play_to_client(mod_api::PayloadId(items::WHEEL.into()), Some(Arc::new(items::client::WheelHandler)))
            .play_to_client(mod_api::PayloadId(items::display::LECTERN_OPEN.into()), Some(Arc::new(items::display::LecternOpenHandler)))
            .play_to_server(mod_api::PayloadId(items::display::LECTERN_CLOSE.into()), Arc::new(items::display::LecternCloseHandler))
            .play_to_client(mod_api::PayloadId(items::tm_machine::LEARNED.into()), Some(Arc::new(items::tm_machine::LearnedHandler)))
            .play_to_client(mod_api::PayloadId(items::tm::TOAST.into()), Some(Arc::new(items::tm::ToastHandler)))
            .play_to_client(mod_api::PayloadId(items::SELECT.into()), Some(Arc::new(items::client::SelectHandler)))
            .play_to_client(mod_api::PayloadId(items::MOVES.into()), Some(Arc::new(items::client::MovesHandler)))
            .play_to_client(mod_api::PayloadId(pokedex::SYNC.into()), Some(Arc::new(pokedex::client::SyncHandler)))
            .play_to_server(mod_api::PayloadId(pokedex::scan::SCAN.into()), Arc::new(pokedex::scan::ScanHandler))
            .play_to_server(mod_api::PayloadId(starter::ACTION.into()), Arc::new(starter::ActionHandler))
            .play_to_client(mod_api::PayloadId(starter::SYNC.into()), Some(Arc::new(starter::client::SyncHandler)))
            .play_to_server(mod_api::PayloadId(trade::ACTION.into()), Arc::new(trade::ActionHandler))
            .play_to_client(mod_api::PayloadId(trade::SYNC.into()), Some(Arc::new(trade::client::SyncHandler)))
            .play_to_server(mod_api::PayloadId(riding::INPUT.into()), Arc::new(riding::InputHandler))
            .play_to_client(mod_api::PayloadId(riding::STATE.into()), Some(Arc::new(riding::client::StateHandler)))
            .play_to_client(mod_api::PayloadId(riding::POSE.into()), Some(Arc::new(riding::client::PoseHandler)))
            .play_to_server(mod_api::PayloadId(npc::dialogue::INPUT.into()), Arc::new(npc::dialogue::InputHandler))
            .play_to_server(mod_api::PayloadId(npc::dialogue::ESCAPE.into()), Arc::new(npc::dialogue::EscapeHandler))
            .play_to_client(mod_api::PayloadId(npc::dialogue::OPENED.into()), Some(Arc::new(npc::client::OpenedHandler)))
            .play_to_server(mod_api::PayloadId(spawn::habitat::SAVE.into()), Arc::new(spawn::habitat::SaveHandler))
            .play_to_client(mod_api::PayloadId(spawn::habitat::OPEN.into()), Some(Arc::new(spawn::habitat_client::OpenHandler)))
            .play_to_client(mod_api::PayloadId(npc::dialogue::CLOSED.into()), Some(Arc::new(npc::client::ClosedHandler)));
    }

    fn should_apply_effect_tick_this_tick(&self, host: &dyn mod_api::Host, ev: &mut mod_api::ShouldApplyEffectTickThisTickEvent) { items::effects::should_apply(host, ev) }
    fn apply_effect_tick(&self, host: &dyn mod_api::Host, ev: &mut mod_api::ApplyEffectTickEvent<'_>) { items::effects::apply_tick(host, ev) }
    fn on_effect_added(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::OnEffectAddedEvent) { items::effects::added(host, ev) }
    fn player_advancement_progress(&self, _: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PlayerAdvancementProgressEvent<'_>) {
        evolution::advancement_progress(ev.player, ev.advancement, ev.progress.done);
    }
    fn entity_invulnerability_check(&self, side: mod_api::LevelSide, ev: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>) { gamerules::invulnerability(side, ev) }
    fn living_change_target(&self, _: &dyn mod_api::Host, ev: &mut mod_api::LivingChangeTargetEvent<'_>) -> mod_api::Flow { gamerules::change_target(ev) }
    fn note_block_play(&self, level: &dyn mod_api::LevelHost, ev: &mut mod_api::NoteBlockPlayEvent<'_>) -> mod_api::Flow { items::display::note_block_play(level, ev) }
    fn potion_brew_pre(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PotionBrewPreEvent<'_>) -> mod_api::Flow { items::brewing::brew(host, ev) }
    fn living_entity_use_item_finish(&self, host: mod_api::HostSide<'_>, ev: &mut mod_api::LivingEntityUseItemFinishEvent<'_>) { cooking::food::use_item_finish(host, ev) }
    fn recipe_book_categories(&self, host: mod_api::HostSide<'_>, ev: &mut mod_api::RecipeBookCategoriesEvent<'_>) { cooking::pot::recipe_book_categories(host, ev) }
    fn loot_table_load(&self, _: &dyn mod_api::DataLoadContext, ev: &mut mod_api::LootTableLoadEvent<'_>) {
        world::loot_table_load(ev);
    }

    fn modify_default_components(&self, _: &dyn mod_api::DataLoadContext, ev: &mut mod_api::ModifyDefaultComponentsEvent<'_>) { items::modify_default_components(ev) }
    fn right_click_block(&self, mut side: mod_api::HostSide<'_>, ev: &mut mod_api::RightClickBlockEvent<'_>) -> mod_api::Flow { plants::right_click_block(&side, ev); if let mod_api::HostSide::Client(h) = &mut side { plants::crops::splash(&mut **h, ev.click) } if let mod_api::HostSide::Server(h) = side { advancements::plant_criteria(h, ev.click) } mod_api::Flow::Continue }
    fn left_click_block(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::LeftClickBlockEvent) -> mod_api::Flow { plants::left_click_block(host, ev); mod_api::Flow::Continue }
    fn block_drops(&self, host: &dyn mod_api::LevelHost, ev: &mut mod_api::BlockDropsEvent<'_>) -> mod_api::Flow { spawn::habitat::block_drops(host, ev); mod_api::Flow::Continue }

    fn register_villager_professions(&self, _: &RegistrationContext, ev: &mut mod_api::RegisterVillagerProfessionsEvent<'_>) {
        world::register_villager_professions(ev);
    }

    fn block_grow_feature(&self, level: &mut dyn mod_api::LevelRandomHost, ev: &mut mod_api::BlockGrowFeatureEvent<'_>) -> mod_api::Flow {
        plants::block_grow_feature(level, ev);
        mod_api::Flow::Continue
    }

    fn render_hand(&self, _: &dyn ClientHost, ev: &mut mod_api::RenderHandEvent<'_, '_>) -> mod_api::Flow {
        fishing::render::hand_swing(ev.render.swing);
        mod_api::Flow::Continue
    }

    fn submit_custom_geometry(&self, _: &dyn ClientHost, ev: &mut mod_api::SubmitCustomGeometryEvent<'_>) {
        fishing::render::geometry(ev);
    }

    fn register_entity_renderers(&self, _cx: &RegistrationContext, ev: &mut RegisterEntityRenderersEvent<'_>) {
        for &(species, scale) in species::SPECIES {
            ev.renderers.register(format!("cobblemon:{species}"), Arc::new(render::Pokemon { species: species.into(), scale }));
        }
        for &name in ball::BALLS {
            ev.renderers.register(format!("cobblemon:thrown_{name}"), Arc::new(ball::Ball { name }));
        }
        ev.renderers.register(npc::KIND.to_string(), Arc::new(npc::render::Renderer));
        ev.renderers.register("minecraft:fishing_bobber".to_string(), Arc::new(fishing::render::Renderer));
        // The pinned SDK rejects custom boat templates. Do not register renderers for absent entities.
        if let Ok(types) = _cx.registry("minecraft:entity_type") {
            for &(name, chest) in boat::BOATS {
                let key = format!("cobblemon:{name}");
                if types.contains(&key) { ev.renderers.register(key, Arc::new(boat::Boat::new(name, chest))) }
            }
        }
    }

    fn mod_container_viewers(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::ModContainerViewersEvent<'_>) { blocks::decor::gilded_viewers(host, ev) }

    fn register_block_tint_sources(&self, _: &RegistrationContext, ev: &mut mod_api::RegisterBlockTintSourcesEvent<'_>) {
        items::tm_machine::tint_sources(ev);
    }

    fn standalone_models(&self, _: &RegistrationContext, ev: &mut mod_api::StandaloneModelsEvent<'_>) {
        fossil::block::standalone_models(ev);
        cooking::pot::standalone_models(ev);
    }

    fn add_server_reload_listeners(&self, _: &dyn mod_api::Host, ev: &mut mod_api::AddServerReloadListenersEvent<'_>) {
        for (name, dir, fossils) in [("cobblemon:fossils", "fossils", true), ("cobblemon:natural_materials", "natural_materials", false)] {
            if let (Ok(id), Ok(files)) = (Identifier::parse(name), FileToIdConverter::json(dir)) { if let Err(e) = ev.listeners.add_listener(id, files, Arc::new(fossil::Listener(fossils))) { eprintln!("[cobblemon] {name} listener not registered: {e:?}"); } }
        }
    }
    fn add_pack_finders(&self, _: mod_api::HostSide<'_>, ev: &mut mod_api::AddPackFindersEvent<'_>) { packs::add_pack_finders(ev) }
    fn add_client_reload_listeners(&self, _: &dyn ClientHost, ev: &mut AddClientReloadListenersEvent<'_>) {
        let (Ok(id), Ok(files)) = (Identifier::parse("cobblemon:pokemon_models"), FileToIdConverter::new("bedrock/pokemon", ".json")) else { return };
        if let Err(e) = ev.listeners.add_listener(id, files, Arc::new(render::Listener)) {
            eprintln!("[cobblemon] pokemon model listener not registered: {e:?}");
        }
        if let (Ok(id), Ok(files)) = (Identifier::parse("cobblemon:berry_models"), FileToIdConverter::new("bedrock/berries", ".json")) { if let Err(e) = ev.listeners.add_listener(id, files, Arc::new(plants::berry::ModelListener)) { eprintln!("[cobblemon] berry model listener not registered: {e:?}"); } }
        if let (Ok(id), Ok(files)) = (Identifier::parse("cobblemon:fossil_models"), FileToIdConverter::new("bedrock/fossils", ".json")) { if let Err(e) = ev.listeners.add_listener(id, files, Arc::new(render::FossilListener)) { eprintln!("[cobblemon] fossil model listener not registered: {e:?}"); } }
        if let (Ok(id), Ok(files)) = (Identifier::parse("cobblemon:npc_models"), FileToIdConverter::new("bedrock/npcs", ".json")) { if let Err(e) = ev.listeners.add_listener(id, files, Arc::new(npc::render::Listener)) { eprintln!("[cobblemon] npc model listener not registered: {e:?}"); } }
    }

    fn register_commands(&self, _: &mut dyn mod_api::ServerHost, ev: &mut mod_api::RegisterCommandsEvent<'_>) {
        ev.commands.push(mod_api::Command::op(battle::debug::COMMAND, 2));
        ev.commands.push(mod_api::Command::op(&format!("{} <player:player>", battle::challenge::SPECTATE), 4));
        for give in [party::GIVE, party::GIVE_ALIAS] {
            ev.commands.push(mod_api::Command::op(&format!("{give} <properties:text>"), 2));
        }
        ev.commands.push(mod_api::Command::op(&format!("{} <player:player>", party::CLEAR), 2));
        ev.commands.push(mod_api::Command::op(&format!("{} [box:integer]", pc::COMMAND), 2));
        ev.commands.push(mod_api::Command::op(&format!("{} <player:player>", pc::CLEAR), 2));
        ev.commands.push(mod_api::Command::op(&format!("{} <player:player>", starter::COMMAND), 2));
        ev.commands.push(mod_api::Command::op(&format!("{} [properties:text]", trade::COMMAND), 2));
        spawn::register_commands(ev.commands);
        commands::register(ev.commands);
        pokedex::register_commands(ev.commands);
        party::marks::register_commands(ev.commands);
        npc::register_commands(ev.commands);
        config::register_commands(ev.commands);
    }

    fn run_mod_command(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::RunModCommandEvent<'_>) -> mod_api::Flow {
        let line = match ev.command.literals.first().map(String::as_str) {
            Some(config::COMMAND) => { let Some(line) = config::run_command(host, ev.source, ev.command.literals.len() > 1) else { return mod_api::Flow::Cancel }; line }
            Some(pokedex::COMMAND) => pokedex::run_command(host, ev.command),
            Some(battle::debug::COMMAND) => mod_api::Text::literal(battle::debug::run()),
            Some(battle::challenge::SPECTATE) => { let Some(line) = battle::challenge::run_command(host, ev.source, ev.command) else { return mod_api::Flow::Cancel }; line }
            Some(l) if commands::NAMES.contains(&l) || commands::MORE.contains(&l) || commands::TOOLS.contains(&l) => return commands::run(host, ev.source, ev.command),
            Some(l) if party::marks::COMMANDS.contains(&l) => return party::marks::run_command(host, ev.source, ev.command),
            Some(l) if spawn::COMMANDS.contains(&l) => spawn::run_command(host, ev.source, ev.command),
            Some(l) if npc::COMMANDS.contains(&l) => npc::run_command(host, ev.source, ev.command),
            Some(l @ (party::CLEAR | pc::CLEAR)) => {
                let Some(mod_api::CommandArgumentValue::Player(target)) = ev.command.argument("player").cloned() else { return mod_api::Flow::Continue };
                if l == pc::CLEAR { pc::run_clear(host, target) } else { party::run_clear(host, target) }
            }
            Some(starter::COMMAND) => match starter::run_command(host, ev.command) { Some(l) => l, None => return mod_api::Flow::Cancel },
            Some(pc::COMMAND) => {
                let b = match ev.command.argument("box") {
                    Some(mod_api::CommandArgumentValue::Integer(n)) => Some(*n),
                    _ => None,
                };
                let Some(line) = pc::run_pc(host, ev.source, b) else { return mod_api::Flow::Cancel };
                line
            }
            Some(trade::COMMAND) => trade::run_command(host, ev.source, match ev.command.argument("properties") { Some(mod_api::CommandArgumentValue::String(s)) => Some(s.as_str()), _ => None }),
            Some(l @ (party::GIVE | party::GIVE_ALIAS | party::HEAL)) => {
                let props = match ev.command.argument("properties") {
                    Some(mod_api::CommandArgumentValue::String(s)) => Some(s.as_str()),
                    _ => None,
                };
                party::run_command(host, ev.source, l, props)
            }
            _ => return mod_api::Flow::Continue,
        };
        let _ = host.commands().feedback(line);
        mod_api::Flow::Cancel
    }

    fn bonemeal(&self, side: mod_api::HostSide<'_>, ev: &mut mod_api::BonemealEvent<'_>) -> mod_api::Flow { if let mod_api::HostSide::Server(h) = side { plants::flowers::bonemeal(h, ev) } mod_api::Flow::Continue }

    fn server_about_to_start(&self, host: &mut dyn mod_api::ServerHost, _: &mut mod_api::ServerAboutToStartEvent) { config::load(&*host); plants::crops::cache_wet_grains(&*host) }

    fn server_tick(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::ServerTickEvent<'_>) {
        items::eject_button::load(host);
        // the hook fires at both ends of a tick; Cobblemon's server work runs once, on ServerTickEvent.Post
        if !matches!(ev.phase, mod_api::ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let chunks = battle::protocol::pace(battle::poll());
        timed!(battle::wild::tick(host, &chunks));
        timed!(battle::pvp::tick(host, &chunks));
        timed!(battle::challenge::tick(host));
        timed!(party::sendout::tick(host));
        timed!(party::heal::tick(host));
        timed!(riding::tick(host));
        timed!(pc::tick(host));
        timed!(evolution::tick(host));
        timed!(spawn::tick(host));
        timed!(fishing::tick(host));
        timed!(capture::tick(host));
        timed!(render::server_tick(host));
        timed!(items::tick(host));
        timed!(shoulder::tick(host));
        timed!(interactions::tick(host));
        timed!(starter::tick(host));
        timed!(healing::tick(host));
        timed!(gilded::tick(host));
        timed!(pokedex::scan::tick(host));
        timed!(plants::tick(host));
        timed!(trade::tick(host));
        timed!(pasture::tick(host));
        timed!(fossil::tick(host));
        timed!(npc::tick(host));
        timed!(gamerules::tick(host));
        timed!(commands::tools::tick(host));
        stats::tick();
        for line in battle::debug::tick(&chunks) {
            let _ = host.messages().broadcast(mod_api::Text::literal(line));
        }
    }

    fn entity_join_level(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::EntityJoinLevelEvent<'_>) -> mod_api::Flow {
        spawn::joined(ev.kind, ev.entity);
        npc::brain::joined(ev.kind, ev.entity);
        npc::battle::joined(ev.kind, ev.entity, ev.loaded_from_disk);
        boat::joined(host, ev.kind, ev.entity, ev.pos, ev.loaded_from_disk);
        mod_api::Flow::Continue
    }

    fn dispenser_acts(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::DispenserActsEvent<'_>) -> Option<mod_api::Dispensed> { dispenser::acts(host, ev.dimension, ev.pos, ev.facing, ev.stack) }

    fn vehicle_destroy(&self, _: &mut dyn mod_api::ServerHost, ev: &mut mod_api::VehicleDestroyEvent<'_>) { boat::destroyed(ev.kind, ev.pos) }

    fn entity_leave_level(&self, _: &mut dyn mod_api::ServerHost, ev: &mut mod_api::EntityLeaveLevelEvent<'_>) {
        spawn::left(ev.entity);
        fishing::left(ev.entity);
        render::left(ev.entity);
    }

    fn player_fish(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PlayerFishEvent<'_>) -> mod_api::Flow {
        fishing::player_fish(host, ev)
    }

    fn item_fished(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::ItemFishedEvent<'_>) -> mod_api::Flow {
        fishing::item_fished(host, ev)
    }

    fn item_stacked_on_other(&self, ctx: &dyn LoopContext, ev: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>) -> mod_api::Flow {
        fishing::item_stacked_on_other(ctx, ev)
    }

    fn client_disconnecting(&self, _: &dyn ClientHost, _: &mut mod_api::ClientDisconnectingEvent) {
        battle::ui::disconnect();
        pokedex::client::disconnect();
        pokedex::scan::disconnect();
        config::clear_server_settings();
        fishing::render::disconnect();
        commands::dev::disconnect();
        starter::client::logout();
    }

    fn item_tooltip(&self, host: &dyn ClientHost, ev: &mut mod_api::ItemTooltipEvent<'_>) {
        fishing::item_tooltip(host, ev);
        items::tooltips::item_tooltip(host, ev);
    }

    fn entity_mount(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::EntityMountEvent<'_>) -> mod_api::Flow {
        riding::entity_mount(host, ev)
    }

    fn movement_input(&self, _: &dyn ClientHost, ev: &mut mod_api::MovementInputEvent) {
        riding::client::movement_input(ev);
    }

    fn hears_projectile_impacts(&self, _: &dyn mod_api::Host, ev: &mut mod_api::HearsProjectileImpactsEvent) {
        ev.hears = true;
    }

    fn projectile_impact(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::ProjectileImpactEvent<'_>) -> mod_api::Flow {
        capture::projectile_impact(host, ev)
    }

    fn projectile_launch(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::ProjectileLaunchEvent<'_>) {
        capture::launched(host, ev.player, ev.entity, ev.kind);
    }

    fn input_key(&self, host: &mut dyn ClientHost, ev: &mut mod_api::InputKeyEvent<'_>) {
        if !riding::client::input_key(host, ev) { battle::ui::input_key(host, ev); }
        party::client::input_key(host, ev);
        starter::client::input_key(host, ev);
        commands::editor::input_key(host, ev);
    }

    fn visuals(&self, host: &dyn ClientHost, ev: &mut mod_api::VisualsEvent<'_>) { render::visuals(host, ev.lights) }
    fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut mod_api::ClientTickPostEvent) {
        timed!(plants::crops::cache_wet_grains(&*host));
        timed!(battle::ui::client_tick(host));
        timed!(battle::music::client_tick(host));
        timed!(sound::client_tick(host));
        timed!(battle::request_ui::client_tick(host));
        timed!(party::client::client_tick(host));
        timed!(interactions::sound_tick(host));
        timed!(party::sendout::client_tick(host));
        timed!(pc::client::client_tick(host));
        timed!(evolution::client::client_tick(host));
        timed!(items::client::client_tick(host));
        timed!(fishing::note_limits(&*host));
        timed!(spawn::habitat_client::client_tick(host));
        timed!(shoulder::client_tick(host));
        timed!(cosmetics::worn::client_tick(host));
        timed!(pokedex::client::client_tick(host));
        timed!(starter::client::client_tick(host));
        timed!(trade::client::client_tick(host));
        timed!(npc::client::client_tick(host));
        timed!(npc::render::client_tick(host));
        timed!(render::client_tick(host));
        timed!(riding::client::client_tick(host));
        timed!(particles::client_tick(host));
        timed!(commands::editor::client_tick(host));
        timed!(config_screen::client_tick(host));
        timed!(bug_report::client_tick(host));
        timed!(riding::debug_client::client_tick(host));
        timed!(fishing::render::client_tick(host));
    }

    fn register_gui_layers(&self, _: &RegistrationContext, ev: &mut mod_api::RegisterGuiLayersEvent<'_>) {
        ev.layers.push(mod_api::GuiLayer { id: battle::ui::LAYER.into(), placement: mod_api::GuiLayerPlacement::AboveAll });
        ev.layers.push(mod_api::GuiLayer { id: party::client::LAYER.into(), placement: mod_api::GuiLayerPlacement::AboveAll });
    }

    fn hud_status_layout(&self, host: &mut dyn ClientHost, ev: &mut mod_api::HudStatusLayoutEvent<'_>) {
        riding::client::hud_layout(host, ev.layout);
    }

    fn gui_layer_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::GuiLayerPreEvent<'_>) -> mod_api::Flow {
        battle::ui::hide_chat(host, ev);
        mod_api::Flow::Continue
    }

    fn gui_layer_draw(&self, host: &dyn ClientHost, ev: &mut mod_api::GuiLayerDrawEvent<'_>) {
        if ev.layer == battle::ui::LAYER {
            battle::ui::draw_overlay(host, ev.draw);
        } else if ev.layer == party::client::LAYER {
            party::client::draw_overlay(host, ev.draw);
            evolution::client::draw_overlay(host, ev.draw);
            toast::frame();
            starter::client::draw_toast(host, ev.draw);
            items::tm::draw_toast(host, ev.draw);
            toast::draw(host, ev.draw);
            riding::client::draw_overlay(host, ev.draw);
            pokedex::scan::draw(host, ev.draw);
        }
    }

    fn screen_render_background(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenRenderBackgroundEvent<'_>) {
        if ev.screen.menu == Some("minecraft:smithing") {
            fishing::draw_template_slots(host, ev.draw);
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenRenderPostEvent<'_>) {
        if ev.screen.menu == Some("cobblemon:tm_machine") { items::tm_machine::draw_post(host, ev.draw, ev.screen.mouse); }
        if ev.screen.id == "paused" { bug_report::draw_pause_button(host, ev.draw, ev.screen.mouse); }
        if ev.screen.id == "mod" && host.mod_screen() == Some("cobblemon") {
            if bug_report::is_open() { bug_report::draw(host, ev.draw, ev.screen.mouse); } else if config_screen::is_open() { config_screen::draw(host, ev.draw, ev.screen.mouse); } else if riding::debug_client::is_open() { riding::debug_client::draw(host, ev.draw, ev.screen.mouse); } else if commands::editor::is_open() { commands::editor::draw(host, ev.draw, ev.screen.mouse); } else if spawn::habitat_client::is_open() {
                spawn::habitat_client::draw(host, ev.draw, ev.screen.mouse);
            } else if npc::client::is_open() {
                npc::client::draw(host, ev.draw, ev.screen.mouse);
            } else if trade::client::open() {
                trade::client::draw(host, ev.draw, ev.screen.mouse);
            } else if starter::client::open() {
                starter::client::draw(host, ev.draw, ev.screen.mouse);
            } else if pokedex::client::is_open() {
                pokedex::client::draw(host, ev.draw, ev.screen.mouse);
            } else if items::client::open() {
                items::client::draw(host, ev.draw, ev.screen.mouse);
            } else if pc::client::is_open() {
                pc::client::draw(host, ev.draw, ev.screen.mouse);
            } else if party::client::summary_open() {
                party::client::draw_summary(host, ev.draw, ev.screen.mouse);
            } else if battle::request_ui::open() {
                battle::request_ui::draw(host, ev.draw, ev.screen.mouse);
            } else {
                battle::ui::draw_gui(host, ev.draw, ev.screen.mouse);
            }
        }
    }

    fn screen_mouse_button_pressed_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenMouseButtonPressedPreEvent<'_>) -> mod_api::Flow {
        if ev.screen.menu == Some("cobblemon:tm_machine") && items::tm_machine::press(ev.screen.mouse) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && ev.screen.id == "paused" && bug_report::click_pause_button(ev.screen.mouse) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && ev.screen.id == "mod" && host.mod_screen() == Some("cobblemon")
            && (if bug_report::is_open() { bug_report::click(host, ev.screen.mouse, ev.modifiers) } else if config_screen::is_open() { config_screen::click(host, ev.screen.mouse, ev.modifiers) } else if riding::debug_client::is_open() { riding::debug_client::click(host, ev.screen.mouse, ev.modifiers) } else if commands::editor::is_open() { commands::editor::click(host, ev.screen.mouse, ev.modifiers) } else if spawn::habitat_client::is_open() { spawn::habitat_client::click(ev.screen.mouse) } else if npc::client::is_open() { npc::client::click(ev.screen.mouse) } else if trade::client::open() { trade::client::click(ev.screen.mouse) } else if starter::client::open() { starter::client::click(host, ev.screen.mouse) } else if pokedex::client::is_open() { pokedex::client::click(host, ev.screen.mouse) } else if items::client::open() { items::client::click(ev.screen.mouse) } else if pc::client::is_open() { pc::client::click(host, ev.screen.mouse, ev.modifiers) } else if party::client::summary_open() { party::client::click(ev.screen.mouse) } else if battle::request_ui::open() { battle::request_ui::click(ev.screen.mouse) } else { battle::ui::click(ev.screen.mouse) })
        {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }

    fn compute_fov_modifier(&self, _: &dyn ClientHost, ev: &mut mod_api::ComputeFovModifierEvent<'_>) {
        if !pokedex::scan::fov(ev) {
            riding::client::fov(ev);
        }
    }
    fn camera_distance(&self, _: &dyn ClientHost, ev: &mut mod_api::CameraDistanceEvent<'_>) { riding::client::camera_distance(ev) }
    fn camera_pose(&self, host: &dyn ClientHost, ev: &mut mod_api::CameraPoseEvent<'_>) { riding::client::camera_pose(host, ev) }
    fn camera_roll(&self, _: &dyn ClientHost, ev: &mut mod_api::CameraRollEvent) { riding::client::camera_roll(ev) }
    fn entity_size(&self, host: &dyn mod_api::Host, ev: &mut mod_api::EntitySizeEvent<'_>) { render::entity_size(host, ev) }
    fn mouse_scrolling(&self, host: &mut dyn ClientHost, ev: &mut mod_api::MouseScrollingEvent) -> mod_api::Flow { if pokedex::scan::scroll(host, ev.scroll[1]) { ev.cancelled = true; return mod_api::Flow::Cancel; } mod_api::Flow::Continue }
    fn screen_mouse_button_released_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenMouseButtonReleasedPreEvent<'_>) -> mod_api::Flow {
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") { config_screen::release(); riding::debug_client::release(); bug_report::release(); }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && party::client::summary_open() && party::client::release(ev.screen.mouse) { return mod_api::Flow::Cancel; }
        mod_api::Flow::Continue
    }
    fn screen_mouse_dragged_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenMouseDraggedPreEvent<'_>) -> mod_api::Flow {
        if ev.button == 0 && ev.screen.menu == Some("cobblemon:tm_machine") && items::tm_machine::drag(host, ev.screen.mouse, ev.delta) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && (config_screen::drag(host, ev.screen.mouse, ev.delta) || riding::debug_client::drag(ev.screen.mouse)) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && pc::client::is_open() && pc::client::drag(ev.screen.mouse, ev.delta) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && pokedex::client::is_open() && pokedex::client::drag(ev.delta) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && starter::client::open() && starter::client::drag(ev.screen.mouse) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && party::client::summary_open() && party::client::drag(ev.screen.mouse, ev.delta) { return mod_api::Flow::Cancel; }
        if ev.button == 0 && host.mod_screen() == Some("cobblemon") && battle::ui::battle_active() && battle::ui::drag(ev.screen.mouse, ev.delta[1] as f32) { return mod_api::Flow::Cancel; }
        mod_api::Flow::Continue
    }

    fn screen_mouse_scrolled_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenMouseScrolledPreEvent<'_>) -> mod_api::Flow {
        if ev.screen.menu == Some("cobblemon:tm_machine") && items::tm_machine::scroll(host, ev.screen.mouse, ev.scroll[1]) { return mod_api::Flow::Cancel; }
        if host.mod_screen() == Some("cobblemon") && config_screen::scroll(ev.screen.mouse, ev.scroll[1]) {} else if host.mod_screen() == Some("cobblemon") && commands::editor::is_open() { commands::editor::scroll(ev.screen.mouse, ev.scroll[1]); } else if host.mod_screen() == Some("cobblemon") && spawn::habitat_client::is_open() {
            spawn::habitat_client::scroll(ev.scroll[1]);
        } else if host.mod_screen() == Some("cobblemon") && starter::client::open() {
            starter::client::scroll(ev.scroll[1]);
        } else if host.mod_screen() == Some("cobblemon") && pokedex::client::is_open() {
            pokedex::client::scroll(ev.screen.mouse, ev.scroll[1]);
        } else if host.mod_screen() == Some("cobblemon") && pc::client::is_open() {
            pc::client::scroll(ev.scroll[1]);
        } else if host.mod_screen() == Some("cobblemon") && party::client::summary_open() {
            party::client::scroll(ev.screen.mouse, ev.scroll[1]);
        } else if host.mod_screen() == Some("cobblemon") && battle::ui::battle_active() { battle::ui::scroll(ev.screen.mouse, ev.scroll[1]); }
        mod_api::Flow::Continue
    }

    fn entity_interact(&self, mut side: mod_api::HostSide, ev: &mut mod_api::EntityInteractEvent<'_>) -> Option<mod_api::InteractionResult> {
        if let Some(r) = commands::tools::entity_interact(side.reborrow(), ev) { return Some(r); }
        if let Some(r) = npc::entity_interact(side.reborrow(), ev) {
            return Some(r);
        }
        if let Some(r) = gilded::entity_interact(side.reborrow(), ev) { return Some(r); }
        if let Some(r) = interactions::entity_interact(side.reborrow(), ev) { return Some(r); }
        if let Some(r) = items::entity_interact(side.reborrow(), ev) {
            return Some(r);
        }
        if let Some(r) = riding::entity_interact(side.reborrow(), ev) { return Some(r); }
        if let Some(r) = pokedex::entity_interact(side.reborrow(), ev) {
            return Some(r);
        }
        match side {
            mod_api::HostSide::Server(host) => evolution::entity_interact(host, ev.entity, ev.hand, ev.stack),
            mod_api::HostSide::Client(host) => evolution::client::entity_interact(ev.kind, ev.stack.map(|s| s.item().id(&*host)).as_deref()),
        }
    }

    fn right_click_item(&self, mut side: mod_api::HostSide, ev: &mut mod_api::RightClickItemEvent<'_>) -> mod_api::Flow {
        if let mod_api::Flow::Cancel = riding::boost::right_click_item(side.reborrow(), ev) { return mod_api::Flow::Cancel; }
        if let mod_api::Flow::Cancel = npc::league_card_click(side.reborrow(), ev) { return mod_api::Flow::Cancel; }
        if let mod_api::Flow::Cancel = plants::right_click_item(side.reborrow(), ev) { return mod_api::Flow::Cancel; }
        if let mod_api::Flow::Cancel = items::right_click_item(side.reborrow(), ev) {
            return mod_api::Flow::Cancel;
        }
        if let mod_api::HostSide::Client(host) = side {
            let id = ev.click.stack.item().id(&*host);
            if pokedex::client::use_item(host, &id) {
                *ev.cancellation_result = mod_api::InteractionResult::Success;
                return mod_api::Flow::Cancel;
            }
        }
        mod_api::Flow::Continue
    }

    fn screen_action_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenActionPreEvent<'_>) -> mod_api::Flow {
        if host.mod_screen() == Some("cobblemon") && battle::ui::battle_active() && !battle_covered() && battle::ui::action(ev.screen.mouse, ev.input) {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }

    fn screen_key_pressed_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenKeyPressedPreEvent<'_>) -> mod_api::Flow {
        if ev.screen.menu == Some("cobblemon:tm_machine") && items::tm_machine::key(host, ev.key, ev.modifiers) { return mod_api::Flow::Cancel; }
        if host.mod_screen() == Some("cobblemon") && battle::ui::battle_active() && !battle_covered() && battle::ui::key(ev.screen.mouse, ev.key) {
            return mod_api::Flow::Cancel;
        }
        if host.mod_screen() == Some("cobblemon") && (bug_report::key(host, ev.key, ev.modifiers) || config_screen::key(host, ev.key, ev.modifiers) || riding::debug_client::key(host, ev.key, ev.modifiers) || commands::editor::key(host, ev.key, ev.modifiers) || spawn::habitat_client::key(ev.key) || npc::client::key(ev.key) || party::client::key(ev.key) || pokedex::client::key(host, ev.key) || pc::client::is_open() && pc::client::key(host, ev.key, ev.modifiers)) {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }

    fn screen_char_typed_pre(&self, host: &dyn ClientHost, ev: &mut mod_api::ScreenCharTypedPreEvent<'_>) -> mod_api::Flow {
        if ev.screen.menu == Some("cobblemon:tm_machine") && items::tm_machine::char_typed(host, ev.c) { return mod_api::Flow::Cancel; }
        if host.mod_screen() == Some("cobblemon") && (bug_report::char_typed(host, ev.c) || config_screen::char_typed(host, ev.c) || riding::debug_client::char_typed(host, ev.c) || commands::editor::char_typed(host, ev.c) || spawn::habitat_client::char_typed(ev.c) || npc::client::char_typed(ev.c) || party::client::char_typed(ev.c) || pokedex::client::char_typed(host, ev.c) || pc::client::is_open() && pc::client::char_typed(host, ev.c)) {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }

    fn player_save_to_file(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PlayerSaveToFileEvent<'_>) {
        pc::flush(host, Some(ev.player));
    }

    fn level_save(&self, host: &mut dyn mod_api::ServerHost, _: &mut mod_api::LevelSaveEvent<'_>) {
        items::eject_button::flush(host);
        pc::flush(host, None);
    }

    fn world_saved(&self, host: &mut dyn mod_api::ServerHost, _: &mut mod_api::WorldSavedEvent) {
        items::eject_button::flush(host);
        pc::flush(host, None);
    }

    fn server_stopping(&self, host: &mut dyn mod_api::ServerHost, _: &mut mod_api::ServerStoppingEvent) {
        items::eject_button::stop(host);
        blocks::terrain::stop();
        boat::stop();
        cooking::snack::stop();
        pc::stop(host);
        fossil::stop(host);
        spawn::influence::stop(host);
    }

    fn player_logged_in(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PlayerLoggedInEvent<'_>) {
        let party = party::load(host, ev.player);
        party::sync(host, ev.player, &party);
        evolution::logged_out(ev.player);
        evolution::load_done(host, ev.player);
        commands::dev::logged_in(host, ev.player);
        pokedex::logged_in(host, ev.player);
        starter::logged_in(host, ev.player);
        shoulder::logged_in(host, ev.player);
        riding::logged_in(host, ev.player);
        config::send_settings(host, ev.player);
        toast::resend(host, ev.player);
    }

    fn player_logged_out(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::PlayerLoggedOutEvent<'_>) {
        riding::logged_out(host, ev.player);
        party::sendout::recall_all(host, ev.player);
        evolution::logged_out(ev.player);
        pc::logged_out(ev.player);
        shoulder::logged_out(ev.player);
        trade::logged_out(host, ev.player);
        battle::challenge::logged_out(host, ev.player);
    }

    fn living_death(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::LivingDeathEvent<'_>) -> mod_api::Flow {
        party::drops::living_death(host, ev.entity, ev.kind);
        mod_api::Flow::Continue
    }
    fn render_player_post(&self, _: &dyn ClientHost, ev: &mut mod_api::RenderPlayerPostEvent<'_>) { shoulder::render_player(ev) }

    fn living_damage_post(&self, _: &mut dyn mod_api::LevelRandomHost, ev: &mut mod_api::LivingDamagePostEvent<'_>) {
        ai::hurt(ev.entity as u32, ev.source.causing as u32);
        npc::brain::hurt(ev.entity as u32, ev.source.causing as u32);
    }

    fn register_particle_providers(&self, _: &RegistrationContext, ev: &mut mod_api::RegisterParticleProvidersEvent<'_>) {
        particles::providers(ev.providers);
    }

    fn register_particle_groups(&self, _: &RegistrationContext, ev: &mut mod_api::RegisterParticleGroupsEvent<'_>) {
        particles::groups(ev.groups);
    }

    fn living_breathe(&self, host: &mut dyn mod_api::ServerHost, ev: &mut mod_api::LivingBreatheEvent) {
        if !ev.can_breathe && let Some(kind) = ev.entity.entity().kind(&*host) {
            let id = kind.id(&*host);
            ev.can_breathe = spawn::wild::breathes(host, ev.entity.entity().id(), &id);
        }
    }


    // The template's hurt/death path names our sound `minecraft:cobblemon:...`; point it back home.
    fn music(&self, _: &dyn ClientHost, ev: &mut mod_api::MusicEvent<'_>) {
        battle::music::music(ev);
    }

    fn play_sound(&self, _cx: &dyn LoopContext, ev: &mut PlaySoundEvent<'_>) {
        battle::music::play_sound(ev);
        if let Some(s) = ev.sound.as_mut() {
            if let Some(rest) = s.identifier.strip_prefix("minecraft:cobblemon:") {
                s.identifier = format!("cobblemon:{rest}");
            }
        }
    }
}

/// Whether another of the mod's screens is up in BattleGUI's place (the order screen_render_post draws them in).
fn battle_covered() -> bool {
    bug_report::is_open() || config_screen::is_open() || riding::debug_client::is_open() || commands::editor::is_open()
        || spawn::habitat_client::is_open() || npc::client::is_open() || trade::client::open() || starter::client::open()
        || pokedex::client::is_open() || items::client::open() || pc::client::is_open() || party::client::summary_open()
        || battle::request_ui::open()
}
