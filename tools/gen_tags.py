#!/usr/bin/env python3
"""Writes the Cobblemon 1.8.4 tags the port lacked (activity/is_occupied, memory_module_type/is_combat and
is_desperate, entity_type/boats and cannot_have_name_tag) into data/cobblemon/tags, mapping entity ids to the
port's: `cobblemon:pokemon` is the per-species `#cobblemon:pokemon` tag, `cobblemon:empty_pokeball` is every
`thrown_<ball>` type. Entries the port doesn't register (Cobblemon's brain activities, the parked boat entity types)
are kept as optional (`required: false`) so the tags load. Run with --selftest to check without writing."""
import json, pathlib, sys
MOD = pathlib.Path(__file__).resolve().parent.parent
SRC = MOD.parent / "java-original/common/src/main/resources/data/cobblemon/tags"
OUT = MOD / "data/cobblemon/tags"
ENTITY_TYPES = MOD / "data/cobblemon/horizon/entity_type"
TAGS = ["activity/is_occupied", "memory_module_type/is_combat", "memory_module_type/is_desperate",
        "entity_type/boats", "entity_type/cannot_have_name_tag"]


def entity(v, thrown):
    if v == "cobblemon:pokemon":
        return ["#cobblemon:pokemon"]
    if v == "cobblemon:empty_pokeball":
        return thrown
    if v.startswith("cobblemon:") and not (ENTITY_TYPES / (v.split(":")[1] + ".json")).exists():
        return [{"id": v, "required": False}]
    return [v]


def build():
    thrown = sorted("cobblemon:" + f.stem for f in ENTITY_TYPES.glob("thrown_*.json"))
    out = {}
    for t in TAGS:
        values = json.loads((SRC / f"{t}.json").read_text())["values"]
        reg = t.split("/")[0]
        new = []
        for v in values:
            if reg == "entity_type":
                new += entity(v, thrown)
            elif reg == "activity" and v.startswith("cobblemon:"):
                new.append({"id": v, "required": False})  # Cobblemon's brain activities aren't registered
            else:
                new.append(v)
        out[t] = {"values": new}
    return out


def selftest(out):
    assert out["entity_type/cannot_have_name_tag"]["values"][0] == "#cobblemon:pokemon"
    assert "cobblemon:thrown_poke_ball" in out["entity_type/cannot_have_name_tag"]["values"]
    assert len(out["entity_type/cannot_have_name_tag"]["values"]) == 1 + 48, len(out["entity_type/cannot_have_name_tag"]["values"])
    assert out["entity_type/boats"]["values"] == [{"id": "cobblemon:boat", "required": False}, {"id": "cobblemon:chest_boat", "required": False}]
    assert out["activity/is_occupied"]["values"][0] == "minecraft:fight"
    assert out["memory_module_type/is_desperate"]["values"] == ["#cobblemon:is_combat", "minecraft:hurt_by", "minecraft:avoid_target"]


if __name__ == "__main__":
    out = build()
    selftest(out)
    if "--selftest" not in sys.argv:
        for t, d in out.items():
            p = OUT / f"{t}.json"
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(json.dumps(d, indent=2) + "\n")
    print(f"tags: {len(out)} ok")
