// Cobblemon 1.8.4 data/cobblemon/bag_items/*.js (MPL-2.0, Cobblemon Contributors), copied verbatim: the native build
// only ships .rs sources, so the scripts live here as strings.
/// BagItems: the scripts by file name.
pub static BAG_ITEMS: &[(&str, &str)] = &[
    ("clear_boost", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        const boosts = {};

        for (boost in pokemon.boosts) {
            boosts[boost] = 0;
        }

        pokemon.setBoost(boosts);

        battle.add('-clearboost', pokemon, '[from] bagitem: ' + itemId);
    }
}"#),
    ("cure_status", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        const curedVolatiles = [];
        var shouldCureNonvolatile = false;

        for (const status of data) {
            if (pokemon.status == status) {
                shouldCureNonvolatile = true;
            }
            else if (pokemon.volatiles[status]) {
                curedVolatiles.push(status);
            }
        }

        if (shouldCureNonvolatile) {
            pokemon.cureStatus(true);
        }
        if (curedVolatiles.length != 0) {
            for (const volatile of curedVolatiles) {
                pokemon.removeVolatile(volatile);
            }
        }
    }
}"#),
    ("dire_hit", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    /* dire_hit */
    use(battle, pokemon, itemId, data) {
        pokemon.addVolatile('focusenergy')
    }
}"#),
    ("elixir", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    /* elixir AMOUNT */
    /* elixir */
    use(battle, pokemon, itemId, data) {
        var amount = 999;
        if (data.length > 0) {
            amount = parseInt(data[0]);
        }

        pokemon.baseMoveSlots.forEach(move => {
            var newPP = move.pp + amount;
            if (newPP > move.maxpp) {
                newPP = move.maxpp;
            }

            move.pp = newPP;
        });

        pokemon.updatePP();
    }
}"#),
    ("ether", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    /* ether MOVE AMOUNT */
    /* ether MOVE */
    use(battle, pokemon, itemId, data) {
        const moveId = data[0];
        var amount = 999;
        if (data.length > 1) {
            amount = parseInt(data[1]);
        }

        const move = pokemon.getMoveData(moveId);
        if (move) {
            var newPP = move.pp + amount;
            if (newPP > move.maxpp) {
                newPP = move.maxpp;
            }

            move.pp = newPP;

            pokemon.updatePP();
        }
    }
}"#),
    ("full_restore", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        var amount = pokemon.heal(pokemon.maxhp - pokemon.hp);
        if (amount) {
            battle.add('-heal', pokemon, pokemon.getHealth, '[from] bagitem: ' + itemId);
        }
        pokemon.cureStatus(true);
        pokemon.removeVolatile('confusion');
    }
}"#),
    ("guard_spec", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    /* guard_spec */
    use(battle, pokemon, itemId, data) {
        pokemon.addVolatile('mist')
    }
}"#),
    ("potion", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        var amount = pokemon.heal(parseInt(data[0]));
        if (amount) {
            battle.add('-heal', pokemon, pokemon.getHealth, '[from] bagitem: ' + itemId);
        }
    }
}"#),
    ("potion_by_portion", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        var ratio = parseFloat(data[0]);
        var causeConfusion = data[1];
        var amount = pokemon.heal(Math.floor(pokemon.maxhp * ratio));
        if (amount) {
            battle.add('-heal', pokemon, pokemon.getHealth, '[from] bagitempotion');
            if (causeConfusion) {
                pokemon.addVolatile('confusion');
            }
        }
    }
}"#),
    ("revive", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    use(battle, pokemon, itemId, data) {
        var healthRatio = parseFloat(data[0]);
        if (pokemon.fainted) {
			if (pokemon.position < pokemon.side.active.length) {
				battle.queue.addChoice({
					choice: 'instaswitch',
					pokemon: pokemon,
					target: pokemon,
				});
			}
            pokemon.fainted = false;
            pokemon.side.pokemonLeft++;
            pokemon.faintQueued = false;
            pokemon.subFainted = false;
            pokemon.hp = 1;
            pokemon.cureStatus(true);
            pokemon.sethp(Math.floor(healthRatio * pokemon.maxhp));
            battle.add('-heal', pokemon, pokemon.getHealth, '[from] bagitem: ' + itemId);
        }
    }
}"#),
    ("x_stat", r#"/*
 * Copyright (C) 2023 Cobblemon Contributors
 *
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

{
    /* x_stat atk 2 */
    use(battle, pokemon, itemId, data) {
    console.log(data);
        var stat = data[0];
        var boosts = {};
        boosts[stat] = parseInt(data[1]);
        battle.boost(boosts, pokemon, null, { effectType: 'BagItem', name: itemId });
    }
}"#),
];
