// Native HEAD observer. Leave the game's own point query untouched.
fn spewpa_references(game: &Game<'_>, level: LevelRef, pos: [i32; 3]) {
    mod_cobblemon::capture_structure_references(level, pos, &|| {
        let world = game.native_level_world(level)?;
        let chunk = world.chunks.get(&(pos[0] >> 4, pos[2] >> 4))?;
        Some(chunk.structure_refs.iter().map(|(name, _)| name.to_string()).collect())
    });
}
