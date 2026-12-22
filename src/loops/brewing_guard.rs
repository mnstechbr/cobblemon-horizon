// Published block_entities.tick slot. The SDK runs this before BrewingStand::tick_to_brew.
// No item is removed, even temporarily: a skipped tick has no matching after callback.
#[derive(Default)]
pub struct BrewingGuard;

impl BlockEntityTickSlot for BrewingGuard {
    fn before(&mut self, tick: &mut BlockEntityTick<'_, '_>) -> LoopFlow {
        if tick.kind != TickedKind::BrewingStand {
            return LoopFlow::Continue;
        }
        let pos = tick.pos;
        let game = &mut *tick.game;
        let Some(BlockEntity::Brewing(stand)) = game.world.block_entities.get(&pos) else {
            return LoopFlow::Continue;
        };
        let Some(reagent) = &stand.items[3] else { return LoopFlow::Continue };
        if stand.brew_time > 0 || (stand.fuel <= 0 && stand.items[4].is_none()) {
            return LoopFlow::Continue;
        }
        let bottles = &stand.items[..3];
        let mut filled = bottles.iter().flatten();
        let Some(first) = filled.next() else { return LoopFlow::Continue };
        // A single bottle or a homogeneous set cannot be partial for our item/tag recipes.
        if filled.all(|other| other.item == first.item)
            || stand.items.iter().flatten().any(|stack| game.quarantine_holds(stack))
        {
            return LoopFlow::Continue;
        }

        // Same live table as tick_brewing_stand, including tag and data-pack changes.
        // Never interfere with a stand that has no matching Cobblemon pair.
        let stations = match &game.world_tables {
            Some(tables) => &tables.stations,
            None => game.res.stations(),
        };
        let mut partial = false;
        for recipe in &stations.brewing.recipes {
            if !recipe.id.starts_with("cobblemon:brewing/") || !recipe.reagent.test(reagent) {
                continue;
            }
            let mut all = true;
            for bottle in bottles.iter().flatten() {
                let hit = recipe.input.test(bottle);
                partial |= hit;
                all &= hit;
            }
            if all { return LoopFlow::Continue; }
        }
        if !partial { return LoopFlow::Continue; }

        // Keep the three visible bottle flags in sync exactly as the end of
        // tick_brewing_stand does. No fuel charge, brewing timer or slot write.
        let Some(BlockEntity::Brewing(stand)) = game.world.block_entities.get_mut(&pos) else {
            return LoopFlow::Continue;
        };
        let mut out = horizon_client::brewing::BrewTick::default();
        stand.sync_bottles(&mut out);
        if let Some(flags) = out.bottles {
            let (x, y, z) = pos;
            game.world.mark_dirty((x >> 4, z >> 4));
            let state = game.world.block(x, y, z);
            if let Some(mut row) = game.pack.assets.registry.state(state).cloned()
                && AsRef::<str>::as_ref(&row.name) == "minecraft:brewing_stand"
            {
                for (i, present) in flags.iter().enumerate() {
                    row.properties.insert(format!("has_bottle_{i}"), present.to_string());
                }
                if let Ok(id) = game.pack.assets.registry.resolve(&row) {
                    let _ = game.level_set_with_flags(
                        [x, y, z], id, horizon_world::level::flags::UPDATE_CLIENTS,
                    );
                }
            }
        }
        LoopFlow::Skip
    }
}
