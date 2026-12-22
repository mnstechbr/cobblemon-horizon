#!/usr/bin/env python3
"""Cobblemon's Snowstorm (Bedrock) particle effects for the Pokémon: send-out (every ball's casual and battle
sendflash, ballsparks, ballsendsparkle and its ballsparkle), the shiny rings, sparkles and glimmers and the status
ailments, and the battle moves' effects.

Each effect becomes a particle type `cobblemon:ss_<name>`:
  assets/cobblemon/particles/ss_<name>.json     its sprite set: the texture cut into a grid of UV cells
  assets/cobblemon/textures/particle/snowstorm/<hash>.png   one cell (shared by effects that use the same one)
and src/particles/effects.rs holds what the runtime (src/particles) needs of the effect, Molang kept as strings:
  t type, m material (alpha|blend|add), rate ["instant", n] | ["steady", rate, max],
  life ["once", active] | ["looping", active, sleep] | ["expression", activation, expiration],
  shape {k point|sphere|disc|box, o offset[3], r radius, h half[3], s surface_only, d "outwards"|"inwards"|[3], n normal[3]},
  local emitter_local_space.position (or rotation), lr emitter_local_space.rotation, lv emitter_local_space.velocity,
  es cobblemon:emitter_space scaling "entity", at the shape's attachment_options [position, rotation, scale],
  co particle_motion_collision {r radius, dr drag (friction), b restitution, x expire_on_contact, e enabled} | null
     (null without a collision_radius, as SnowstormParticleReader leaves collision off), pl max_lifetime, sp speed (or [3]), ac acceleration[3], dr drag,
  pm parametric relative_position[3] | null, mo motion d(ynamic)|p(arametric)|s(tatic), sz size[2],
  uv {g [cols, rows, cell_w, cell_h, origin_u, origin_v], fb {b base[2], s step[2], f fps, m max, st stretch, l loop} | e [u, v]},
  tint [r, g, b, a] | {i interpolant, g [[t, [r, g, b, a]], ...]} | null,
  ev / pev {c [event...], x [event...], tl [[t, [event...]], ...]} | null: emitter_/particle_lifetime_events
     (creation, expiration and timeline), each event ["p", effect, type, pre_effect_expression] (particle_effect),
     ["s", sound] (sound_effect, its id as ResourceLocation parses it), ["q", sound, volume, pitch] (a q.sound(...)
     expression: cobblemon namespace by default, played at the listener; q.random becomes math.random, the same
     function in the runtime's Molang) or ["x", expression] (any other expression),
  ei emitter_initialization [creation, per_update], pi particle_initialization [per_update, per_render],
  kill particle expiration_expression, cv curves [[v.name, kind, input, horizontal_range, nodes], ...]
Run from anywhere: python3 Cobblemon/mod/tools/convert_snowstorm.py [--test]
"""
import hashlib
import json
import re
import sys
from pathlib import Path

MOD = Path(__file__).resolve().parents[1]
RES = next((r / "java-original/common/src/main/resources/assets/cobblemon" for r in
            (MOD.parent, Path.home() / "Projetos/Horizon Mod Ports/Cobblemon") if (r / "java-original").is_dir()),
           MOD.parent / "java-original/common/src/main/resources/assets/cobblemon")
PARTICLES = RES / "bedrock/particles"
MAX_CELLS = 256


def selected():
    """Every effect, moves/ (the battle action effects') included."""
    return sorted(PARTICLES.glob("**/*.particle.json"))


