import argparse
from collections import Counter
from contextlib import contextmanager
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
from threading import Thread
from time import monotonic, sleep
from urllib.parse import parse_qs, quote, urlsplit

from PIL import Image, ImageDraw, ImageGrab


PASSWORD = "fixture-demo"
COOKIE = "ltv_session=verified.012"
MEDIA_ORIGIN = "https://example.test"
SOURCE = {"key": "test", "name": "Local fixture", "url": f"{MEDIA_ORIGIN}/catalogue"}
SEGMENT = r"segment[0-9]+\.(?:ts|m4s)"
SAMPLE = rf"vod\.m3u8|init\.mp4|{SEGMENT}"
CONTENT_TYPES = {
    ".m3u8": "application/vnd.apple.mpegurl",
    ".ts": "video/mp2t",
    ".mp4": "video/mp4",
    ".m4s": "video/mp4",
}
FRAME_SUMMARY = re.compile(
    r"uploaded-frames=(\d+) missing-pts-frames=(\d+) pts-discontinuities=(\d+)"
)


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        target = urlsplit(self.path)
        parsed = parse_qs(target.query)
        if target.path == "/api/status":
            self.server.calls["status"] += 1
            self.reply_json(
                passwordRequired=True,
                verified=self.authorized,
                defaultSources=[SOURCE],
                version="2.24.1-fixture",
            )
        elif match := re.fullmatch(rf"/sample/({SAMPLE})", target.path):
            self.reply_sample(match[1])
        elif target.path == "/poster.jpg":
            if self.headers.get("Cookie"):
                raise AssertionError("Poster request carried a session cookie")
            self.server.calls["poster"] += 1
            self.reply(self.server.poster, "image/jpeg")
        elif target.path == "/api/detail" and self.require_session():
            assert parsed["id"] == ["42"]
            assert json.loads(parsed["source"][0]) == SOURCE
            self.server.calls["detail"] += 1
            self.reply_json(
                episodes=[f"{MEDIA_ORIGIN}/master.m3u8", f"{MEDIA_ORIGIN}/vod.m3u8"],
                videoInfo={"desc": "A generated test pattern with a 440 Hz audio track."},
            )
        elif target.path == "/api/proxy" and self.require_session():
            path = urlsplit(parsed["url"][0]).path.lstrip("/")
            if not re.fullmatch(rf"master\.m3u8|{SAMPLE}", path):
                self.send_error(404)
                return
            self.server.calls[path] += 1
            if self.server.interrupt_video:
                self.send_error(502)
                return
            if path == "master.m3u8":
                manifest = (
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x480\n"
                    "vod.m3u8\n"
                )
            elif path == "vod.m3u8":
                manifest = (self.server.samples / path).read_text()
            else:
                self.reply_sample(path)
                return
            def proxy_url(name):
                return f"/api/proxy?url={quote(MEDIA_ORIGIN + '/' + name, safe='')}"

            def proxy_line(line):
                if line.startswith("#EXT"):
                    return re.sub(r'URI="([^"]+)"', lambda match: f'URI="{proxy_url(match[1])}"', line)
                return proxy_url(line) if line and not line.startswith("#") else line

            translated = "\n".join(map(proxy_line, manifest.splitlines()))
            self.reply((translated + "\n").encode(), "application/vnd.apple.mpegurl")
        elif target.path not in ("/api/detail", "/api/proxy"):
            self.send_error(404)

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/api/auth":
            if payload.get("password") != PASSWORD:
                self.server.calls["rejected"] += 1
                self.send_error(401)
                return
            self.server.calls["login"] += 1
            self.server.accept_session = True
            self.reply(
                b'{"success":true}',
                "application/json",
                extra={"Set-Cookie": f"{COOKIE}; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax"},
            )
        elif self.path == "/api/search" and self.require_session():
            assert payload["filterAdult"] is True
            assert payload["sources"] == [SOURCE]
            self.server.calls["search"] += 1
            self.server.query = payload["wd"]
            self.reply_json(
                list=[
                    {
                        "vodId": "42",
                        "name": "480p test pattern",
                        "sourceKey": SOURCE["key"],
                        "sourceName": SOURCE["name"],
                        "year": "2026",
                        "remarks": "2 episodes",
                        "pic": f"http://127.0.0.1:{self.server.server_port}/poster.jpg",
                    }
                ]
                if payload["wd"].casefold() == "pattern"
                else [],
                failures=[],
            )
        elif self.path != "/api/search":
            self.send_error(404)

    @property
    def authorized(self):
        return self.server.accept_session and self.headers.get("Cookie") == COOKIE

    def require_session(self):
        if self.authorized:
            return True
        self.server.calls["unauthorized"] += 1
        self.send_error(401)
        return False

    def reply_json(self, **body):
        self.reply(json.dumps(body).encode(), "application/json")

    def reply_sample(self, name):
        sample = self.server.samples / name
        if sample.is_file():
            self.reply(sample.read_bytes(), CONTENT_TYPES[sample.suffix])
        else:
            self.send_error(404)

    def reply(self, body, content_type, extra=None):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for name, value in (extra or {}).items():
            self.send_header(name, value)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def log_message(self, *_):
        pass


