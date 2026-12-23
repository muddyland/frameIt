"""Smoke checks run inside the v2 image by ci/image-v2.yml (`python -c`).

Uses only the image's own Python: the hardened runtime has no shell or curl.
"""

import hashlib
import json
import os
import re
import subprocess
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

# The bundled amd64 agent (the image is amd64, so it runs here without qemu)
# prints exactly the VERSION the server publishes: Dockerfile.v2 writes that
# file from the same crate version and agent sha the binary is built with.
AGENT_DIR = "/app/agent-bin"
with open(f"{AGENT_DIR}/VERSION", encoding="utf-8") as f:
    expected = f.read().strip()
agent = f"{AGENT_DIR}/frameit-agent-linux-amd64"
out = subprocess.run([agent, "version"], capture_output=True, text=True, check=True, timeout=10)
assert out.stdout.strip() == expected, (out.stdout, expected)
print("agent version:", out.stdout.strip(), "== VERSION")
# The real agent, not a stub: `run` without a state file refuses with the
# enroll hint and exits 1, before any network access.
run = subprocess.run(
    [agent, "run", "--config-dir", "/tmp/fa-etc", "--state-dir", "/tmp/fa-state"],
    capture_output=True, text=True, timeout=10, check=False,
)
assert run.returncode == 1 and "not enrolled" in run.stderr, (run.returncode, run.stderr)
print("agent run without state: exit 1, not enrolled")

# The server offers those same files: it leaves out a build whose checksum or
# version it doesn't accept, so all three being there covers what the image
# build wrote, and the download is the bundled file.
status, _, body = get("/api/agents/releases/manifest")
manifest = json.loads(body)
assert status == 200 and manifest["version"] == expected, manifest
assert sorted(manifest["files"]) == ["linux/amd64", "linux/arm", "linux/arm64"], manifest
for platform, entry in manifest["files"].items():
    with urllib.request.urlopen(BASE + entry["url"], timeout=10) as resp:
        data = resp.read()
    assert len(data) == entry["size"], (platform, len(data), entry)
    assert hashlib.sha256(data).hexdigest() == entry["sha256"], platform
print("agent manifest:", manifest["version"], sorted(manifest["files"]))

# Security headers (#18) on the real build: the embedded index must work under
# the CSP, so the policy must not need 'unsafe-inline', and only the kiosk may
# load YouTube.
with urllib.request.urlopen(BASE + "/admin/", timeout=4) as resp:
    h = resp.headers
    csp = h.get("Content-Security-Policy", "")
    assert h.get("X-Content-Type-Options") == "nosniff", dict(h)
    assert h.get("X-Frame-Options") == "SAMEORIGIN", dict(h)
    assert h.get("Referrer-Policy") == "same-origin", dict(h)
    assert "frame-ancestors 'self'" in csp and "unsafe-inline" not in csp, csp
    assert "youtube" not in csp, csp
    html = resp.read().decode()
inline = [t for t in re.findall(r"<script\b[^>]*>", html, re.I) if "src=" not in t]
assert not inline, f"inline script in admin/index.html: {inline}"
with urllib.request.urlopen(BASE + "/kiosk/", timeout=4) as resp:
    assert "https://www.youtube.com" in resp.headers.get("Content-Security-Policy", "")
print("/admin/ CSP:", csp)

# First run: no admin yet, and the API answers JSON.
status, ctype, body = get("/api/auth/session")
session = json.loads(body)
assert status == 200 and session["setup_required"] is True, session

# The trailer tools, as the server starts them: this uid, and an environment of
# only PATH, HOME, PYTHONPATH and PYTHONNOUSERSITE. ffmpeg and its libraries are
# copied across from another image, so a missing one shows here.
assert os.getuid() == 10001, os.getuid()
ENV = {k: os.environ[k] for k in ("PATH", "HOME", "PYTHONPATH")} | {"PYTHONNOUSERSITE": "1"}
YTDLP, DENO, FFMPEG = (os.environ[k] for k in ("YTDLP_BIN", "DENO_BIN", "FFMPEG_BIN"))


def tool(*argv, code=0, **kwargs):
    done = subprocess.run(
        argv, env=ENV, capture_output=True, text=True, timeout=60, check=False, **kwargs
    )
    assert done.returncode == code, (argv, done.returncode, done.stderr[-2000:])
    return done.stdout + done.stderr


print("yt-dlp", tool(YTDLP, "--version").strip())
print(tool(DENO, "--version").splitlines()[0])
print(tool(FFMPEG, "-hide_banner", "-version").splitlines()[0])
print(tool(os.path.join(os.path.dirname(FFMPEG), "ffprobe"), "-version").splitlines()[0])
# deno really runs JavaScript on a read-only root without capabilities;
# --version alone doesn't start V8.
out = tool(DENO, "run", "--no-prompt", "--no-remote", "-", input="console.log(6 * 7)")
assert out.strip() == "42", out
# And yt-dlp finds all of it: the solver scripts, deno where it is told to look,
# and ffmpeg on the PATH. Without a URL it prints that and exits 2.
debug = tool(
    YTDLP, "-v", "--no-config", "--no-plugin-dirs", "--js-runtimes", f"deno:{DENO}", code=2
)
for want in (r"yt_dlp_ejs-\d", r"JS runtimes: deno-\d", r"exe versions: .*ffmpeg \d.*ffprobe \d"):
    line = re.search(rf"^.*{want}.*$", debug, re.M)
    assert line, (want, debug[:3000])
    print(line.group(0))
print("smoke ok")
