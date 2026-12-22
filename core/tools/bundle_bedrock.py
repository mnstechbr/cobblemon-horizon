"""Packs assets/cobblemon/bedrock/pokemon/**.json into a few bundle files.

The launcher copies and rereads every file of an installed mod, and the ~4,300 loose Pokémon model, animation,
poser and resolver files made it freeze on Windows. render.rs reads the bundles back (`bundle/<kind>_<n>.json`):
each is one JSON object whose keys are the paths the reload listener would have listed
(`models/0001_bulbasaur/bulbasaur_male.geo`) and whose values are those files, minified.

Usage: python tools/bundle_bedrock.py [--selftest | --unbundle]
Run it after the converters write loose files; it deletes the loose files it packed. Tools that read or write the
loose files (gen_kt_posers.py, gen_lighting.py, convert_pokemon.py) need `--unbundle` first, then a bundle again.
"""
import json, os, sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "cobblemon", "bedrock", "pokemon")
KINDS = ("models", "animations", "posers", "resolvers")
LIMIT = 12 * 1024 * 1024  # the registry takes 16 MiB per content file


def chunks(entries, limit):
    """Split (key, text) pairs into lists whose JSON object stays under `limit` bytes."""
    out, cur, size = [], [], 2
    for key, text in entries:
        n = len(json.dumps(key).encode()) + len(text.encode()) + 2
        if cur and size + n > limit:
            out.append(cur); cur, size = [], 2
        cur.append((key, text)); size += n
    if cur:
        out.append(cur)
    return out


def render(chunk):
    return "{" + ",".join(json.dumps(k) + ":" + t for k, t in chunk) + "}"


def bundle(root):
    loose = []
    for kind in KINDS:
        base = os.path.join(root, kind)
        for dirpath, _, files in os.walk(base):
            for f in files:
                if f.endswith(".json"):
                    loose.append(os.path.join(dirpath, f))
    if not loose:
        print("nothing to bundle")
        return
    out_dir = os.path.join(root, "bundle")
    os.makedirs(out_dir, exist_ok=True)
    for old in os.listdir(out_dir):
        os.remove(os.path.join(out_dir, old))
    written = 0
    for kind in KINDS:
        entries = []
        for p in sorted(x for x in loose if os.path.relpath(x, root).replace(os.sep, "/").startswith(kind + "/")):
            key = os.path.relpath(p, root).replace(os.sep, "/")[: -len(".json")]
            with open(p, encoding="utf-8-sig") as fh:
                value = json.load(fh)  # fails loudly on a file that is not strict JSON
            entries.append((key, json.dumps(value, ensure_ascii=False, separators=(",", ":"))))
        for i, c in enumerate(chunks(entries, LIMIT)):
            with open(os.path.join(out_dir, f"{kind}_{i}.json"), "w", encoding="utf-8", newline="\n") as fh:
                fh.write(render(c))
            written += 1
    for p in loose:
        os.remove(p)
    for kind in KINDS:
        for dirpath, dirs, files in sorted(os.walk(os.path.join(root, kind)), key=lambda t: -len(t[0])):
            if not os.listdir(dirpath):
                os.rmdir(dirpath)
    print(f"packed {len(loose)} files into {written} bundles")


def unbundle(root):
    out_dir = os.path.join(root, "bundle")
    n = 0
    for name in sorted(os.listdir(out_dir)):
        with open(os.path.join(out_dir, name), encoding="utf-8") as fh:
            for key, value in json.load(fh).items():
                path = os.path.join(root, *key.split("/")) + ".json"
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "w", encoding="utf-8", newline="\n") as out:
                    json.dump(value, out, ensure_ascii=False, indent=2)
                n += 1
        os.remove(os.path.join(out_dir, name))
    os.rmdir(out_dir)
    print(f"unpacked {n} files")


def selftest():
    entries = [("models/a/x.geo", '{"a":1}'), ("models/b/y.geo", '{"b":[1,2]}'), ("models/c/z.geo", '{"c":"ü"}')]
    one = chunks(entries, 10**6)
    assert len(one) == 1 and json.loads(render(one[0])) == {"models/a/x.geo": {"a": 1}, "models/b/y.geo": {"b": [1, 2]}, "models/c/z.geo": {"c": "ü"}}
    many = chunks(entries, 30)
    assert len(many) == 3 and sum(len(c) for c in many) == 3
    for c in many:
        json.loads(render(c))
    print("selftest ok")


if __name__ == "__main__":
    if "--selftest" in sys.argv:
        selftest()
    elif "--unbundle" in sys.argv:
        unbundle(ROOT)
    else:
        bundle(ROOT)
