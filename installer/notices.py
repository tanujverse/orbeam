"""Collects the licences of the libraries inside Orbeam. Run in the project folder: python installer/notices.py > THIRD-PARTY.txt"""
import json, pathlib, subprocess, sys
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-gnu"]))
used = {n["id"] for n in meta["resolve"]["nodes"]}
texts, missing = {}, []
for p in sorted((p for p in meta["packages"] if p["id"] in used and p["source"]), key=lambda p: p["name"]):
    name = f'{p["name"]} {p["version"]} ({p["license"]}) {p["repository"] or ""}'.strip()
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.rglob("*")) if f.is_file() and f.suffix not in (".rs", ".py") and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "OFL", "UFL"))]
    if not files: missing.append(name)
    for f in files: texts.setdefault(f.read_text(errors="replace").strip(), []).append(name)
print("Orbeam contains these libraries. Their licences follow.\n")
for text, names in texts.items(): print("=" * 78, *dict.fromkeys(names), "-" * 78, text, "", sep="\n")
print("=" * 78, "These come without a licence file. Each allows Apache-2.0, which is how Orbeam uses them. Its text is above.", *missing, sep="\n")
print(len(texts), "texts,", len(missing), "without a file:", *missing, sep="\n", file=sys.stderr)
