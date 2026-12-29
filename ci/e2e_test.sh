#!/bin/bash
# End-to-end test of the whole stack (ci/e2e.yml, job e2e): the pushed image,
# the real installer and the real agent on fake Pis (ci/e2e_pi.sh), the kiosk
# page in Chromium (ci/e2e_kiosk.mjs), and agent.update to a rebuilt binary.
#
#   ci/e2e_test.sh <image>
#
# Needs a Docker daemon (the job's dind) and the repository checkout for the
# helper scripts. Containers, the network and the volumes go away at the
# end; the job's after_script removes whatever survives a failure.
set -Eeuo pipefail

IMAGE=${1:?usage: ci/e2e_test.sh <image>}
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/.." && pwd)
NET=e2e-net
SERVER=e2e-server
DATA=e2e-data
PI=e2e-pi
PI_CONF=e2e-pi-conf
PI_WIFI=e2e-pi-wifi
BASE=http://frameit-e2e:5000
EXPECT=""
NEW=""
API=""
NEWDIR=""

section() { printf '\n── %s ──\n' "$*"; }
ok() { echo "  ok: $*"; }

cleanup() {
    [[ -z "$NEWDIR" ]] || rm -rf "$NEWDIR"
    docker rm -fv "$SERVER" "$PI" "$PI_CONF" "$PI_WIFI" e2e-rebuild e2e-browser >/dev/null 2>&1 || true
    docker network rm "$NET" >/dev/null 2>&1 || true
    docker volume rm "$DATA" e2e-cargo-home >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'dump; echo "e2e failed at line $LINENO" >&2' ERR

dump() {
    for c in "$SERVER" "$PI" "$PI_CONF" "$PI_WIFI"; do
        docker logs --tail 30 "$c" 2>&1 | sed "s|^|[$c] |" || true
    done
    docker exec "$PI" sh -c 'tail -n 30 /tmp/agent.log /tmp/e2e-calls 2>/dev/null' 2>&1 |
        sed 's|^|[pi] |' || true
}

wait_for() { # <what> <seconds> <command...>
    local what=$1 limit=$2 i
    shift 2
    for ((i = 0; i < limit * 2; i++)); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.5
    done
    echo "timed out after ${limit}s waiting for $what" >&2
    return 1
}

check() { # <phase> <frame>
    docker exec -i -e E2E_PHASE="$1" -e FRAME_ID="$2" -e E2E_API="$API" \
        -e EXPECT_VERSION="$EXPECT" -e NEW_VERSION="$NEW" \
        "$SERVER" python3 - <"$HERE/e2e_checks.py"
}

frame_of() { # <container>
    docker exec "$1" sh -c \
        'grep -oE "\"frame_id\": *[0-9]+" /var/lib/frameit-agent/state.json | grep -oE "[0-9]+$"'
}

pi_up() { # <container> <mode> <enrollment token> — a fake Pi with the
          # installer done; the agent starts here too, so a failed setup
          # still leaves logs behind. NO_PROXY: the Pi talks to the server by
          # its network alias; an egress proxy in front of the daemon must not
          # intercept that.
    docker run -d --name "$1" --network "$NET" \
        -e NO_PROXY=frameit-e2e,127.0.0.1,localhost -e no_proxy=frameit-e2e,127.0.0.1,localhost \
        debian:trixie sleep infinity >/dev/null
    docker cp "$HERE/e2e_pi.sh" "$1:/tmp/e2e_pi.sh"
    docker exec -e E2E_MODE="$2" -e SERVER_BASE="$BASE" -e FRAMEIT_TOKEN="$3" "$1" \
        bash /tmp/e2e_pi.sh
    docker exec -d "$1" sh -c \
        'runuser -u pi -- /opt/frameit-agent/frameit-agent run >>/tmp/agent.log 2>&1'
}

section "server and seed"
docker network create "$NET" >/dev/null
docker run -d --name "$SERVER" --network "$NET" --network-alias frameit-e2e \
    -v "$DATA:/frameit/config" -e FRAMEIT_DISABLE_WORKERS=true "$IMAGE" >/dev/null
wait_for "the server" 90 docker exec "$SERVER" /app/frameit-server healthcheck
EXPECT=$(docker exec "$SERVER" python3 -c 'print(open("/app/agent-bin/VERSION").read().strip())')
SETUP=$(docker exec -i "$SERVER" python3 - <"$HERE/e2e_setup.py")
# An enrollment token works once, so the seed makes one per fake Pi.
mapfile -t ENROLLS < <(grep -oE '[0-9a-f]{64}' <<<"$SETUP")
API=$(grep -oE '"api_token": *"[^"]*"' <<<"$SETUP" | cut -d'"' -f4)
[[ ${#ENROLLS[@]} -eq 3 && -n "$API" ]] || {
    echo "setup output unusable: $SETUP" >&2
    exit 1
}
ok "server up, admin and content seeded, agent version $EXPECT"

section "fake Pi: real installer, real agent"
pi_up "$PI" main "${ENROLLS[0]}"
FRAME=$(frame_of "$PI")
wait_for "the agent to connect" 60 check connected "$FRAME"
check connected "$FRAME"
check apt "$FRAME"
check display "$FRAME"

section "conffile and wifi Pis, in parallel"
pi_up "$PI_CONF" conf "${ENROLLS[1]}" &
CONF_PID=$!
pi_up "$PI_WIFI" wifi "${ENROLLS[2]}" &
WIFI_PID=$!
wait_for "the conffile Pi to enroll" 120 docker exec "$PI_CONF" test -s /var/lib/frameit-agent/state.json
FRAME_CONF=$(frame_of "$PI_CONF")
wait_for "the conffile agent to connect" 60 check connected "$FRAME_CONF"
wait_for "the wifi Pi to enroll" 120 docker exec "$PI_WIFI" test -s /var/lib/frameit-agent/state.json
FRAME_WIFI=$(frame_of "$PI_WIFI")
wait_for "the wifi agent to connect" 60 check connected "$FRAME_WIFI"
wait "$CONF_PID" "$WIFI_PID"

section "kiosk in Chromium"
KIOSK_URL=$(docker exec "$PI" cat /var/lib/frameit-agent/kiosk-url)
[[ -n "$KIOSK_URL" ]] || { echo "the agent wrote no kiosk url" >&2; exit 1; }
set -- -f "$HERE/kiosk-browser.Dockerfile" --build-arg SMOKE=e2e_kiosk.mjs
if [[ -n "${NPM_CONFIG_REGISTRY:-}" ]]; then
    set -- "$@" --build-arg "NPM_CONFIG_REGISTRY=$NPM_CONFIG_REGISTRY"
fi
sh "$HERE/cached_build.sh" kiosk-browser "$@" --tag e2e-browser "$HERE" >/dev/null
docker run --rm --network "container:$SERVER" \
    -e KIOSK_URL="$KIOSK_URL" -e API_TOKEN="$API" -e FRAME_ID="$FRAME" e2e-browser

section "apt.upgrade keeps the local conffile"
check apt-upgrade "$FRAME_CONF"
docker exec "$PI_CONF" sh -c '
    audit=$(dpkg --audit)
    [ -z "$audit" ] || { echo "dpkg --audit is not empty: $audit"; exit 1; }
    kept=$(cat /etc/frameit-conf-test.conf)
    [ "$kept" = "local = kept-by-pi" ] || { echo "the conffile was not kept: $kept"; exit 1; }
    dpkg-query -W frameit-conf-test
    dpkg-query -W frameit-conf-test | grep -qE "^frameit-conf-test[[:space:]]+2$"
'
ok "dpkg --audit empty, conffile kept, package at version 2"

section "wifi.connect times out under real sudo"
check wifi-timeout "$FRAME_WIFI"
HELPER_PID=$(docker exec "$PI_WIFI" cat /run/frameit-wifi-pid)
wait_for "the helper's root pid to be gone" 15 docker exec "$PI_WIFI" test ! -e "/proc/$HELPER_PID"
ok "root pid $HELPER_PID gone within the grace period"

section "agent.update to a rebuilt binary"
docker run -d --name e2e-rebuild -v e2e-cargo-home:/usr/local/cargo/registry -w /src \
    rust:1.101.0-slim-trixie sleep 3600 >/dev/null
if [[ -n "${CARGO_SPARSE_MIRROR:-}" ]]; then
    docker exec e2e-rebuild sh -c \
        'mkdir -p /usr/local/cargo && printf "[source.crates-io]\nreplace-with = \"mirror\"\n[source.mirror]\nregistry = \"%s\"\n" "$1" > /usr/local/cargo/config.toml' _ "$CARGO_SPARSE_MIRROR"
fi
# The shipped agent is a musl build (Dockerfile, CROSS_TARGETS), so the
# update is one too: a glibc binary rebuilt here can fail to start on the
# Pi with "No such file or directory" when its dynamic loader is missing.
# musl-tools gives cargo the x86_64-linux-musl linker and C compiler.
docker exec e2e-rebuild sh -c \
    'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends musl-tools >/dev/null && rm -rf /var/lib/apt/lists/*'
docker exec e2e-rebuild rustup target add x86_64-unknown-linux-musl
tar -czf - -C "$REPO" Cargo.toml Cargo.lock rust-toolchain.toml crates |
    docker exec -i e2e-rebuild tar -xzf - -C /src
# Stripped: the server publishes what it is handed over the releases API and
# refuses anything over 32 MiB; a debug agent with debug info is 100+.
docker exec -e FRAMEIT_AGENT_GIT_SHA=e2e-update -e CARGO_PROFILE_DEV_DEBUG=0 \
    -e CARGO_TERM_COLOR=never e2e-rebuild \
    sh -c 'cargo build --locked --target x86_64-unknown-linux-musl -p frameit-agent && strip /src/target/x86_64-unknown-linux-musl/debug/frameit-agent'
# Static, like the shipped agent: no dynamic loader string may survive the
# build (the Pi has no readelf to inspect the ELF directly).
if docker exec e2e-rebuild grep -a -q 'ld-linux\|ld-musl' /src/target/x86_64-unknown-linux-musl/debug/frameit-agent; then
    echo "the rebuilt agent is dynamically linked" >&2
    exit 1
fi
NEW=$(docker exec e2e-rebuild /src/target/x86_64-unknown-linux-musl/debug/frameit-agent version)
[[ "$NEW" == *+e2e-update ]] || { echo "the rebuilt agent prints $NEW" >&2; exit 1; }
NEWDIR=$(mktemp -d)
docker cp e2e-rebuild:/src/target/x86_64-unknown-linux-musl/debug/frameit-agent "$NEWDIR/frameit-agent-linux-amd64"
SIZE=$(stat -c%s "$NEWDIR/frameit-agent-linux-amd64")
((SIZE < 32 * 1024 * 1024)) || { echo "the rebuilt agent is $SIZE bytes, over the 32 MiB limit" >&2; exit 1; }
printf '%s\n' "$NEW" >"$NEWDIR/VERSION"
(cd "$NEWDIR" && sha256sum frameit-agent-linux-amd64 >SHA256SUMS)
docker cp "$NEWDIR/." "$SERVER:/app/agent-bin/"
docker restart "$SERVER" >/dev/null
wait_for "the server" 90 docker exec "$SERVER" /app/frameit-server healthcheck
# The restart drops the agent's connection and it reconnects on its own
# backoff; offering the update before it is back earns a 503 "agent offline".
wait_for "the agent to reconnect after the restart" 60 check connected "$FRAME"
# The wait below for the agent to exit is a false pass when the Pi has no
# pgrep: ! of a failed docker exec succeeds. Assert pgrep sees the running
# agent first, so a missing tool fails this test instead of passing it.
docker exec "$PI" pgrep -f 'frameit-agent run' >/dev/null
check agent-update "$FRAME"
wait_for "the agent to exit for its restart" 30 \
    sh -c "! docker exec '$PI' pgrep -f 'frameit-agent run' >/dev/null"
# The update renamed over the installed path: prove the replacement is
# there, executable, and runs on the Pi itself (a missing ELF interpreter
# fails here, not silently at relaunch). The reconnect and version checks
# below stay as the end-to-end proof.
docker exec "$PI" test -x /opt/frameit-agent/frameit-agent
[[ $(docker exec "$PI" /opt/frameit-agent/frameit-agent version) == "$NEW" ]] \
    || { echo "the installed agent does not print $NEW" >&2; exit 1; }
docker exec -d "$PI" sh -c \
    'runuser -u pi -- /opt/frameit-agent/frameit-agent run >>/tmp/agent.log 2>&1'
wait_for "the reconnected agent" 60 check updated "$FRAME"
check updated "$FRAME"
[[ $(docker exec "$PI" /opt/frameit-agent/frameit-agent version) == "$NEW" ]]
ok "the Pi runs $NEW"

echo
echo "e2e ok"
