"""Seeds the v2 server for the end-to-end test (ci/e2e.yml, ci/e2e_test.sh).

Run inside the v2 image (`python -`), next to a server started with
FRAMEIT_DISABLE_WORKERS=true: one admin, one poster, one cached trailer,
three enrollment tokens (an enrollment token works once, and the test brings
up three fake Pis) and one API token for the checks and the kiosk page. The
frames themselves come from the installers, not from here. Prints what the
test needs as one line of JSON.
"""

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
    argv = [os.environ.get("FFMPEG_BIN", "/usr/bin/ffmpeg"), "-hide_banner", "-loglevel", "error", "-y", *args]
    return subprocess.run(argv, stdout=subprocess.PIPE, check=True, timeout=60).stdout


password = os.urandom(16).hex()
call("POST", "/api/auth/setup", {"username": "ci", "password": password, "confirm": password})
with opener.open(BASE + "/api/auth/session", timeout=10) as r:
    csrf = json.load(r)["csrf"]
# The poster first, then the trailer, so `next` has something to bring.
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

# As a finished download leaves it: no real trailer is fetched (server:yt-dlp
# covers that), and the kiosk step needs something to play after `next`.
call("POST", "/api/trailers", {"url_or_id": YOUTUBE_ID, "title": "Test trailer"})
ffmpeg("-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=4", "-c:v", "libx264", "-pix_fmt", "yuv420p",
       "-movflags", "+faststart", f"{VIDEOS}/{YOUTUBE_ID}.mp4")
db = sqlite3.connect(f"{CONFIG}/frameit-v2.db", timeout=10)
with db:
    db.execute("UPDATE trailer SET cache_status = 'ready', cached_filename = youtube_id || '.mp4'")
db.close()

enrolls = [call("POST", "/api/enrollment-tokens", {})["token"] for _ in range(3)]
api = call("POST", "/api/api-tokens", {"name": "e2e"})["token"]
print(json.dumps({"enroll_tokens": enrolls, "api_token": api}))