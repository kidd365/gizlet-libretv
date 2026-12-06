#!/usr/bin/env python3
"""Capture real 640x480 zh-CN screenshots of LibreTV for the Gizlet Store."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from PIL import Image

STORE = Path(__file__).resolve().parent
APP = STORE.parent
SHOTS_DIR = STORE / "screenshots"


def run_script(binary: Path, app_dir: Path, save_dir: Path, script: str) -> None:
    env = os.environ.copy()
    env["RAYUI_WINDOW"] = "640x480"
    env["RAYUI_SCRIPT"] = script
    env["GIZLET_LANG"] = "zh-CN"
    env["GIZLET_APP_DIR"] = str(app_dir)
    env["GIZLET_SAVE_DIR"] = str(save_dir)
    env["GIZLET_SWAP_AB"] = "0"
    env.setdefault("LIBGL_ALWAYS_SOFTWARE", "1")
    cmd = [
        "xvfb-run",
        "-a",
        "-s",
        "-screen 0 640x480x24 -noreset",
        str(binary),
    ]
    result = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=120)
    if result.returncode != 0:
        sys.stderr.write(result.stdout)
        sys.stderr.write(result.stderr)
        raise RuntimeError(f"Capture failed (exit {result.returncode})")


def verify_shot(path: Path) -> None:
    if not path.is_file():
        raise RuntimeError(f"Missing screenshot: {path}")
    with Image.open(path) as img:
        if img.size != (640, 480):
            img.resize((640, 480), Image.Resampling.LANCZOS).save(path, format="PNG", optimize=True)
        else:
            img.convert("RGB").save(path, format="PNG", optimize=True)
    print(f"Captured {path.name} ({path.stat().st_size} bytes)")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "binary",
        nargs="?",
        default=str(APP / "target/release/gizlet-libretv"),
        help="Path to desktop gizlet-libretv executable",
    )
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        raise SystemExit(f"Binary not found: {binary}")
    app_dir = binary.parent
    if not (app_dir / "pinyin.tsv").is_file():
        subprocess.run([sys.executable, str(APP / "tools/assets.py"), str(app_dir)], check=True)
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="libretv-store-shots-") as tmp:
        save_dir = Path(tmp) / "save"
        save_dir.mkdir(parents=True, exist_ok=True)
        shots = {
            "discover": SHOTS_DIR / "01-discover.png",
            "detail": SHOTS_DIR / "02-detail.png",
            "baidu": SHOTS_DIR / "03-baidu-qr.png",
            "quark": SHOTS_DIR / "04-quark-qr.png",
            "settings": SHOTS_DIR / "05-settings.png",
        }
        script = ",".join(
            [
                "wait:240",
                f"shot:{shots['discover']}",
                "down",
                "wait:15",
                "a",
                "wait:60",
                f"shot:{shots['detail']}",
                "b",
                "wait:20",
                "r",
                "wait:20",
                "a",
                "wait:180",
                f"shot:{shots['baidu']}",
                "b",
                "wait:20",
                "r",
                "wait:20",
                "a",
                "wait:180",
                f"shot:{shots['quark']}",
                "b",
                "wait:20",
                "r",
                "wait:15",
                "r",
                "wait:30",
                f"shot:{shots['settings']}",
                "quit",
            ]
        )
        run_script(binary, app_dir, save_dir, script)
        for path in shots.values():
            verify_shot(path)


if __name__ == "__main__":
    main()
