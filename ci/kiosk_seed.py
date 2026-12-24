"""Seeds a v2 server for ci/kiosk_smoke.mjs: one poster, one cached trailer, one frame.

Run inside the v2 image (`python -c`), next to a server that was started with
FRAMEIT_DISABLE_WORKERS=true. Prints what the browser needs as one line of JSON:
the tokens are this throwaway server's.
"""

import hashlib
import hmac
import http.cookiejar
import json
import os
import sqlite3
import subprocess
import urllib.request

BASE = "http://127.0.0.1:5000"
CONFIG, VIDEOS = "/frameit/config", "/frameit/videos"
YOUTUBE_ID = "HOfdboHvshg"

opener = urllib.request.build_opener(
    urllib.request.ProxyHandler({}),
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
)
csrf = ""


def call(method, path, body, ctype="application/json"):
    data = body if isinstance(body, bytes) else json.dumps(body).encode()
    headers = {"Content-Type": ctype, "X-CSRF-Token": csrf}
    req = urllib.request.Request(BASE + path, data, headers, method=method)
    with opener.open(req, timeout=10) as resp:
        return json.load(resp)


def ffmpeg(*args):
    argv = [os.environ["FFMPEG_BIN"], "-hide_banner", "-loglevel", "error", "-y", *args]
    return subprocess.run(argv, stdout=subprocess.PIPE, check=True, timeout=60).stdout


password = os.urandom(16).hex()
call("POST", "/api/auth/setup", {"username": "ci", "password": password, "confirm": password})
with opener.open(BASE + "/api/auth/session", timeout=10) as r:
    csrf = json.load(r)["csrf"]
# The poster first, then the trailer, then the poster again.
call("PATCH", "/api/settings", {"pool_order": "sequential"})

png = ffmpeg("-f", "lavfi", "-i", "testsrc2=s=600x900", "-frames:v", "1", "-c:v", "png",
             "-f", "image2pipe", "-")
parts = [("title_above", "Coming soon"), ("title_below", "Only in cinemas")]
form = b"".join(
    f'--b\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in parts
)
form += b'--b\r\nContent-Disposition: form-data; name="file"; filename="p.png"\r\n'
form += b"Content-Type: image/png\r\n\r\n" + png + b"\r\n--b--\r\n"
call("POST", "/api/posters", form, "multipart/form-data; boundary=b")

# As a finished download leaves it. CI has no use for the real one: that would
# test YouTube (server:yt-dlp does).
call("POST", "/api/trailers", {"url_or_id": YOUTUBE_ID, "title": "Test trailer"})
ffmpeg("-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=4", "-c:v", "libx264", "-pix_fmt", "yuv420p",
       "-movflags", "+faststart", f"{VIDEOS}/{YOUTUBE_ID}.mp4")
db = sqlite3.connect(f"{CONFIG}/frameit-v2.db", timeout=10)
with db:
    db.execute("UPDATE trailer SET cache_status = 'ready', cached_filename = youtube_id || '.mp4'")
db.close()

enroll = call("POST", "/api/enrollment-tokens", {})["token"]
frame = call("POST", "/api/agents/enroll",
             {"token": enroll, "hostname": "ci", "arch": "amd64", "version": "ci"})["frame_id"]
# The agent would get the kiosk's address over its WebSocket. Same derivation.
with open(f"{CONFIG}/secret.key", encoding="utf-8") as f:
    key = f.read().strip()
print(json.dumps({
    "frame": frame,
    "frame_token": hmac.new(key.encode(), f"frame:{frame}".encode(), hashlib.sha256).hexdigest()[:32],
    "api_token": call("POST", "/api/api-tokens", {"name": "ci"})["token"],
}))
