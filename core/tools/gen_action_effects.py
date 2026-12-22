#!/usr/bin/env python3
"""Bundle Cobblemon's data/cobblemon/action_effects/**/*.json timelines (ids are file names, as ActionEffects keys them) into assets/cobblemon/action_effects.json
({"<file name>": [timeline...]}), which battle/effects.rs loads with include_str!."""
import json, pathlib
ROOT = pathlib.Path(__file__).resolve().parents[2]
SRC = ROOT / "java-original/common/src/main/resources/data/cobblemon/action_effects"
OUT = ROOT / "mod/assets/cobblemon/action_effects.json"
out = {f.stem: json.loads(f.read_text())["timeline"] for f in sorted(SRC.rglob("*.json"))}
OUT.write_text(json.dumps(out, separators=(",", ":"), sort_keys=True))
print(len(out), "timelines,", OUT.stat().st_size, "bytes")
