"""Build five deterministic Horizon native source packages (Python 3.11+)."""
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_STORED, ZIP_DEFLATED
import argparse
import hashlib
import json
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CORE = ROOT / ("core" if (ROOT / "core").is_dir() else "mod")
ADDONS = ("essentials", "battle-plus", "explorer", "league")
PIN = tomllib.loads((CORE / "horizon-mod.toml").read_text("utf8"))
FILES = ("Cargo.toml", "Cargo.lock", "horizon-mod.toml", "LICENSE")
LIMIT = 64 * 1024 * 1024


def build(folder, expected_id, output, stage):
    manifest = tomllib.loads((folder / "horizon-mod.toml").read_text("utf8"))
    if manifest["id"] != expected_id or manifest["native"]["horizon"] != PIN["native"]["horizon"]:
        raise ValueError(f"Wrong id or incompatible Horizon target in {folder}")
    deps = {} if folder == CORE else {"cobblemon": "=" + PIN["version"]}
    if manifest.get("dependencies", {}) != deps:
        raise ValueError(f"Unexpected dependency in {folder}")
    names = list(FILES)
    names.extend(n for n in ["LICENSE-ASSETS", "NOTICE", "icon.png"] if (folder / n).is_file())
    for tree in ("src", "data", "assets"):
        for f in (folder / tree).rglob("*"):
            if not f.is_file():
                continue
            if f.is_symlink() or not f.resolve().is_relative_to(folder.resolve()):
                raise ValueError(f"Outside package: {f}")
            if tree == "src" and f.suffix not in {".rs", ".toml"}:
                raise ValueError(f"Unexpected source: {f}")
            name = f.relative_to(folder).as_posix()
            shared = name.startswith(("data/minecraft/tags/", "data/c/tags/", "assets/minecraft/atlases/"))
            if tree != "src" and not shared and name.split("/")[1] not in [expected_id, *manifest.get("namespaces", [])]:
                raise ValueError(f"Unowned namespace: {name}")
            names.append(name)
    if "src/lib.rs" not in names:
        raise ValueError(f"Missing entry point in {folder}")
    path = output / f"{expected_id}-{manifest['version']}.hmod"
    temp = path.with_suffix(".partial")
    with ZipFile(temp, "w") as z:
        for name in sorted(names):
            info = ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.external_attr = 0o644 << 16
            info.compress_type = ZIP_STORED if name.endswith((".png", ".ogg")) else ZIP_DEFLATED
            data = (folder / name).read_bytes()
            if name.endswith((".rs", ".toml", ".json", ".lock", ".mcmeta", ".ini", "/license")) or name.startswith(("LICENSE", "NOTICE")):
                data = data.replace(b"\r\n", b"\n")
            z.writestr(info, data)
    if temp.stat().st_size > LIMIT:
        raise ValueError(f"Over 64 MiB: {expected_id}")
    with ZipFile(temp) as z:
        if z.testzip() is not None:
            raise ValueError(f"CRC failed for {expected_id}")
        if stage:
            z.extractall(stage / expected_id)
    temp.replace(path)
    with path.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    result = dict(file=path.name, size=path.stat().st_size, entries=len(names), sha256=sha)
    print(expected_id, result, flush=True)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", type=Path, help="New folder of sibling projects for native-build")
    parser.add_argument("--output", type=Path, default=ROOT / "target" / "packages")
    args = parser.parse_args()
    if args.stage:
        args.stage.mkdir(parents=True, exist_ok=False)
    args.output.mkdir(parents=True, exist_ok=True)
    packages = [build(CORE, "cobblemon", args.output, args.stage)]
    for key in ADDONS:
        packages.append(build(ROOT / "addons" / key, "cobblemon_" + key.replace("-", "_"), args.output, args.stage))
    (args.output / "packages.json").write_text(json.dumps(packages, indent=2) + "\n", "utf8")
