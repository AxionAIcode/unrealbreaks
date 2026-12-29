"""Writes THIRD-PARTY.txt: the licenses of every crate that ends up in the programs. Run it after changing Cargo.toml."""
import collections, json, pathlib, subprocess
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--locked"]))
texts = collections.defaultdict(list)
for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if not p["source"]: continue
    files = [f for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()) if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"))]
    # where there is a choice, the MIT text is enough
    mit = [f for f in files if "MIT" in f.name.upper()]
    text = "\n\n".join(f.read_text("utf8", "replace").strip().replace("\r", "") for f in (mit or files)) or "No license file in the package. License: " + (p["license"] or "see its repository")
    texts[text].append(f'{p["name"]} {p["version"]} ({p["license"]})')
rule = "=" * 80
fonts = pathlib.Path("ui/fonts/LICENSE.txt").read_text("utf8")
out = f"UnrealBreaks contains these open source packages and fonts.\n\n{rule}\nBricolage Grotesque and Inter (fonts)\n{rule}\n\n{fonts}\n" + "".join(f"\n{rule}\n" + "\n".join(names) + f"\n{rule}\n\n{text}\n" for text, names in texts.items())
pathlib.Path("THIRD-PARTY.txt").write_text(out, "utf8", newline="\n")
print(sum(map(len, texts.values())), "packages,", len(texts), "texts,", len(out) // 1024, "KB")
