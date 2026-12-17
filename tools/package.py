import hashlib
import json
from pathlib import Path
import re
import sys
import tomllib
import zipfile

from assets import APP, dictionary

MANIFEST_FIELDS = (
    "id",
    "name",
    "names",
    "version",
    "description",
    "descriptions",
    "kind",
    "category",
    "color",
    "runtime",
    "background",
)


def dependency_notices(metadata):
    info = json.loads(metadata.read_text("utf-8"))
    graph = {node["id"]: node for node in info["resolve"]["nodes"]}
    linked = set()
    pending = [info["resolve"]["root"]]
    while pending:
        key = pending.pop()
        if key in linked:
            continue
        linked.add(key)
        pending.extend(
            dep["pkg"] for dep in graph[key]["deps"]
            if any(kind["kind"] is None for kind in dep["dep_kinds"])
        )
    packages = [
        item for item in info["packages"] if item["id"] in linked and item["source"]
    ]
    catalog = []
    texts = {}
    for item in sorted(packages, key=lambda item: (item["name"], item["version"])):
        label = f'{item["name"]} {item["version"]}'
        source = Path(item["manifest_path"]).parent
        notices = [
            candidate for candidate in source.iterdir()
            if candidate.is_file()
            and candidate.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT"))
        ]
        for relative in ("raylib/LICENSE", "aws-lc/LICENSE"):
            candidate = source / relative
            if candidate.is_file():
                notices.append(candidate)
        if item.get("license_file"):
            notices.append(source / item["license_file"])
        catalog.append(f'{label} — {item["license"] or "See notice"}\n')
        if not notices:
            raise ValueError(f"License text missing for {label}")
        for notice in sorted(set(notices)):
            text = notice.read_text(encoding="utf-8-sig").strip()
            texts.setdefault(text, []).append(f"{label} / {notice.relative_to(source)}")
    sections = ["Rust dependency notices\n", *catalog]
    for text, labels in texts.items():
        sections += ["\n" + "\n".join(labels) + "\n\n", text, "\n"]
    return "".join(sections).encode("utf-8")


def package(binary, media, metadata, folder):
    spec = tomllib.loads((APP / "gizlet.toml").read_text("utf-8"))
    for control in spec.get("controls", []):
        labels = [control.get("action"), *control.get("actions", {}).values()]
        if any(not isinstance(label, str) or not label.strip() or len(label) > 60 for label in labels):
            raise ValueError(f"Control {control['button']} descriptions must be 1–60 characters")
    cargo = tomllib.loads((APP / "Cargo.toml").read_text("utf-8"))
    base_version = re.split(r"[-+]", spec["version"], maxsplit=1)[0]
    if base_version != cargo["package"]["version"]:
        raise ValueError("Cargo and Gizlet versions differ")
    target, = spec.pop("packages")
    manifest = {
        "schema": 1,
        **{key: spec[key] for key in MANIFEST_FIELDS if key in spec},
        **target,
    }
    expected = b"\x7fELF\x02\x01\x01"
    binary_bytes = binary.read_bytes()
    media_bytes = media.read_bytes()
    for data in (binary_bytes, media_bytes):
        if not data.startswith(expected) or data[18:20] != b"\xb7\x00":
            raise ValueError("Both inputs must be AArch64 ELF files")
    (APP / "build").mkdir(parents=True, exist_ok=True)
    pin_license = dictionary(APP / "build")
    files = {
        target["entry"]: binary_bytes,
        "lib/libgizlet_libretv_media.so": media_bytes,
        "pinyin.tsv": (APP / "build/pinyin.tsv").read_bytes(),
        "licenses/pinyin-data-MIT.txt": pin_license,
        "licenses/rust-dependencies.txt": dependency_notices(metadata),
    }
    icon_rel = spec.get("icon")
    if icon_rel:
        icon_source = APP / icon_rel
        if not icon_source.is_file():
            raise ValueError(f"Missing icon file: {icon_source}")
        icon_name = f"icon{icon_source.suffix.lower()}"
        manifest["icon"] = icon_name
        files[icon_name] = icon_source.read_bytes()
    files["manifest.json"] = (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
    font_license_dirs = [APP / "licenses/fonts", APP.parents[1] / "launcher/fonts"]
    font_licenses = []
    for candidate_dir in font_license_dirs:
        if candidate_dir.is_dir():
            font_licenses = sorted(candidate_dir.glob("*-*.txt"))
            if font_licenses:
                break
    if not font_licenses:
        raise ValueError("Font license files missing from licenses/fonts")
    for license_file in font_licenses:
        files[f"licenses/{license_file.name}"] = license_file.read_bytes()
    files["CHECKSUMS"] = "".join(
        f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(files.items())
    ).encode("ascii")
    folder.mkdir(parents=True, exist_ok=True)
    output = folder / "{id}-{version}-{target}-{tier}.gzl".format(**manifest)
    with zipfile.ZipFile(output, "w", allowZip64=False) as archive:
        for name, data in sorted(files.items()):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == target["entry"] else 0o100644) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=6)
    print(output)


if __name__ == "__main__":
    package(*(Path(argument) for argument in sys.argv[1:]))
