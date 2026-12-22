"""Writes target/horizon-mod/cobblemon.hmod: the zip the registry takes for a native source mod.

It holds what the package format accepts and nothing else (docs/modding/src/how-to/native-mods/03-data-files.md):
the manifest, icon, Cargo files, LICENSE files, src/ (.rs, .toml), assets/ and data/. PNG and OGG files are stored,
the rest deflated; entries are sorted with a fixed date, so the same tree gives the same bytes.

Usage: python tools/pack_hmod.py [--sdk-package PATH_TO_OFFICIAL_HMOD]
"""
import argparse, hashlib, json, os, tomllib, zipfile

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
TOP = ["horizon-mod.toml", "icon.png", "LICENSE", "LICENSE-ASSETS", "Cargo.toml", "Cargo.lock"]
DATE = (2026, 1, 1, 0, 0, 0)


def files():
    out = [f for f in TOP if os.path.isfile(os.path.join(ROOT, f))]
    for top in ("src", "assets", "data"):
        for dirpath, dirs, names in os.walk(os.path.join(ROOT, top)):
            dirs.sort()
            for n in sorted(names):
                rel = os.path.relpath(os.path.join(dirpath, n), ROOT).replace(os.sep, "/")
                if top == "src" and not n.endswith((".rs", ".toml")):
                    raise SystemExit(f"not allowed in src/: {rel}")
                out.append(rel)
    return out


def verified_uses(official, names):
    """Only carry the SDK's report across identical source, manifest and dependency files."""
    from pathlib import Path
    root = Path(ROOT)
    def scanned(name):
        return name in ("Cargo.toml", "Cargo.lock", "horizon-mod.toml") or name.startswith("src/")

    with zipfile.ZipFile(official) as package:
        expected = {n for n in names if scanned(n)}
        actual = [n for n in package.namelist() if scanned(n) and not n.endswith("/")]
        if len(actual) != len(expected) or set(actual) != expected or package.namelist().count("uses.json") != 1:
            raise ValueError("SDK package has different source files or no unique uses.json")
        for name in actual:
            if package.read(name) != (root / name).read_bytes():
                raise ValueError(f"Regenerate the SDK report after editing {name}")
        raw = package.read("uses.json")
        report = json.loads(raw)
        pinned = tomllib.loads((root / "horizon-mod.toml").read_text(encoding="utf-8"))["native"]["horizon"]
        if report.get("made_for") != pinned or not report.get("entries"):
            raise ValueError("SDK report is empty or targets a different Horizon revision")
        return raw


def main():
    out = os.path.join(ROOT, "target", "horizon-mod", "cobblemon.hmod")
    os.makedirs(os.path.dirname(out), exist_ok=True)
    parser = argparse.ArgumentParser()
    parser.add_argument("--sdk-package", help="Official SDK build of the same source tree")
    args = parser.parse_args()
    names = files()
    report = verified_uses(args.sdk_package, names) if args.sdk_package else None
    if report:
        names = sorted([*names, "uses.json"])
    else:
        print("No SDK report supplied. The package targets its exact Nightly only.")
    dirs = sorted({"/".join(n.split("/")[:i]) + "/" for n in names for i in range(1, n.count("/") + 1)})
    with zipfile.ZipFile(out, "w") as z:
        for d in dirs:
            z.writestr(zipfile.ZipInfo(d, DATE), b"")
        for n in names:
            info = zipfile.ZipInfo(n, DATE)
            info.external_attr = 0o644 << 16
            info.compress_type = zipfile.ZIP_STORED if n.endswith((".png", ".ogg")) else zipfile.ZIP_DEFLATED
            if n == "uses.json":
                z.writestr(info, report)
                continue
            with open(os.path.join(ROOT, n), "rb") as fh:
                z.writestr(info, fh.read())
    digest = hashlib.sha256(open(out, "rb").read()).hexdigest()
    print(f"{out}: {len(names)} files, {os.path.getsize(out) / 2**20:.1f} MiB, sha256 {digest}")


if __name__ == "__main__":
    main()
