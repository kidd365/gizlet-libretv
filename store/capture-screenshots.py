#!/usr/bin/env python3
"""Capture zh-CN screenshots of PalmReel for the Gizlet Store."""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from PIL import Image, ImageDraw

STORE = Path(__file__).resolve().parent
APP = STORE.parent
SHOTS_DIR = STORE / "screenshots"
WIDTH, HEIGHT = 1024, 768


TITLES = ("群岛之声", "山路现场", "夜航电台", "海岸放映")
PALETTES = (
    ("#22324A", "#469EA4", "#FFD18B"),
    ("#49304B", "#A76791", "#F8C7BD"),
    ("#172C36", "#317169", "#B9DC9F"),
    ("#492826", "#BC5543", "#FFCB88"),
)


def sample_posters() -> list[bytes]:
    posters = []
    for index, (background, landscape, light) in enumerate(PALETTES):
        poster = Image.new("RGB", (240, 340), background)
        draw = ImageDraw.Draw(poster)
        center_x = 178 - index * 24
        draw.ellipse((center_x - 31, 48, center_x + 31, 110), fill=light)
        draw.polygon([(0, 340), (106, 104 + index * 11), (240, 250), (240, 340)], fill=landscape)
        draw.polygon([(0, 247), (72 + index * 4, 178), (186, 307), (240, 245), (240, 340), (0, 340)], fill=background)
        draw.line((0, 303, 240, 303), fill=light, width=2)
        draw.line((0, 319, 240, 319), fill=light, width=1)
        data = BytesIO()
        poster.save(data, "PNG")
        posters.append(data.getvalue())
    return posters


POSTERS = sample_posters()


class CatalogFixture(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        request = urlsplit(self.path)
        if request.path == "/vod":
            category = parse_qs(request.query).get("t", [None])[0]
            base = f"http://127.0.0.1:{self.server.server_port}"
            entries = [] if category == "3" else [
                {
                    "vod_id": index + 1,
                    "vod_name": title,
                    "vod_year": 2026,
                    "vod_pic": f"{base}/poster/{index}",
                    "type_id": 7,
                    "type_name": "大陆综艺",
                    "vod_remarks": "示例内容",
                    "vod_play_url": f"第01期${base}/sample.mp4",
                }
                for index, title in enumerate(TITLES)
            ]
            content_type = "application/json"
            content = json.dumps({
                "class": [
                    {"type_id": 1, "type_name": "电影"},
                    {"type_id": 2, "type_name": "连续剧"},
                    {"type_id": 3, "type_name": "综艺"},
                    {"type_id": 4, "type_name": "动漫"},
                    {"type_id": 7, "type_pid": 3, "type_name": "大陆综艺"},
                    {"type_id": 8, "type_pid": 3, "type_name": "日韩综艺"},
                ],
                "page": 1,
                "pagecount": 1,
                "total": len(entries),
                "list": entries,
            }).encode()
        elif request.path in ("/poster/0", "/poster/1", "/poster/2", "/poster/3"):
            content_type = "image/png"
            content = POSTERS[int(request.path.rsplit("/", 1)[1])]
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *_):
        pass


def run_script(binary: Path, app_dir: Path, save_dir: Path, script: str) -> None:
    env = os.environ.copy()
    env["RAYUI_WINDOW"] = f"{WIDTH}x{HEIGHT}"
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
        f"-screen 0 {WIDTH}x{HEIGHT}x24 -noreset",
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
        if img.size != (WIDTH, HEIGHT):
            raise RuntimeError(f"Unexpected capture size {img.size}: {path}")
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

    with (
        tempfile.TemporaryDirectory(prefix="palmreel-store-shots-") as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), CatalogFixture) as fixture,
    ):
        Thread(target=fixture.serve_forever, daemon=True).start()
        save_dir = Path(tmp) / "save"
        save_dir.mkdir(parents=True, exist_ok=True)
        library = {"custom_sources": [{
            "key": "demo",
            "name": "演示片库",
            "url": f"http://127.0.0.1:{fixture.server_port}/vod",
        }]}
        (save_dir / "library.json").write_text(json.dumps(library), encoding="utf-8")
        shots = {
            "discover": SHOTS_DIR / "01-discover.png",
            "detail": SHOTS_DIR / "02-detail.png",
            "settings": SHOTS_DIR / "05-settings.png",
        }
        script = ",".join(
            [
                "wait:100",
                "up",
                "left",
                "right",
                "right",
                "right",
                "a",
                "wait:80",
                f"shot:{shots['discover']}",
                "down",
                "down",
                "wait:15",
                "a",
                "wait:60",
                f"shot:{shots['detail']}",
                "b",
                "wait:20",
                "l",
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
