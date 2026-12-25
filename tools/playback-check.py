import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

from PIL import Image


def episode_cache(run, configure, media, sample):
    requested = []

    class Catalog(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path.startswith("/catalog"):
                episodes = "#".join(
                    f"第{index}集${base}/{index}.mp4" for index in range(1, 5)
                )
                data = json.dumps({
                    "class": [{"type_id": 1, "type_name": "Series"}],
                    "page": 1, "pagecount": 1, "total": 1,
                    "list": [{"vod_id": "42", "vod_name": "Studio", "vod_play_url": episodes}],
                }).encode()
                mime = "application/json"
            elif self.path.endswith(".mp4"):
                requested.append(self.path)
                data = sample.read_bytes()
                mime = "video/mp4"
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(("127.0.0.1", 0), Catalog) as server:
        base = f"http://127.0.0.1:{server.server_port}"
        configure({
            "custom_sources": [{"key": "qa", "name": "QA", "url": f"{base}/catalog"}],
            "local_root": str(media),
        })
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            run("cache-selected", "wait:60,a,y,a,right,right,a,start,wait:120")
            run("cache-reopened", "wait:60,a,y,start,wait:30")
            assert requested == ["/1.mp4", "/3.mp4"], requested
        finally:
            server.shutdown()
            thread.join(timeout=3)
    files = sorted((media / "CineBox").rglob("*.mp4"))
    assert [path.name for path in files] == ["Studio EP001.mp4", "Studio EP003.mp4"]
    assert all(path.read_bytes() == sample.read_bytes() for path in files)
    log = run("cache-offline", "l,l,down,a,wait:120,down,a,x,wait:90")
    assert "open host=local-media" in log and "first-frame-ms=" in log


def exercise(binary, sample, output, save, media):
    library = save / "library.json"
    clip = media / "Studio.S01E02.mp4"
    shutil.copyfile(sample, clip)
    clip.with_suffix(".srt").write_text(
        "1\n00:00:00,000 --> 00:00:48,000\n影盒 · CineBox\n", encoding="utf-8"
    )
    clip.with_suffix(".nfo").write_text(
        "<episodedetails><showtitle>Studio</showtitle><season>1</season>"
        "<episode>2</episode><plot>Local only</plot></episodedetails>",
        encoding="utf-8",
    )
    second = media / "Studio.S01E04.mp4"
    shutil.copyfile(clip, second)
    with second.open("ab") as data:
        data.write(bytes(16))

    def run(name, script, language="zh-CN", swapped=False):
        shot = output / f"{name}.png"
        env = dict(os.environ)
        env.update(
            GIZLET_SAVE_DIR=str(save),
            CINEBOX_VIDEO_ROOTS=str(media),
            GIZLET_LANG=language,
            GIZLET_SWAP_AB=str(int(swapped)),
            RAYUI_WINDOW="640x480",
            RAYUI_SCRIPT=f"{script},shot:{shot},quit",
            LIBRETV_TRACE="1",
            LIBRETV_TEST_AUDIO="1",
            LIBGL_ALWAYS_SOFTWARE="1",
        )
        result = subprocess.run(
            [binary], env=env, capture_output=True, timeout=60, text=True
        )
        log = result.stderr
        (output / f"{name}.log").write_text(log, encoding="utf-8")
        assert result.returncode == 0, log
        assert "panicked" not in log and "playback-error" not in log, log
        assert str(media) not in log and "Studio.S01E02" not in log
        with Image.open(shot) as screen:
            assert screen.size == (640, 480) and len(screen.getcolors(1000000)) > 50
        print(name, "OK", flush=True)
        return log

    def state():
        return json.loads(library.read_text())

    def configure(value):
        library.write_text(json.dumps(value), encoding="utf-8")

    for size in ["Compact", "Standard", "Large", "ExtraLarge"]:
        for language in ["zh-CN", "en"]:
            configure({"display": {"scale": size}, "local_root": str(media)})
            run(f"settings-{language}-{size}", "l", language, language == "en")
    run("preview-cancel", "l,a,left,b")
    assert state()["display"]["scale"] == "ExtraLarge"
    run("preview-commit", "l,a,left,a")
    assert state()["display"]["scale"] == "Large"
    run("preview-restart", "l")
    assert state()["display"]["scale"] == "Large"
    configure({
        "local_root": str(media),
        "quality": "Original",
        "network_videos": [
            {"name": "Studio", "url": "https://example.test/one.m3u8?sig=a%2Bb", "position_ms": 2500},
            {"name": "Other", "url": "https://example.test/two.m3u8"},
        ],
    })
    run("cloud-original", "l,down,down,down,down,down,left")
    assert state()["cloud_quality"] == "Original"
    network = "l,l,l,a"
    run("network-favorite", network + ",right,a")
    assert state()["network_videos"][0]["starred"]
    remove = network + ",right,right,right,a"
    run("network-delete-cancel", remove + ",b", "en", True)
    assert state()["network_videos"][0]["position_ms"] == 2500
    run("network-delete-confirm", remove + ",down,a")
    assert [item["name"] for item in state()["network_videos"]] == ["Other"]
    assert state()["cloud_quality"] == "Original"
    configure({"local_root": str(media), "display": {"scale": "Large"}})
    enter = "l,l,a,wait:90"
    run("library", enter)
    index = json.loads((save / "local-index.json").read_text())
    assert [entry["episode"] for entry in index] == [2, 4], index
    assert index[0]["plot"] == "Local only"
    assert all(entry["duration"] > 9000 and Path(entry["cover"]).exists() for entry in index)
    play = enter + ",down,a,a,a,wait:60"
    log = run("seek", play + ",right,wait:45,a")
    assert "seek-position-ms=" in log
    position = state()["local_progress"][index[0]["id"]]
    assert position > 7000
    log = run("resume-pip", play + ",y,l,l,down,a,start,x,a")
    assert log.count("first-frame-ms=") == 1
    assert f"resume_ms={position}" in log
    log = run("listen", play + ",y,l,l,a,b,b,wait:90")
    assert log.count("first-frame-ms=") == 1
    saved = state()["local_progress"]
    private = "l,down,down,down,down,a," + play[2:]
    log = run("private", private + ",right,wait:35,a")
    assert state()["local_progress"] == saved
    assert "open host=" not in log
    watch = state()
    watch["local_progress"] = {}
    configure(watch)
    log = run("tracks", play + ",y,l,right,down,down,right,wait:30", "en", True)
    assert "first-frame-ms=" in log
    second.rename(media / "Studio.S01E08.mp4")
    run("moved", enter)
    moved = json.loads((save / "local-index.json").read_text())
    assert moved[1]["id"] == index[1]["id"] and moved[1]["episode"] == 8
    (media / "Studio.S01E08.mp4").unlink()
    run("removed", enter)
    assert len(json.loads((save / "local-index.json").read_text())) == 1
    episode_cache(run, configure, media, sample)
    media.rename(media.with_name("unmounted"))
    run("unmounted", enter)
    assert state()["local_root"] == str(media)
    print("desktop playback regression passed", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("sample", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="cinebox-check-") as folder:
        save, videos = Path(folder) / "save", Path(folder) / "videos"
        save.mkdir()
        videos.mkdir()
        exercise(args.binary.resolve(), args.sample, args.output.resolve(), save, videos)


if __name__ == "__main__":
    main()