def poster_jpeg():
    poster = Image.new("RGB", (60, 80), "#1b3341")
    paint = ImageDraw.Draw(poster)
    paint.polygon(((0, 40), (60, 10), (60, 35), (0, 65)), fill="#36b0c8")
    paint.rectangle((0, 66, 60, 80), fill="#f3d77a")
    buffer = io.BytesIO()
    poster.save(buffer, format="JPEG", quality=85)
    return buffer.getvalue()


def until(predicate, description, timeout=8):
    deadline = monotonic() + timeout
    while monotonic() < deadline:
        result = predicate()
        if result:
            return result
        sleep(0.07)
    raise AssertionError(f"Timed out waiting for {description}")


def xdotool(*arguments):
    return subprocess.run(["xdotool", *arguments], text=True, capture_output=True)


def key(*names):
    subprocess.run(["xdotool", "key", "--clearmodifiers", "--delay", "120", *names], check=True)
    sleep(0.18)


def type_text(value):
    subprocess.run(["xdotool", "type", "--clearmodifiers", "--delay", "35", value], check=True)
    sleep(0.18)


class Desktop:
    def __init__(self, binary, directory, output):
        self.binary = binary
        self.directory = directory
        self.output = output

    @contextmanager
    def start(self, stem, lang="en"):
        env = {
            **os.environ,
            "GIZLET_LANG": lang,
            "GIZLET_SAVE_DIR": str(self.directory),
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "LIBRETV_TEST_AUDIO": "1",
            "LIBRETV_TRACE": "1",
            "RAYUI_WINDOW": "640x480",
        }
        env.pop("GIZLET_APP_DIR", None)
        env.pop("RAYUI_SCRIPT", None)
        logfile = self.output / f"{stem}.log"
        with logfile.open("w") as log:
            process = subprocess.Popen([self.binary], stdout=log, stderr=log, env=env)
            try:
                def window():
                    ids = xdotool("search", "--onlyvisible", "--pid", str(process.pid), "--name", "^(CineBox|影盒)$")
                    return ids.stdout.strip().splitlines()[0] if ids.returncode == 0 and ids.stdout.strip() else None

                window_id = until(window, "CineBox window")
                subprocess.run(["xdotool", "windowmove", window_id, "0", "0"], check=True)
                subprocess.run(["xdotool", "windowfocus", window_id], check=True)
                sleep(0.3)
                yield process, logfile
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM)
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()

    def screen(self, name):
        shot = ImageGrab.grab(bbox=(0, 0, 640, 480))
        assert shot.getbbox() is not None, "Screenshot is blank"
        shot.save(self.output / f"{name}.png")
        return shot


def watch_progress(save):
    path = save / "library.json"
    if path.exists():
        history = json.loads(path.read_text())["history"]
        if history:
            return history[0]["position_ms"]
    return 0


def failed_playback(desktop, server, log):
    server.interrupt_video = True
    try:
        key("Return")
        until(lambda: server.calls["master.m3u8"] > 0, "proxy request")
        until(lambda: "playback-error=" in log.read_text(), "playback error", 25)
        desktop.screen("network-error-en")
    finally:
        server.interrupt_video = False
    key("Return")
    until(lambda: "first-frame-ms=" in log.read_text(), "playback after retry", 18)


