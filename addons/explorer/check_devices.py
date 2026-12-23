"""Offline integrity check for all Explorer devices, run from any directory."""
import itertools
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent
BASE = ROOT.parents[1]
CORE = BASE / ("core" if (BASE / "core").exists() else "mod")


def read(path):
    return json.loads((ROOT / path).read_text(encoding="utf-8-sig"))


def expand(ingredient):
    if not ingredient.startswith("#cobblemon_explorer:"):
        return [ingredient]
    values = read(f"data/cobblemon_explorer/tags/item/{ingredient.split(':')[1]}.json")["values"]
    return [item for value in values for item in expand(value)]


NEW_COLORS = ("orange", "magenta", "light_blue", "lime", "gray", "light_gray", "cyan", "purple", "brown")
SPECIAL = ("gholdengo", "netherite", "wanderer", "old")
# Found or given, never crafted.
UNCRAFTED = {f"explorer_navigator_{name}" for name in ("netherite", "wanderer", "old")}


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
            options = [expand(i) for i in recipe["ingredients"]]
            for mix in itertools.product(*options):
                mix = tuple(sorted(mix))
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
    for color in NEW_COLORS:
        assert mixes[tuple(sorted([nav, f"minecraft:{color}_dye"]))] == f"{nav}_{color}"
        assert mixes[(f"{nav}_{color}",)] == nav
        assert (f"{nav}_gholdengo",) not in mixes
    keys.update(P="#cobblemon_explorer:navigator", G="cobblemon:ghost_gem", O=nav + "_old", Z="cobblemon:relic_coin")
    assert craft("ZZZZPZZGZ") == nav + "_gholdengo"
    assert craft(" D COC R ") == nav
    print(f"{len(grids)} ingredient grids and {len(mixes)} mixes verified offline")


def check():
    check_crafting()
    labels = [read(f"assets/cobblemon_explorer/lang/{lang}.json") for lang in ("en_us", "pt_br", "es_es", "ru_ru", "uk_ua")]
    assert all(set(lang) == set(labels[0]) for lang in labels)
    items = list((ROOT / "data/cobblemon_explorer/horizon/item").glob("explorer_*.json"))
    assert len(items) == 28, len(items)
    tab = read("data/cobblemon_explorer/horizon/creative_tab/cobblemon_explorer.json")["items"]
    assert sorted(tab) == sorted("cobblemon_explorer:" + item.stem for item in items)
    for item in items:
        key = item.stem
        assert read(item)["template"] == "minecraft:paper"
        assert all(lang["item.cobblemon_explorer." + key].strip() for lang in labels), key
        assert read(f"assets/cobblemon_explorer/items/{key}.json")["model"]["model"] == "cobblemon_explorer:item/" + key
        texture = read(f"assets/cobblemon_explorer/models/item/{key}.json")["textures"]["layer0"]
        assert texture == "cobblemon_explorer:item/" + key
        art = (ROOT / f"assets/cobblemon_explorer/textures/item/{key}.png").read_bytes()
        assert art[:8] == b"\x89PNG\r\n\x1a\n" and art[16:24] == b"\0\0\0\x10\0\0\0\x10", key
        if key in UNCRAFTED:
            continue
        recipe = read(f"data/cobblemon_explorer/recipe/{key}.json")
        assert recipe["result"] == {"id": "cobblemon_explorer:" + key, "count": 1}
        if "pattern" in recipe:
            assert set("".join(recipe["pattern"]).replace(" ", "")) == set(recipe["key"])
            materials = recipe["key"].values()
        else:
            kind, color = re.fullmatch("explorer_(navigator|finder)_(.+)", key).groups()
            base = "#cobblemon_explorer:navigator" if kind == "navigator" else "cobblemon_explorer:explorer_finder"
            materials = recipe["ingredients"]
            assert materials == [base, "minecraft:" + color + "_dye"]
        for ingredient in materials:
            if ingredient.startswith("cobblemon:"):
                name = ingredient.split(":")[1]
                assert any((CORE / f"data/cobblemon/horizon/{kind}/{name}.json").is_file()
                           for kind in ("item", "block")), ingredient
    print(f"{len(items)} devices verified")


if __name__ == "__main__":
    check()
