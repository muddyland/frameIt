"""The API-side checks of the end-to-end test (ci/e2e.yml, ci/e2e_test.sh).

Run inside the v2 image (`python -`) once per phase; ci/e2e_test.sh picks the
phase with $E2E_PHASE and passes the frame id, the API token and the versions
in the environment. Every phase exits non-zero on the first failed assertion,
so the job's trace says which check broke.

Phases:
  connected     the installed agent is connected, and system.info answers
  apt           apt.update streams the fake Pi's stub output, exit code 0
  display       display.set off and on, as xset reports them
  apt-upgrade   apt.upgrade on the conffile Pi exits 0 (the file checks run there)
  wifi-timeout  wifi.connect times out as a timeout, not a hang or a success
  agent-update  agent.update takes, and says it is restarting
  updated       after the restart the server reports the new agent version
"""

import json
import os
import sys
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:5000"
PHASE = os.environ["E2E_PHASE"]
FRAME = os.environ["FRAME_ID"]
EXPECT = os.environ.get("EXPECT_VERSION", "")
NEW = os.environ.get("NEW_VERSION", "")

ok_count = 0


def ok(what):
    global ok_count
    ok_count += 1
    print(f"  ok: {what}")


def call(method, path, body=None, bearer=True):
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json"}
    if bearer:
        headers["Authorization"] = f"Bearer {os.environ['E2E_API']}"
    req = urllib.request.Request(BASE + path, data, headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            return resp.status, resp.read().decode(), resp.headers
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(), e.headers


def agent_call(method, params=None, stream=False):
    """POST /api/frames/{id}/agent/{method}; returns (status, text)."""
    status, body, _ = call(method, f"/api/frames/{FRAME}/agent/{AGENT_METHOD}", params)
    return status, body


def frames():
    status, body, _ = call("GET", "/api/frames")
    assert status == 200, f"frames list: {status} {body}"
    rows = json.loads(body)
    rows = rows if isinstance(rows, list) else rows.get("frames", rows.get("items", []))
    for row in rows:
        if str(row["id"]) == FRAME:
            return row
    raise AssertionError(f"frame {FRAME} not in {body}")


def agent(row):
    a = row.get("agent")
    assert a, f"frame {FRAME} has no agent block: {row}"
    return a


AGENT_METHOD = os.environ.get("AGENT_METHOD", "")

if PHASE == "connected":
    row = frames()
    a = agent(row)
    assert a["connected"] is True, f"agent not connected: {a}"
    assert a["version"] == EXPECT, f"version {a['version']!r} != {EXPECT!r}"
    assert a["arch"] == "amd64", f"arch {a['arch']!r}"
    ok(f"connected as {FRAME}, agent {a['version']} on amd64")
    AGENT_METHOD = "system.info"
    status, body = agent_call("POST", {})
    assert status == 200, f"system.info: {status} {body}"
    result = json.loads(body)["result"]
    assert result["hostname"], "system.info: no hostname"
    assert result["version"] == EXPECT, f"system.info version {result['version']!r}"
    assert result["arch"] == "amd64", f"system.info arch {result['arch']!r}"
    assert result["os"], "system.info: no os"
    ok(f"system.info: {result['hostname']} {result['os']}")

elif PHASE == "apt":
    AGENT_METHOD = "apt.update"
    status, body = agent_call("POST", {})
    assert status == 200, f"apt.update: {status} {body}"
    assert "E2E-APT-STUB" in body, f"the stub's output is not in the stream:\n{body}"
    assert "[frameit] exit code 0" in body, f"apt.update did not exit 0:\n{body}"
    ok("apt.update streamed the stub and exited 0")

elif PHASE == "display":
    for want in (False, True):
        AGENT_METHOD = "display.set"
        status, body = agent_call("POST", {"on": want})
        assert status == 200, f"display.set {want}: {status} {body}"
        got = json.loads(body)["result"]["on"]
        assert got is want, f"display.set {want} reported {got}"
        ok(f"display.set {want} reports {got}")

elif PHASE == "apt-upgrade":
    AGENT_METHOD = "apt.upgrade"
    status, body = agent_call("POST", {})
    assert status == 200, f"apt.upgrade: {status} {body}"
    assert "[frameit] exit code 0" in body, f"apt.upgrade did not exit 0:\n{body}"
    ok("apt.upgrade exited 0 (the conffile checks run in the Pi)")

elif PHASE == "wifi-timeout":
    AGENT_METHOD = "wifi.connect"
    status, body = agent_call("POST", {"ssid": "E2E Net", "psk": "e2e-pass"})
    assert status == 502, f"wifi.connect: {status} {body}"
    code = json.loads(body).get("code")
    assert code == "timeout", f"wifi.connect: code {code!r} in {body}"
    ok("wifi.connect answered timeout after the agent's 45 s")

elif PHASE == "agent-update":
    AGENT_METHOD = "agent.update"
    status, body = agent_call("POST", {})
    assert status == 200, f"agent.update: {status} {body}"
    message = json.loads(body)["result"]["message"]
    assert NEW in message, f"agent.update said {message!r}, expected {NEW!r}"
    ok(f"agent.update: {message}")

elif PHASE == "updated":
    row = frames()
    a = agent(row)
    assert a["connected"] is True, f"agent not reconnected: {a}"
    assert a["version"] == NEW, f"version {a['version']!r} != {NEW!r}"
    assert a["update_available"] is False, f"update still offered: {a}"
    ok(f"reconnected as {NEW}, no update offered")

else:
    sys.exit(f"unknown phase {PHASE!r}")

print(f"phase {PHASE}: {ok_count} checks ok")