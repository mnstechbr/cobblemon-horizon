// A state name query is synchronous on both the server and the placement view.
// Only the scoped reader requests the live legacy bit. Do not alter the name.
fn solidity_head(game: &Game<'_>, state: BlockStateId) {
    mod_cobblemon::capture_state_solidity(&|| {
        game.pack.assets.registry.state(state)?;
        Some((state.try_into_api().ok()?, game.res.behaviours().is_solid(state)))
    });
}
