#!/usr/bin/env python3
"""Fossil data for src/fossil: Cobblemon's data/cobblemon/fossils/*.json (Fossils) and natural_materials/*.json
(NaturalMaterials), as one JSON string in src/fossil/data.rs, and the same files copied into mod/data so a datapack
sees them where Cobblemon has them; and patches the monitor's and the tank's block files (per-state shapes, the
monitor's light), so run it again after tools/convert.py. The block models and textures the machine draws are copied by tools/convert.py
(blockstates, models/block, textures/block/functional); this checks they are there.
Run from anywhere: python3 mod/tools/gen_fossils.py [--selftest]"""
import json, pathlib, re, shutil, sys
MOD = pathlib.Path(__file__).resolve().parent.parent
RES = MOD.parent / "java-original/common/src/main/resources"
DATA = RES / "data/cobblemon"
OUT = MOD / "src/fossil/data.rs"
# Models the block entity renderers draw on their own (CobblemonBakingOverrides), registered as standalone models.
MODELS = ["restoration_tank_connector"] + [f"restoration_tank_fluid_chunked_{i}" for i in range(1, 9)] + \
         ["restoration_tank_fluid_bubbling"]
BLOCKS = ["fossil_analyzer", "restoration_tank", "monitor"]
KT = MOD.parent / "java-original/common/src/main/kotlin/com/cobblemon/mod/common/block"
BOX = re.compile(r"Shapes\.box\(([^)]*)\)")


def boxes(text):
    return [[float(v.strip().rstrip("F")) for v in m[1].split(",")] for m in BOX.finditer(text)]


def block_patches():
    """What tools/convert.py's generic block files miss: MonitorBlock's HITBOX_<facing>, RestorationTankBlock.getShape
    per part, and MonitorBlock's light 13 while the screen is on."""
    mon = (KT / "MonitorBlock.kt").read_text()
    facing = {}
    for f in ("SOUTH", "NORTH", "EAST", "WEST"):
        body = re.search(rf"val HITBOX_{f} = Shapes\.or\((.*?)\n        \)", mon, re.S)[1]
        facing[f.lower()] = boxes(body)
    tank = (KT / "RestorationTankBlock.kt").read_text()
    shape = boxes(re.search(r"override fun getShape\((.*?)\n    }", tank, re.S)[1])
    assert len(shape) == 4, shape
    return {
        "monitor": {"shapes": {"properties": ["facing"], "values": facing},
                    "state_light": {"properties": ["screen"], "values": {"off": 0}, "default": 13}},
        "restoration_tank": {"shapes": {"properties": ["part"], "values": {"top": shape[:2], "bottom": shape[2:]}}},
    }


def patch_blocks():
    for b, patch in block_patches().items():
        f = MOD / f"data/cobblemon/horizon/block/{b}.json"
        d = json.loads(f.read_text())
        d.update(patch)
        f.write_text(json.dumps(d, indent=2) + "\n")


def build():
    fossils = {}
    for f in sorted((DATA / "fossils").glob("*.json")):
        d = json.loads(f.read_text())
        fossils[f"cobblemon:{f.stem}"] = {"result": d["result"], "fossils": d["fossils"]}
    materials = []
    # NaturalMaterials.reload goes through the files in load order (by name) and keeps the last entry per item/tag.
    for f in sorted((DATA / "natural_materials").glob("*.json")):
        for m in json.loads(f.read_text()):
            e = {"content": m.get("content", 0)}
            for k in ("item", "tag", "returnItem"):
                if m.get(k):
                    e[k] = m[k].lstrip("#") if k == "tag" else m[k]
            materials.append(e)
    return {"fossils": fossils, "materials": materials}


def copy_data():
    for sub in ("fossils", "natural_materials"):
        dst = MOD / "data/cobblemon" / sub
        dst.mkdir(parents=True, exist_ok=True)
        for f in sorted((DATA / sub).glob("*.json")):
            shutil.copy2(f, dst / f.name)


def selftest(data):
    f = data["fossils"]
    assert len(f) == 15, len(f)
    assert f["cobblemon:aerodactyl"] == {"result": "aerodactyl", "fossils": ["cobblemon:old_amber_fossil"]}
    assert sorted(f["cobblemon:arctozolt"]["fossils"]) == ["cobblemon:fossilized_bird", "cobblemon:fossilized_dino"]
    m = data["materials"]
    stew = next(x for x in m if x.get("item") == "cobblemon:leek_and_potato_stew")
    assert stew == {"content": 4, "item": "cobblemon:leek_and_potato_stew", "returnItem": "minecraft:bowl"}, stew
    assert {"content": 2, "tag": "cobblemon:berries"} in m
    assert all(("item" in x) != ("tag" in x) for x in m), "each material names an item or a tag"
    ingredients = {i for x in f.values() for i in x["fossils"]}
    tag = json.loads((DATA / "tags/item/fossils.json").read_text())["values"]
    assert ingredients == set(tag), ingredients ^ set(tag)
    for b in BLOCKS:
        assert (MOD / f"assets/cobblemon/blockstates/{b}.json").exists(), f"{b}: run tools/convert.py first"
        assert (MOD / f"data/cobblemon/horizon/block/{b}.json").exists(), b
    mon = json.loads((MOD / "data/cobblemon/horizon/block/monitor.json").read_text())
    assert mon["shapes"]["values"]["north"][3] == [0.1875, 0.375, 0.0625, 0.8125, 0.875, 0.875], mon["shapes"]
    assert mon["state_light"]["default"] == 13
    tank = json.loads((MOD / "data/cobblemon/horizon/block/restoration_tank.json").read_text())
    assert tank["shapes"]["values"]["top"] == [[0.0625, 0.0, 0.0625, 0.9375, 0.8125, 0.9375], [0.0, 0.8125, 0.0, 1.0, 1.0, 1.0]]
    for mdl in MODELS:
        assert (MOD / f"assets/cobblemon/models/block/{mdl}.json").exists(), mdl
    for t in ("fossil_analyzer", "restoration_tank", "restoration_tank_fluid_bubbling", "monitor/monitor"):
        assert (MOD / f"assets/cobblemon/textures/block/functional/{t}.png").exists(), t
    for d in (DATA / "fossils", DATA / "natural_materials"):
        for src in d.glob("*.json"):
            assert (MOD / "data/cobblemon" / d.name / src.name).read_bytes() == src.read_bytes(), src
    print(f"selftest ok: {len(f)} fossils, {len(m)} natural materials, {len(MODELS)} standalone models")


if __name__ == "__main__":
    data = build()
    if "--selftest" not in sys.argv:
        copy_data()
        patch_blocks()
        text = json.dumps(data, separators=(",", ":"), sort_keys=True)
        assert '"##' not in text
        OUT.parent.mkdir(parents=True, exist_ok=True)
        OUT.write_text("// @generated by tools/gen_fossils.py from Cobblemon's data/cobblemon/fossils and natural_materials.\n"
                       "pub const DATA: &str = r##\"" + text + "\"##;\n")
        print("wrote", OUT)
    selftest(data)