def is_num(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def name_of(identifier):
    """cobblemon:pokeball/casual/sendflash -> ss_pokeball_casual_sendflash"""
    path = identifier.split(":", 1)[-1]
    # These coexist with protect_block and protect_blockchip. Keep other published IDs stable.
    if path in ("protect-block", "protect-blockchip"):
        return "ss_" + path
    return "ss_" + "".join(c if c.isalnum() or c == "_" else "_" for c in path.lower())


def check_names(identifiers):
    owners = {}
    for identifier in identifiers:
        name = name_of(identifier)
        previous = owners.setdefault(name, identifier)
        if previous != identifier:
            raise ValueError(f"{previous} and {identifier} both map to {name}")


def texture_path(t):
    """SnowstormParticleReader: drop .png, particles/ and textures/."""
    t = t[:-4] if t.endswith(".png") else t
    return t.replace("particles/", "").replace("textures/", "")


def grid(uv, png_size):
    """The UV cells: the flipbook's or the uv_size, aligned on a numeric base; the whole texture otherwise."""
    tw, th = uv.get("texture_width", png_size[0]), uv.get("texture_height", png_size[1])
    fb = uv.get("flipbook")
    size = fb.get("size_UV") if fb else uv.get("uv_size")
    base = fb.get("base_UV") if fb else uv.get("uv")
    if not (isinstance(size, list) and all(is_num(x) and x > 0 for x in size)):
        size = [tw, th]
    base = base if isinstance(base, list) and len(base) == 2 else [0, 0]
    origin = [base[i] % size[i] if is_num(base[i]) else 0 for i in range(2)]
    cols = max(1, int((tw - origin[0]) // size[0]))
    rows = max(1, int((th - origin[1]) // size[1]))
    while cols * rows > MAX_CELLS:
        rows -= 1
    return [cols, rows, size[0], size[1], origin[0], origin[1]], (tw, th)


def effect(j):
    pe = j["particle_effect"]
    desc, c = pe["description"], pe["components"]
    out = {"t": "cobblemon:" + name_of(desc["identifier"]),
           "m": desc.get("basic_render_parameters", {}).get("material", "particles_alpha").split("_")[-1]}
    if "minecraft:emitter_rate_instant" in c:
        out["rate"] = ["instant", c["minecraft:emitter_rate_instant"].get("num_particles", 10)]
    elif "minecraft:emitter_rate_steady" in c:
        r = c["minecraft:emitter_rate_steady"]
        out["rate"] = ["steady", r.get("spawn_rate", 1), r.get("max_particles", 50)]
    else:
        out["rate"] = ["instant", 0]
    if "minecraft:emitter_lifetime_looping" in c:
        l = c["minecraft:emitter_lifetime_looping"]
        out["life"] = ["looping", l.get("active_time", 10), l.get("sleep_time", 0)]
    elif "minecraft:emitter_lifetime_expression" in c:
        l = c["minecraft:emitter_lifetime_expression"]
        out["life"] = ["expression", l.get("activation_expression", 1), l.get("expiration_expression", 0)]
    else:
        out["life"] = ["once", c.get("minecraft:emitter_lifetime_once", {}).get("active_time", 10)]
    shape = {"k": "point", "o": [0, 0, 0], "r": 1, "h": [0, 0, 0], "s": False, "d": "outwards", "n": [0, 1, 0]}
    for k in ("point", "sphere", "disc", "box"):
        s = c.get(f"minecraft:emitter_shape_{k}")
        if s is not None:
            shape.update({"k": k, "o": s.get("offset", [0, 0, 0]), "r": s.get("radius", 1),
                          "h": s.get("half_dimensions", [0, 0, 0]), "s": s.get("surface_only", False),
                          "d": s.get("direction", [0, 0, 0] if k == "point" else "outwards")})
            pn = s.get("plane_normal", [0, 1, 0])
            shape["n"] = {"x": [1, 0, 0], "y": [0, 1, 0], "z": [0, 0, 1]}.get(pn, pn) if isinstance(pn, str) else pn
            break
    out["shape"] = shape
    ls = c.get("minecraft:emitter_local_space", {})
    # SnowstormParticleReader: local rotation implies local position
    out["lr"] = bool(ls.get("rotation", False))
    out["local"] = out["lr"] or bool(ls.get("position", False))
    out["lv"] = bool(ls.get("velocity", False))
    out["es"] = c.get("cobblemon:emitter_space", {}).get("scaling", "world") == "entity"
    # getAttachmentOptions: position on, rotation and scale off; local rotation turns rotation on (not for spheres)
    sj = next((c[f"minecraft:emitter_shape_{k}"] for k in ("point", "sphere", "disc", "box") if f"minecraft:emitter_shape_{k}" in c), {})
    ao = {k.lower(): bool(v) for k, v in sj.get("attachment_options", {}).items()}
    if out["lr"] and shape["k"] != "sphere":
        ao.setdefault("rotation", True)
    out["at"] = [ao.get("position", True), ao.get("rotation", False), ao.get("scale", False)]
    co = c.get("minecraft:particle_motion_collision")
    # SnowstormParticleReader: no collision_radius, no collision (enabled 0); drag is the friction, restitution the bounce
    out["co"] = {"r": co["collision_radius"], "dr": co.get("collision_drag", 10), "b": co.get("coefficient_of_restitution", 0),
                 "x": bool(co.get("expire_on_contact", False)), "e": co.get("enabled", 1)} if co and "collision_radius" in co else None
    out["pl"] = c.get("minecraft:particle_lifetime_expression", {}).get("max_lifetime", 1)
    out["sp"] = c.get("minecraft:particle_initial_speed", 0)
    dyn = c.get("minecraft:particle_motion_dynamic", {})
    out["ac"], out["dr"] = dyn.get("linear_acceleration", [0, 0, 0]), dyn.get("linear_drag_coefficient", 0)
    par = c.get("minecraft:particle_motion_parametric")
    out["pm"] = par.get("relative_position") if par else None
    # SnowstormParticleReader: dynamic motion if given, else parametric, else static
    out["mo"] = "d" if "minecraft:particle_motion_dynamic" in c else "p" if par else "s"
    bb = c.get("minecraft:particle_appearance_billboard", {})
    out["sz"] = bb.get("size", [0.1, 0.1])
    uv = bb.get("uv", {})
    tex = texture_path(desc.get("basic_render_parameters", {}).get("texture", ""))
    tint = c.get("minecraft:particle_appearance_tinting", {}).get("color")
    if isinstance(tint, dict):
        stops = tint.get("gradient", {})
        if isinstance(stops, list):  # evenly spaced
            stops = {str(i / max(1, len(stops) - 1)): v for i, v in enumerate(stops)}
        tint = {"i": tint.get("interpolant", 0), "g": sorted(([float(k), hex_rgba(v)] for k, v in stops.items()), key=lambda s: s[0])}
    elif isinstance(tint, str):
        tint = hex_rgba(tint)
    out["tint"] = tint
    defs = pe.get("events", {})
    out["ev"] = events(defs, c.get("minecraft:emitter_lifetime_events", {}))
    out["pev"] = events(defs, c.get("minecraft:particle_lifetime_events", {}))
    ei, pi = c.get("minecraft:emitter_initialization", {}), c.get("minecraft:particle_initialization", {})
    out["ei"] = [ei.get("creation_expression"), ei.get("per_update_expression")]
    out["pi"] = [pi.get("per_update_expression"), pi.get("per_render_expression")]
    out["kill"] = c.get("minecraft:particle_lifetime_expression", {}).get("expiration_expression")
    out["cv"] = curves(pe.get("curves", {}))
    return out, tex, uv


def var_name(n):
    """variable.x / v.x -> v.x, as the runtime's MoLang names it."""
    return "v." + n.split(".", 1)[1] if "." in n else "v." + n


def curves(defs):
    """MoLangCurve: [name, kind, input, horizontal_range, nodes]; bezier_chain nodes [[time, value, slope]...] sorted."""
    out = []
    for n, cv in defs.items():
        kind = cv.get("type", "linear")
        nodes = cv.get("nodes", [])
        if kind == "bezier_chain":
            nodes = sorted([float(k), v.get("value", 0), v.get("slope", 0)] for k, v in nodes.items())
        out.append([var_name(n), kind, cv.get("input", 0), cv.get("horizontal_range", 1), nodes])
    return out


def sound_call(expr):
    """q.sound('id', volume, pitch) -> ["q", "cobblemon:id", volume, pitch] (volume/pitch Molang kept as text)."""
    m = re.search(r"q\.sound\(\s*'([^']+)'\s*(?:,\s*([^,()]+(?:\([^()]*\))?))?\s*(?:,\s*(.+?))?\s*\)\s*;?\s*$", expr or "")
    if not m:
        return None
    sound = m.group(1) if ":" in m.group(1) else "cobblemon:" + m.group(1)
    num = lambda v, d: d if v is None else (float(v) if re.fullmatch(r"-?[\d.]+", v.strip()) else v.strip().replace("q.random(", "math.random("))
    return ["q", sound, num(m.group(2), 1), num(m.group(3), 1)]


def event_list(defs, names):
    out = []
    for n in names if isinstance(names, list) else [names]:
        d = defs.get(n, {})
        if "particle_effect" in d:
            pe = d["particle_effect"]
            out.append(["p", pe["effect"], pe.get("type", "emitter"), pe.get("pre_effect_expression")])
        snd = d.get("sound_effect", {}).get("event_name")
        if snd and snd != "q.sound":
            out.append(["s", snd if ":" in snd else "minecraft:" + snd])
        q = sound_call(d.get("expression"))
        if q:
            out.append(q)
        elif d.get("expression"):
            out.append(["x", d["expression"]])
    return out


def events(defs, life):
    """emitter_/particle_lifetime_events: creation, expiration and the timeline (seconds)."""
    c = event_list(defs, life.get("creation_event", []))
    x = event_list(defs, life.get("expiration_event", []))
    tl = sorted(([float(t), event_list(defs, n)] for t, n in life.get("timeline", {}).items()), key=lambda x: x[0])
    tl = [t for t in tl if t[1]]
    return {"c": c, "x": x, "tl": tl} if c or x or tl else None


def hex_rgba(h):
    """parseHex: #AARRGGBB (a bare colour array passes through)."""
    if isinstance(h, list):
        return (h + [1])[:4]
    h = h.lstrip("#")
    if len(h) == 6:
        h = "ff" + h
    a, r, g, b = (int(h[i:i + 2], 16) / 255 for i in (0, 2, 4, 6))
    return [round(r, 4), round(g, 4), round(b, 4), round(a, 4)]


def uv_block(uv, g):
    fb = uv.get("flipbook")
    if fb:
        return {"g": g, "fb": {"b": fb.get("base_UV", [0, 0]), "s": fb.get("step_UV", [0, 0]), "f": fb.get("frames_per_second", 8),
                               "m": fb.get("max_frame", 1), "st": fb.get("stretch_to_lifetime", False), "l": fb.get("loop", False)}}
    return {"g": g, "e": uv.get("uv", [0, 0])}


def selftest():
    assert name_of("cobblemon:pokeball/casual/sendflash") == "ss_pokeball_casual_sendflash"
    check_names(["cobblemon:protect" + sep + suffix for sep in "-_" for suffix in ("block", "blockchip")])
    if PARTICLES.is_dir():
        check_names(json.loads(f.read_bytes())["particle_effect"]["description"]["identifier"] for f in selected())
    assert texture_path("textures/particles/balls/pokeball/casual/sendcasual") == "balls/pokeball/casual/sendcasual"
    assert hex_rgba("#00FFFFFF") == [1.0, 1.0, 1.0, 0.0] and hex_rgba("#ff102030")[3] == 1.0
    g, _ = grid({"texture_width": 384, "texture_height": 32, "flipbook": {"base_UV": [0, 0], "size_UV": [32, 32]}}, (384, 32))
    assert g == [12, 1, 32, 32, 0, 0], g
    g, _ = grid({"texture_width": 64, "texture_height": 40, "uv": ["math.floor(v.x)*8", 8], "uv_size": [8, 8]}, (64, 40))
    assert g == [8, 5, 8, 8, 0, 0], g
    e, tex, _ = effect({"particle_effect": {"description": {"identifier": "cobblemon:sleep_actor",
        "basic_render_parameters": {"material": "particles_blend", "texture": "textures/particles/generic/status/sleep_zzz"}},
        "components": {"minecraft:emitter_rate_steady": {"spawn_rate": 1.6, "max_particles": 3},
                       "minecraft:emitter_lifetime_once": {"active_time": 2},
                       "minecraft:emitter_shape_point": {"offset": [0, "q.entity_height*0.5", 0]},
                       "minecraft:particle_appearance_tinting": {"color": {"interpolant": "v.particle_age", "gradient": {"0.0": "#ffffffff", "1.0": "#00FFFFFF"}}}}}})
    assert e["t"] == "cobblemon:ss_sleep_actor" and e["m"] == "blend" and e["rate"] == ["steady", 1.6, 3] and e["life"] == ["once", 2]
    assert e["shape"]["o"] == [0, "q.entity_height*0.5", 0] and e["tint"]["g"][1] == [1.0, [1.0, 1.0, 1.0, 0.0]]
    assert tex == "generic/status/sleep_zzz" and e["ev"] is None and e["co"] is None and not e["lr"]
    assert e["at"] == [True, False, False] and not e["es"] and not e["lv"] and e["mo"] == "s"
    e, _, _ = effect({"particle_effect": {"description": {"identifier": "cobblemon:y"}, "components": {
        "minecraft:emitter_local_space": {"rotation": True, "velocity": True}, "cobblemon:emitter_space": {"scaling": "entity"},
        "minecraft:emitter_shape_disc": {"attachment_options": {"scale": True}}}}})
    assert e["local"] and e["lv"] and e["es"] and e["at"] == [True, True, True], e
    e, _, _ = effect({"particle_effect": {"description": {"identifier": "cobblemon:x"}, "components": {
        "minecraft:emitter_local_space": {"position": True, "rotation": True},
        "minecraft:particle_motion_collision": {"collision_drag": 5, "collision_radius": 0.05},
        "minecraft:particle_motion_dynamic": {}, "minecraft:particle_motion_parametric": {}}}})
    assert e["mo"] == "d" and e["lr"] and e["co"] == {"r": 0.05, "dr": 5, "b": 0, "x": False, "e": 1}, e["co"]
    ev = events({"a": {"particle_effect": {"effect": "cobblemon:shiny_ring2", "type": "particle"}},
                 "b": {"sound_effect": {"event_name": "cobblemon:particle.shiny_chime"}},
                 "w": {"sound_effect": {"event_name": "particle.wild_shiny_ambient_chime"}},
                 "q": {"sound_effect": {"event_name": "q.sound"}, "expression": "q.sound('particle.shiny_ambient_chime',1.0,q.random(0.8,1.2))"}},
                {"creation_event": ["a", "b", "w", "q"], "timeline": {"0.70": "a"}})
    assert ev["c"] == [["p", "cobblemon:shiny_ring2", "particle", None], ["s", "cobblemon:particle.shiny_chime"],
                       ["s", "minecraft:particle.wild_shiny_ambient_chime"],
                       ["q", "cobblemon:particle.shiny_ambient_chime", 1.0, "math.random(0.8,1.2)"]], ev["c"]
    assert ev["tl"] == [[0.7, [["p", "cobblemon:shiny_ring2", "particle", None]]]] and ev["x"] == []
    ev = events({"e": {"expression": "v.x = 1;"}}, {"expiration_event": "e"})
    assert ev == {"c": [], "x": [["x", "v.x = 1;"]], "tl": []}, ev
    cv = curves({"variable.size": {"type": "bezier_chain", "input": "v.particle_age",
                                   "nodes": {"1.0": {"value": 1, "slope": 0}, "0.0": {"value": 0, "slope": 2}}},
                 "v.q": {"type": "linear", "input": "v.particle_age", "horizontal_range": "v.particle_lifetime", "nodes": [0, 1, 0]}})
    assert cv == [["v.size", "bezier_chain", "v.particle_age", 1, [[0.0, 0, 2], [1.0, 1, 0]]],
                  ["v.q", "linear", "v.particle_age", "v.particle_lifetime", [0, 1, 0]]], cv
    print("selftest ok")


if __name__ == "__main__":
    selftest()
    if "--test" in sys.argv:
        sys.exit()
    from PIL import Image
    tex_out = MOD / "assets/cobblemon/textures/particle/snowstorm"
    set_out = MOD / "assets/cobblemon/particles"
    tex_out.mkdir(parents=True, exist_ok=True)
    for old in list(tex_out.glob("*.png")) + list(set_out.glob("ss_*.json")):
        old.unlink()
    effects, cells, skipped = {}, {}, []
    for f in selected():
        e, tex, uv = effect(json.loads(f.read_text()))
        png = RES / "textures/particle" / (tex + ".png")
        if png.exists():
            img = Image.open(png).convert("RGBA")
        else:
            # the atlas has no such sprite: Minecraft draws its missing texture (the effect's events still run)
            skipped.append(f"{f.relative_to(PARTICLES)}: no texture {tex}, missing texture drawn")
            img, tex, uv = Image.new("RGBA", (16, 16), (0, 0, 0, 255)), "missingno", {}
            for x in range(16):
                for y in range(16):
                    if (x < 8) != (y < 8):
                        img.putpixel((x, y), (248, 0, 248, 255))
        g, (tw, th) = grid(uv, img.size)
        sx, sy = img.size[0] / tw, img.size[1] / th
        sprites = []
        for row in range(g[1]):
            for col in range(g[0]):
                u, v = g[4] + col * g[2], g[5] + row * g[3]
                box = (round(u * sx), round(v * sy), round((u + g[2]) * sx), round((v + g[3]) * sy))
                # a cell under a pixel (evo_particles' 1x1 UV on the 8x32 "invisible" texture) keeps one pixel
                box = (box[0], box[1], max(box[2], box[0] + 1), max(box[3], box[1] + 1))
                key = hashlib.sha1(f"{tex}|{box}".encode()).hexdigest()[:12]
                if key not in cells:
                    cells[key] = True
                    img.crop(box).save(tex_out / f"{key}.png")
                sprites.append(f"cobblemon:snowstorm/{key}")
        e["uv"] = uv_block(uv, g)
        name = e["t"].split(":", 1)[1]
        (set_out / f"{name}.json").write_text(json.dumps({"textures": sprites}, indent=1) + "\n")
        effects[json.loads(f.read_text())["particle_effect"]["description"]["identifier"]] = e
    text = json.dumps(effects, separators=(",", ":"), sort_keys=True)
    assert '"###' not in text
    path = MOD / "src/particles/effects.rs"
    path.parent.mkdir(exist_ok=True)
    path.write_text(f'//! Generated by tools/convert_snowstorm.py.\npub const EFFECTS: &str = r###"{text}"###;\n')
    (MOD / "tools/convert_snowstorm.skipped.txt").write_text("".join(s + "\n" for s in skipped))
    print(f"{len(effects)} effects, {len(cells)} sprite cells, {len(skipped)} skipped -> {path}")
