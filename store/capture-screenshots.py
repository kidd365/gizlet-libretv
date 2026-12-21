#!/usr/bin/env python3
"""Capture zh-CN screenshots of CineBox for the Gizlet Store."""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
import tomllib
from urllib.parse import parse_qs, urlsplit

from PIL import Image

STORE = Path(__file__).resolve().parent
APP = STORE.parent
SHOTS_DIR = STORE / "screenshots"
WIDTH, HEIGHT = 1280, 960


CATALOG = (
    ("灯塔来信", "连续剧", "全 16 集", 16),
    ("雨夜电台", "电影", "高清", 1),
    ("驶向夏天", "动漫", "全 12 集", 12),
    ("行星边界", "电影", "蓝光", 1),
    ("山河过客", "连续剧", "全 24 集", 24),
    ("小狐奇遇", "动漫", "全 8 集", 8),
    ("深海回声", "连续剧", "全 6 集", 6),
    ("公路尽头", "电影", "高清", 1),
)
CATEGORIES = ("电影", "连续剧", "动漫")
SOURCE = "光影片库"
VIDEO_FOLDER = Path("media/TF2/Videos/Series")


def seed_library(save_dir: Path, base: str) -> None:
    def film(index):
        title, _, remarks, _ = CATALOG[index]
        return {
            "sourceKey": "demo", "sourceName": SOURCE, "vodId": str(index + 1),
            "name": title, "pic": f"{base}/poster/{index}", "year": "2026", "remarks": remarks,
        }

    source_url = f"{base}/vod"
    videos = save_dir / VIDEO_FOLDER
    videos.mkdir(parents=True, exist_ok=True)
    library = {
        "custom_sources": [{"key": "demo", "name": SOURCE, "url": source_url}],
        "episode_cache_root": str(videos),
        "history": [
            {"server": "custom-sources", "film": film(index), "episode": episode,
             "position_ms": elapsed * 60000, "duration_ms": duration * 60000}
            for index, episode, elapsed, duration in ((2, 4, 18, 24), (0, 2, 23, 46), (6, 1, 13, 45), (3, 0, 89, 113))
        ],
    }
    favorites = [
        {"source": {"Direct": source_url}, "film": film(index), "episode": None}
        for index in (0, 3, 2, 6, 5)
    ]
    (save_dir / "library.json").write_text(json.dumps(library), encoding="utf-8")
    (save_dir / "favorites.json").write_text(json.dumps(favorites), encoding="utf-8")


class CatalogFixture(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        request = urlsplit(self.path)
        if request.path == "/vod":
            requested = parse_qs(request.query).get("ids", [None])[0]
            base = f"http://127.0.0.1:{self.server.server_port}"
            entries = [
                {
                    "vod_id": index + 1,
                    "vod_name": title,
                    "vod_year": 2026,
                    "vod_pic": f"{base}/poster/{index}",
                    "type_id": CATEGORIES.index(category) + 1,
                    "type_name": category,
                    "vod_remarks": remarks,
                    "vod_content": "一封迟到十年的来信，带着守塔人的女儿回到孤岛。每当雾笛响起，灯塔里就会传出一段陌生的电台广播。" if index == 0 else "",
                    "vod_play_url": "#".join(
                        f"第{number:02d}集${base}/{index}/{number}.mp4"
                        for number in range(1, count + 1)
                    ),
                }
                for index, (title, category, remarks, count) in enumerate(CATALOG)
                if requested is None or requested == str(index + 1)
            ]
            content_type = "application/json"
            content = json.dumps({
                "class": [
                    {"type_id": index + 1, "type_name": name}
                    for index, name in enumerate(CATEGORIES)
                ],
                "page": 1,
                "pagecount": 1,
                "total": len(entries),
                "list": entries,
            }).encode()
        elif request.path in {f"/poster/{index}" for index in range(len(CATALOG))}:
            content_type = "image/jpeg"
            index = int(request.path.rsplit("/", 1)[1])
            content = (STORE / "demo" / f"{index}.jpg").read_bytes()
        elif request.path.startswith("/0/") and request.path.endswith(".mp4"):
            content_type = "video/mp4"
            content = (STORE / "demo" / "lighthouse.mp4").read_bytes()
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
    env["CINEBOX_VIDEO_ROOTS"] = str(save_dir / VIDEO_FOLDER)
    env["LIBRETV_TEST_AUDIO"] = "1"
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
        img.verify()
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
        tempfile.TemporaryDirectory(prefix="cinebox-store-shots-") as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), CatalogFixture) as fixture,
    ):
        Thread(target=fixture.serve_forever, daemon=True).start()
        save_dir = Path(tmp) / "save"
        seed_library(save_dir, f"http://127.0.0.1:{fixture.server_port}")
        shots = {
            "discover": SHOTS_DIR / "01-discover.png",
            "detail": SHOTS_DIR / "02-detail.png",
            "favorites": SHOTS_DIR / "03-favorites.png",
            "recent": SHOTS_DIR / "04-recent.png",
            "settings": SHOTS_DIR / "05-settings.png",
            "rail": SHOTS_DIR / "06-navigation.png",
            "cache": SHOTS_DIR / "07-cache.png",
            "playback": SHOTS_DIR / "08-playback.png",
        }
        listing = tomllib.loads((APP / "gizlet.toml").read_text(encoding="utf-8"))
        if {APP / name for name in listing["screenshots"]} != set(shots.values()):
            raise RuntimeError("CineBox screenshot names differ from gizlet.toml")
        script = ",".join(
            [
                "wait:140",
                f"shot:{shots['discover']}",
                "a",
                "wait:60",
                f"shot:{shots['detail']}",
                "y",
                "wait:20",
                "a",
                "right",
                "right",
                "a",
                "wait:20",
                f"shot:{shots['cache']}",
                "b",
                "wait:20",
                "b",
                "wait:20",
                "r",
                "wait:40",
                f"shot:{shots['favorites']}",
                "l",
                "wait:30",
                "l",
                "wait:30",
                f"shot:{shots['settings']}",
                "l",
                "l",
                "wait:30",
                f"shot:{shots['recent']}",
                "r",
                "r",
                "r",
                "wait:35",
                "left",
                "up",
                "up",
                "up",
                "a",
                "wait:35",
                f"shot:{shots['rail']}",
                "quit",
            ]
        )
        run_script(binary, app_dir, save_dir, script)
        playback_save = Path(tmp) / "playback"
        seed_library(playback_save, f"http://127.0.0.1:{fixture.server_port}")
        run_script(
            binary,
            app_dir,
            playback_save,
            f"wait:110,a,wait:45,down,a,wait:110,y,l,l,wait:35,shot:{shots['playback']},quit",
        )
        for path in shots.values():
            verify_shot(path)


if __name__ == "__main__":
    main()