def exercise(desktop, server):
    with desktop.start("first-run") as (process, log):
        desktop.screen("home-en")
        maps = Path(f"/proc/{process.pid}/maps").read_text()
        assert "libgstreamer" not in maps and "libgizlet_libretv_media" not in maps
        key("Return")
        type_text(f"http://127.0.0.1:{server.server_port}")
        key("Return")
        until(lambda: server.calls["status"] >= 1, "server status before the login prompt")
        sleep(0.7)
        desktop.screen("login-en")
        type_text("incorrect")
        key("Return")
        until(lambda: server.calls["rejected"] == 1, "a rejected password")
        sleep(0.6)
        desktop.screen("bad-password-en")
        type_text(PASSWORD)
        key("Return")
        until(lambda: (desktop.directory / "session.json").is_file(), "local sign-in saved")
        if os.name == "posix":
            assert (desktop.directory / "session.json").stat().st_mode & 0o777 == 0o600
        saved_bytes = (desktop.directory / "session.json").read_bytes()
        assert PASSWORD.encode() not in saved_bytes
        sleep(0.35)
        desktop.screen("settings-en")
        key("Down", "Return")
        until(
            lambda: json.loads((desktop.directory / "library.json").read_text())["proxy"],
            "LibreTV proxy enabled",
        )
        key("BackSpace")
        key("Return")
        type_text("pattern")
        key("Return")
        until(lambda: server.calls["poster"] > 0, "poster fetched in results")
        sleep(0.6)
        desktop.screen("results-en")
        key("Return")
        until(lambda: server.calls["detail"] > 0, "episode detail request")
        sleep(0.4)
        desktop.screen("details-en")
        failed_playback(desktop, server, log)
        assert server.calls["master.m3u8"] >= 1
        assert server.calls["vod.m3u8"] >= 1
        assert server.calls[server.first_segment] >= 1
        if server.first_segment.endswith(".m4s"):
            assert server.calls["init.mp4"] >= 1
        assert server.calls["unauthorized"] == 0
        sleep(0.6)
        desktop.screen("playback-en")
        key("Right")
        sleep(1.3)
        key("Return")
        position = until(
            lambda: current if (current := watch_progress(desktop.directory)) >= 8500 else None,
            "seek and pause saved after 8.5 s",
        )
        desktop.screen("paused-en")
        sleep(0.7)
        key("BackSpace", "BackSpace", "BackSpace")
        desktop.screen("history-en")
        assert watch_progress(desktop.directory) >= position - 200
        process.send_signal(signal.SIGTERM)
        assert process.wait(timeout=5) == 0
    assert server.calls["login"] == 1
    with desktop.start("resume") as (process, log):
        desktop.screen("reopened-en")
        key("Return")
        try:
            until(lambda: "first-frame-ms=" in log.read_text(), "resumed video", 18)
            until(lambda: "seek-position-ms=" in log.read_text(), "resume seek", 8)
        except AssertionError:
            desktop.screen("resume-failure")
            raise
        sleep(1.2)
        key("Return")
        desktop.screen("resumed-en")
        resumed = watch_progress(desktop.directory)
        assert 300 < resumed - position < 3500, (position, resumed, log.read_text())
        process.send_signal(signal.SIGTERM)
        assert process.wait(timeout=5) == 0
    assert server.calls["login"] == 1 and server.calls["detail"] >= 2
    print(f"Authenticated master, media playlist and segments. Paused at {position} ms, resumed to {resumed} ms.")
    library_file = desktop.directory / "library.json"
    library = json.loads(library_file.read_text())
    library["history"] = []
    library_file.write_text(json.dumps(library))
    server.accept_session = False
    with desktop.start("chinese", lang="zh-CN") as (process, _):
        desktop.screen("home-zh")
        expect = server.calls["search"] + 1
        key("Return")
        type_text("zhong")
        desktop.screen("pinyin-zh")
        key("Up", "Up", "Return")
        desktop.screen("pinyin-committed-zh")
        key("Return")
        until(
            lambda: not (desktop.directory / "session.json").exists(),
            "expired cookie removed from local storage",
        )
        sleep(0.3)
        desktop.screen("reauth-zh")
        type_text(PASSWORD)
        key("Return")
        until(lambda: server.calls["search"] == expect, "Chinese search query")
        assert server.query == "中", server.query
        assert server.calls["login"] == 2
        desktop.screen("empty-results-zh")
        assert process.poll() is None
    print("Chinese pinyin search submitted again after session expiry and sign-in.")


