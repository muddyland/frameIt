"""Downloads one real trailer through the server, inside the v2 image.

Run by the scheduled job server:yt-dlp in ci/image-v2.yml (`python -c`), with
the trailer's YouTube id in TRAILER_ID. It goes the way the admin UI goes: add
the trailer, wait for the cache, play it.
"""

import http.cookiejar
import importlib.metadata
import json
import os
import re
import subprocess
import time
import urllib.request

BASE = "http://127.0.0.1:5000"
TRAILER_ID = os.environ["TRAILER_ID"]
WAIT_SECONDS = int(os.environ.get("WAIT_SECONDS", "600"))

print("yt-dlp", importlib.metadata.version("yt-dlp"))
# With another major.minor than it was released with, yt-dlp ignores the solver
# scripts, and what breaks then is the formats it offers, not the exit code.
wanted = {
    m.group(1)
    for r in importlib.metadata.requires("yt-dlp") or []
    if (m := re.match(r"yt-dlp-ejs==([\d.]+)", r))
}
have = importlib.metadata.version("yt-dlp-ejs")
print("yt-dlp-ejs", have, "- yt-dlp wants", ", ".join(sorted(wanted)) or "?")
assert have in wanted, "move the yt-dlp-ejs pin in ci/ytdlp-requirements.txt"

opener = urllib.request.build_opener(
    urllib.request.ProxyHandler({}),
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
)
csrf = ""


def call(method, path, body=None):
    req = urllib.request.Request(BASE + path, method=method)
    if body is not None:
        req.data = json.dumps(body).encode()
        req.add_header("Content-Type", "application/json")
        req.add_header("X-CSRF-Token", csrf)
    with opener.open(req, timeout=10) as resp:
        return json.load(resp)


password = os.urandom(16).hex()
call("POST", "/api/auth/setup", {"username": "ci", "password": password, "confirm": password})
csrf = call("GET", "/api/auth/session")["csrf"]
call("POST", "/api/trailers", {"url_or_id": TRAILER_ID, "title": "CI"})

deadline = time.monotonic() + WAIT_SECONDS
while True:
    trailer = call("GET", "/api/trailers")[0]
    if trailer["cache_status"] in ("ready", "error"):
        break
    assert time.monotonic() < deadline, trailer
    time.sleep(2)
assert trailer["cache_status"] == "ready", trailer["last_error"]

with opener.open(BASE + trailer["cached_url"], timeout=30) as resp:
    video = resp.read()
    assert resp.headers["Content-Type"] == "video/mp4", dict(resp.headers)
with open("/tmp/trailer.mp4", "wb") as f:
    f.write(video)
probe = subprocess.run(
    [
        os.path.join(os.path.dirname(os.environ["FFMPEG_BIN"]), "ffprobe"),
        *("-v", "error", "-of", "json", "-show_entries"),
        "format=duration:stream=codec_type,codec_name,height",
        "/tmp/trailer.mp4",
    ],
    capture_output=True, text=True, check=True, timeout=60,
)
info = json.loads(probe.stdout)
kinds = {s["codec_type"]: s for s in info["streams"]}
print(len(video), "bytes,", info["format"]["duration"], "s:", info["streams"])
assert {"video", "audio"} <= kinds.keys(), info
assert kinds["video"]["height"] <= 720, info
with opener.open(BASE + trailer["thumb_url"], timeout=10) as resp:
    assert resp.read(3) == b"\xff\xd8\xff", "the thumbnail is not a JPEG"
print("trailer ok")
