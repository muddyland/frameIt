"""Smoke checks run inside the v2 image by ci/image-v2.yml (`python -c`).

Uses only the image's own Python: the hardened runtime has no shell or curl.
"""

import json
import os
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:5000"


def get(path):
    with urllib.request.urlopen(BASE + path, timeout=4) as resp:
        return resp.status, resp.headers.get("Content-Type", ""), resp.read().decode()


status, _, body = get("/api/healthz")
health = json.loads(body)
print("healthz:", health)
assert status == 200 and health["ok"] is True and health["api"] == 2, health
assert health["version"].endswith("+" + os.environ["SHA"]), health

for app in ("admin", "kiosk"):
    status, ctype, body = get(f"/{app}/")
    assert status == 200 and ctype.startswith("text/html"), (app, status, ctype)
    assert "/" + app + "/assets/" in body, f"/{app}/ is not the embedded Vite build"
    print(f"/{app}/: {status} {ctype}, {len(body)} bytes")

# The SPA history fallback, and a missing asset staying a 404.
status, _, body = get("/admin/frames/7")
assert status == 200 and "/admin/assets/" in body, status
try:
    get("/admin/assets/missing-0000.js")
    raise AssertionError("missing asset answered 200")
except urllib.error.HTTPError as e:
    assert e.code == 404, e.code
print("smoke ok")