def sample_pss(process):
    rollup = Path(f"/proc/{process.pid}/smaps_rollup").read_text()
    return int(re.search(r"^Pss:\s+(\d+)", rollup, re.MULTILINE)[1])


def soak(desktop, server, seconds):
    url = f"http://127.0.0.1:{server.server_port}/sample/vod.m3u8"
    with desktop.start("soak") as (process, log):
        with (desktop.output / "soak-pss.csv").open("w", newline="") as output:
            csv_rows = csv.writer(output)
            csv_rows.writerow(("phase", "elapsed_s", "pss_kib"))
            start = monotonic()

            def read_pss(phase):
                value = sample_pss(process)
                csv_rows.writerow((phase, round(monotonic() - start, 2), value))
                output.flush()
                return value

            def open_video(previous):
                if previous == 0:
                    key("Right", "Right")
                key("Return")
                type_text(url)
                key("Return")
                try:
                    until(
                        lambda: log.read_text().count("first-frame-ms=") > previous,
                        "direct HLS first frame",
                        20,
                    )
                except AssertionError:
                    desktop.screen("soak-start-failure")
                    raise

            def close_video(previous):
                key("BackSpace")

                def summary():
                    matches = FRAME_SUMMARY.findall(log.read_text())
                    return matches[-1] if len(matches) > previous else None

                result = until(summary, "player closed with frame counts")
                return tuple(map(int, result))

            read_pss("initial-home")
            for cycle in range(10):
                open_video(cycle)
                read_pss("cycle-playback")
                close_video(cycle)
                sleep(0.6)
                read_pss("cycle-home")

            open_video(10)
            print(f"Started {seconds} seconds of continuous HLS playback.", flush=True)
            started = monotonic()
            peak = 0
            while (remaining := seconds - (monotonic() - started)) > 0:
                assert "playback-error=" not in log.read_text()
                peak = max(peak, read_pss("soak-playback"))
                sleep(min(5, remaining))
            uploaded, missing, discontinuities = close_video(10)
            sleep(0.8)
            home = read_pss("post-soak-home")
            expected_frames = int(seconds * 30)
            assert uploaded >= expected_frames * 0.99, (uploaded, expected_frames)
            loss = missing / (uploaded + missing)
            assert loss <= 0.01, (uploaded, missing)
            results = {
                "duration_s": seconds,
                "uploaded_frames": uploaded,
                "missing_pts_frames": missing,
                "pts_discontinuities": discontinuities,
                "peak_playback_pss_kib": peak,
                "post_playback_pss_kib": home,
            }
            (desktop.output / "soak-result.json").write_text(json.dumps(results, indent=2) + "\n")
            print(json.dumps(results), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("samples", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--soak-seconds", type=int, metavar="SECONDS")
    args = parser.parse_args()
    if args.soak_seconds is not None and args.soak_seconds < 1:
        parser.error("--soak-seconds must be positive")
    playlist = args.samples / "vod.m3u8"
    first_segment = next(
        (part for part in playlist.read_text().splitlines() if re.fullmatch(SEGMENT, part)),
        None,
    )
    if first_segment is None:
        parser.error(f"{playlist} must reference a TS or fMP4 segment")
    args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="libretv-desktop-check-") as save:
        with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            server.samples = args.samples
            server.first_segment = first_segment
            server.poster = poster_jpeg()
            server.calls = Counter()
            server.interrupt_video = False
            server.accept_session = False
            runner = Thread(target=server.serve_forever, daemon=True)
            runner.start()
            try:
                desktop = Desktop(args.binary.resolve(), Path(save), args.output)
                if args.soak_seconds is None:
                    exercise(desktop, server)
                else:
                    soak(desktop, server, args.soak_seconds)
            finally:
                server.shutdown()
                runner.join()


if __name__ == "__main__":
    main()
