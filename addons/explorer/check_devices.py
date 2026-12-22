"""Offline integrity check for all Explorer devices, run from any directory."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent
BASE = ROOT.parents[1]
CORE = BASE / ("core" if (BASE / "core").exists() else "mod")


def read(path):
    return json.loads((ROOT / path).read_text(encoding="utf-8-sig"))


def check_crafting():
    # Compare occupied slots, not just the ingredient set. Each expected grid
    # is independent of the recipe's own symbols and JSON ordering.
    keys = dict(C="minecraft:copper_ingot", I="minecraft:iron_ingot",
                E="cobblemon:electirizer", D="minecraft:diamond", U="cobblemon:upgrade",
                R="minecraft:redstone", B="minecraft:compass", S="minecraft:prismarine_shard",
                P="minecraft:prismarine_crystals", G="cobblemon:water_gem")
    grids, mixes = {}, {}
    for path in (ROOT / "data/cobblemon_explorer/recipe").glob("explorer_*.json"):
        recipe = read(path)
        result = recipe["result"]
        assert result["count"] == 1, path
        if recipe["type"] == "minecraft:crafting_shaped":
            rows = recipe["pattern"]
            assert len(rows) == 3 and all(len(row) == 3 for row in rows), path
            grid = tuple(recipe["key"][c] if c != " " else None for c in "".join(rows))
            assert grid not in grids, path
            grids[grid] = result["id"]
        else:
            assert recipe["type"] == "minecraft:crafting_shapeless", path
            mix = tuple(sorted(recipe["ingredients"]))
            assert mix not in mixes, path
            mixes[mix] = result["id"]

    nav = "cobblemon_explorer:explorer_navigator"
    finder = "cobblemon_explorer:explorer_finder"
    def craft(pattern):
        return grids.get(tuple(keys.get(c) for c in pattern))

    assert craft("CICEDUCRC") == nav
    assert craft("SPSEGUSRS") == "cobblemon_explorer:explorer_fishing"
    assert craft("CICED CRC") is None
    assert craft("SPSEDUSRS") is None
    for color in ("black", "blue", "green", "pink", "red", "white", "yellow"):
        keys["A"] = f"cobblemon:{color}_apricorn"
        assert (CORE / f"data/cobblemon/horizon/block/{color}_apricorn.json").is_file()
        assert craft(" A ABACEC") == (finder if color == "red" else finder + "_" + color)
        assert craft(" A ABAC C") is None
        for device, default in ((nav, "green"), (finder, "red")):
            dye = f"minecraft:{color}_dye"
            output = mixes.get(tuple(sorted([device, dye])))
            if color == default:
                assert output is None
                continue
            assert output == device + "_" + color
            if device == nav:
                assert mixes[(output,)] == nav
    assert len(grids) == 9 and len(mixes) == 18
    print("9 ingredient grids, 12 dye mixes and 6 resets verified offline")


def check():
    check_crafting()
    labels = [read(f"assets/cobblemon_explorer/lang/{lang}.json") for lang in ("en_us", "pt_br")]
    items = list((ROOT / "data/cobblemon_explorer/horizon/item").glob("explorer_*.json"))
    assert len(items) == 15, len(items)
    for item in items:
        key = item.stem
        assert read(item)["template"] == "minecraft:paper"
        assert all(lang["item.cobblemon_explorer." + key].strip() for lang in labels), key
        recipe = read(f"data/cobblemon_explorer/recipe/{key}.json")
        assert recipe["result"] == {"id": "cobblemon_explorer:" + key, "count": 1}
        if "pattern" in recipe:
            assert set("".join(recipe["pattern"]).replace(" ", "")) == set(recipe["key"])
            materials = recipe["key"].values()
        else:
            base, color = key.rsplit("_", 1)
            materials = recipe["ingredients"]
            assert materials == ["cobblemon_explorer:" + base, "minecraft:" + color + "_dye"]
        for ingredient in materials:
            if ingredient.startswith("cobblemon:"):
                name = ingredient.split(":")[1]
                assert any((CORE / f"data/cobblemon/horizon/{kind}/{name}.json").is_file()
                           for kind in ("item", "block")), ingredient
        assert read(f"assets/cobblemon_explorer/items/{key}.json")["model"]["model"] == "cobblemon_explorer:item/" + key
        texture = read(f"assets/cobblemon_explorer/models/item/{key}.json")["textures"]["layer0"]
        assert (CORE / "assets/cobblemon/textures" / (texture.split(":")[1] + ".png")).is_file()
    print(f"{len(items)} devices verified")


if __name__ == "__main__":
    check()
