#!/bin/bash
# Runs the real installer against the real server, in a throwaway Debian
# container (ci/installer.yml, job installer:test).
#
#   ci/installer_test.sh <dir with frameit-server and frameit-agent>
#
# Real: the server, the agent, sudo and visudo. Stubs that log how they were
# called: apt-get, systemctl, reboot, nmcli and the kiosk's X programs. sudo
# only runs the absolute paths in its rules, so the stubs replace
# /usr/bin/apt-get and friends. Never run this outside a container.

set -Eeuo pipefail
trap 'echo "line $LINENO: exit $?" >&2' ERR

if [[ ! -e /.dockerenv || "$EUID" -ne 0 ]]; then
    echo "run this as root in a throwaway container: it replaces /usr/bin/apt-get" >&2
    exit 1
fi

BIN=$(realpath "$1")
README=$(realpath "$(dirname "$0")/../crates/frameit-agent/README.md")
T=/srv/installer-test
SHIMS=$T/shims
LOG=$T/calls
OUT=$T/out
BASE=http://127.0.0.1:5000
SUDOERS=/etc/sudoers.d/frameit-agent
STATE=/var/lib/frameit-agent

# ── helpers ──────────────────────────────────────────────────────────────────

section() { printf '\n\033[1m── %s\033[0m\n' "$*"; }
ok() { echo "  ok: $*"; }
fail() {
    echo "FAILED: $*" >&2
    echo "── last installer output" >&2
    cat "$OUT" >&2 || true
    echo "── calls" >&2
    cat "$LOG" >&2 || true
    echo "── server log" >&2
    tail -n 20 "$T/server.log" >&2 || true
    exit 1
}
eq() {
    if [[ "$2" == "$3" ]]; then ok "$1"; else fail "$1"$'\n'"  expected: $3"$'\n'"  got:      $2"; fi
}
has() {
    if grep -qF -- "$2" "$3"; then ok "$1"; else fail "$1: no '$2' in $3"; fi
}
hasnt() {
    [[ -r "$3" ]] || fail "$1: no file $3"
    if grep -qF -- "$2" "$3"; then fail "$1: '$2' is in $3"; else ok "$1"; fi
}
absent() {
    if [[ -e "$1" || -L "$1" ]]; then fail "$1 exists"; else ok "$1 is absent"; fi
}
wait_for() {
    local what=$1 i
    shift
    for ((i = 0; i < 100; i++)); do
        "$@" &>/dev/null && return 0
        /bin/sleep 0.2
    done
    fail "timed out waiting for $what"
}

# api <method> <path> [json]: as the admin.
api() {
    curl -sS --fail-with-body -b "$T/jar" -c "$T/jar" -X "$1" -H "X-CSRF-Token: ${CSRF:-}" \
        ${3:+-H 'Content-Type: application/json' -d "$3"} "$BASE/api$2"
}
field() { grep -oE "\"$1\":\"[^\"]*\"" | head -n 1 | cut -d'"' -f4; }
new_token() { api POST /enrollment-tokens | field token; }

# install_as_root [VAR=value...] -- <installer args>. Sets RC.
install_as_root() {
    local vars=()
    while [[ "$1" != "--" ]]; do
        vars+=("$1")
        shift
    done
    shift
    : >"$LOG"
    RC=0
    env PATH="$SHIMS:$PATH" "${vars[@]}" bash "$T/install.sh" "$@" >"$OUT" 2>&1 </dev/null || RC=$?
}

# Everything the installer writes, with mode, owner and checksum. Without
# state.json, which is new on each enrollment.
snapshot() {
    # Not all of these exist all the time.
    { find /etc/frameit-agent* /etc/sudoers.d /opt/frameit-agent /var/lib/frameit-agent \
        /usr/local/bin/frameit* /usr/local/sbin/frameit* /etc/systemd/system/frameit* \
        -printf '%p %m %u:%g ' \( -type f ! -name state.json -exec sha256sum {} \; -o -printf '\n' \) 2>/dev/null || true; } |
        sort
}

wipe() {
    rm -rf /opt/frameit-agent /etc/frameit-agent /etc/frameit-agent.env "$STATE" "$SUDOERS"* \
        /usr/local/bin/frameit* /usr/local/sbin/frameit* /etc/systemd/system/frameit*
}

# ── the machine ──────────────────────────────────────────────────────────────

section "Setting up"
apt-get update -qq >/dev/null
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    sudo curl ca-certificates binutils procps >/dev/null 2>&1
# On a Pi, udev's package has created this one; here apt-get is a stub.
groupadd -f --system input
useradd -m pi
useradd -m -g users kiosk
useradd -m boss
echo 'boss ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/boss

mkdir -p "$SHIMS" /etc/systemd/system
chmod 0777 "$T"
touch "$LOG" "$OUT"
chmod 0666 "$LOG"

# One log line per call: name, DEBIAN_FRONTEND, then each argument in brackets.
cat >"$T/stub" <<EOF
#!/bin/bash
name=\$(basename "\$0")
line="\$name DEBIAN_FRONTEND=\${DEBIAN_FRONTEND:-}"
for a in "\$@"; do line+=" [\$a]"; done
echo "\$line" >>$LOG
case "\$name" in
    apt-get)
        echo "\$line"
        # An older Raspberry Pi OS, without a "chromium" package.
        if [[ -e $T/no-chromium && "\${!#}" == chromium ]]; then exit 100; fi
        ;;
    systemctl)
        if [[ "\$1" == is-enabled ]]; then [[ -e $T/dhcpcd ]]; exit; fi
        if [[ "\$1" == stop && -e $T/stop-fails ]]; then exit 5; fi
        ;;
    nmcli) . $T/nmcli ;;
esac
EOF
chmod 0755 "$T/stub"
# As much of nmcli as the Wi-Fi helper needs, answering like the real one. The
# networks in range and the known profile come from files, and what arrives
# through passwd-file goes to $T/passwd: it is no argument, so not in the log.
cat >"$T/nmcli" <<EOF
case "\$*" in
    *"dev wifi list") cat $T/networks ;;
    *"-f UUID,TYPE connection show") cat $T/profiles ;;
    "-s "*) if [[ ! -e $T/edit-fails ]]; then sed -n '/security.psk\$/{n;p}' $T/edited; fi ;;
    *"connection show uuid"*) cat $T/profile ;;
    "connection add "*) echo "Connection 'x (y)' (22222222-2222-4222-8222-222222222222) successfully added." ;;
    "connection clone "*) echo "x (\$5) cloned as x (22222222-2222-4222-8222-222222222222)." ;;
    "connection edit "*)
        cat >$T/edited
        echo "\$HOME \$XDG_CACHE_HOME" >$T/edit-home
        ;;
    *"connection up uuid"*)
        cat "\${!#}" >$T/passwd
        if [[ -e $T/wifi-hangs ]]; then exec sleep 60; fi
        if [[ -e $T/wifi-fails ]]; then
            echo "Error: Timeout expired (35 seconds)" >&2
            exit 3
        fi
        ;;
esac
EOF
for p in /usr/bin/apt-get /usr/bin/systemctl /usr/sbin/reboot /usr/bin/nmcli; do
    rm -f "$p"
    cp "$T/stub" "$p"
done

# Only on the installer's PATH, each switched on by a variable.
cat >"$SHIMS/uname" <<'EOF'
#!/bin/sh
if [ "$1" = -m ] && [ -n "$FAKE_ARCH" ]; then echo "$FAKE_ARCH"; else exec /usr/bin/uname "$@"; fi
EOF
cat >"$SHIMS/visudo" <<'EOF'
#!/bin/sh
[ -z "$FAKE_VISUDO_FAILS" ] || exit 1
exec /usr/sbin/visudo "$@"
EOF
# "ip route show default". Without FAKE_ROUTE there is no default route.
cat >"$SHIMS/ip" <<'EOF'
#!/bin/sh
[ -z "$FAKE_ROUTE" ] || echo "$FAKE_ROUTE"
EOF
# Damages the agent on its way in, not the manifest.
cat >"$SHIMS/curl" <<'EOF'
#!/bin/bash
/usr/bin/curl "$@" || exit
if [[ -n "${FAKE_DAMAGE:-}" && "${!#}" == */releases/linux/* ]]; then
    while [[ $# -gt 0 ]]; do
        if [[ "$1" == -o ]]; then echo x >>"$2"; fi
        shift
    done
fi
EOF
chmod 0755 "$SHIMS"/*

# The same agent for every architecture, with a trailing marker that tells the
# downloads apart. Stripped: the server offers nothing over 32 MiB.
mkdir -p "$T/agent-bin"
strip -o "$T/agent" "$BIN/frameit-agent"
for a in amd64 arm64 arm; do
    { cat "$T/agent"; printf '\nbuild-%s\n' "$a"; } >"$T/agent-bin/frameit-agent-linux-$a"
done
"$BIN/frameit-agent" version >"$T/agent-bin/VERSION"
(cd "$T/agent-bin" && sha256sum frameit-agent-linux-* >SHA256SUMS)

serve() { # <bind> <data dir> <agent-bin dir> <log>
    env -C "$T" FRAMEIT_BIND="$1" DATA_DIR="$2/config" IMAGES_DIR="$2/images" VIDEOS_DIR="$2/videos" \
        AGENT_BIN_DIR="$3" FRAMEIT_DISABLE_WORKERS=1 "$BIN/frameit-server" >"$4" 2>&1 &
}
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
serve 127.0.0.1:5000 "$T/data" "$T/agent-bin" "$T/server.log"
serve 127.0.0.1:5001 "$T/data-empty" "$T/none" "$T/server-empty.log"
wait_for "the server" curl -fsS "$BASE/api/healthz"
wait_for "the second server" curl -fsS http://127.0.0.1:5001/api/healthz

CSRF=$(api POST /auth/setup '{"username":"admin","password":"testpass"}' | field csrf)
[[ -n "$CSRF" ]] || CSRF=$(api GET /auth/session | field csrf)
curl -fsS "$BASE/install.sh" -o "$T/install.sh"
NOTHING=$(snapshot)

# ── refusals, before anything is written ─────────────────────────────────────

section "Bad arguments"
HEX=$(printf 'a%.0s' {1..64})
refused() { # <expected message> <installer args...>
    local want=$1
    shift
    install_as_root FRAMEIT_INSTALL_NO_SYSTEMD=1 -- "$@"
    [[ "$RC" -ne 0 ]] || fail "accepted: $*"
    has "refused: ${*//$HEX/<token>}" "$want" "$OUT"
    [[ ! -s "$LOG" ]] || fail "ran something first"
}
refused "are required" --server "$BASE"
refused "are required" --token "$HEX"
refused "needs a value" --server
refused "unknown argument" --server "$BASE" --token "$HEX" --force
refused "64-character hex" --server "$BASE" --token abc
# shellcheck disable=SC2016 # literal on purpose
for bad in 'ftp://a' 'http://' 'http://a b' 'http://a"b' 'http://a$(id)' 'http://a;id' \
    'http://u@a' 'http://a?x=1' $'http://a\nkiosk_user = "root"'; do
    refused "valid http/https URL" --server "$bad" --token "$HEX"
done
for bad in 'Pi' 'a b' 'pi ALL=(ALL) ALL' $'pi\nroot' '-x'; do
    refused "valid Unix username" --server "$BASE" --token "$HEX" --user "$bad"
done
refused "not found" --server "$BASE" --token "$HEX" --user nobody-here
refused "must not be root" --server "$BASE" --token "$HEX" --user root

section "Unsupported machines"
for arch in armv6l riscv64; do
    install_as_root FAKE_ARCH=$arch -- --server "$BASE" --token "$HEX"
    [[ "$RC" -ne 0 && ! -s "$LOG" ]] || fail "$arch was not refused up front"
    case $arch in
        armv6l) has "$arch is refused" "Pi Zero/1 (ARMv6) are not supported" "$OUT" ;;
        *) has "$arch is refused" "unsupported architecture: $arch" "$OUT" ;;
    esac
done

section "Downloads that must not be installed"
mkdir -p /opt/frameit-agent
touch /opt/frameit-agent/agent.py # the old agent must survive a failed download
BEFORE=$(snapshot)
TOKEN=$(new_token)
install_as_root FAKE_DAMAGE=1 -- --server "$BASE" --token "$TOKEN"
[[ "$RC" -ne 0 ]] || fail "installed a damaged agent"
has "a sha256 mismatch aborts" "doesn't match the server's checksum" "$OUT"
eq "and leaves the system as it was" "$(snapshot)" "$BEFORE"
hasnt "and doesn't touch the services" systemctl "$LOG"
install_as_root -- --server http://127.0.0.1:5001 --token "$TOKEN"
[[ "$RC" -ne 0 ]] || fail "installed without an agent build"
has "a server without a build for this Pi" "no agent for linux/amd64" "$OUT"
install_as_root -- --server "$BASE/nope" --token "$TOKEN"
[[ "$RC" -ne 0 ]] || fail "installed from a 404"
has "a wrong address" "answered HTTP 404" "$OUT"
eq "still nothing written" "$(snapshot)" "$BEFORE"
wipe

section "Sudo rules that fail validation"
install_as_root FAKE_VISUDO_FAILS=1 -- --server "$BASE" --token "$TOKEN"
[[ "$RC" -ne 0 ]] || fail "carried on without valid sudo rules"
has "the installer stops" "failed validation" "$OUT"
eq "and leaves no rules behind" "$(ls /etc/sudoers.d/)" "$(printf 'README\nboss')"
hasnt "and starts nothing" systemctl "$LOG"
wipe
eq "(clean again)" "$(snapshot)" "$NOTHING"

# ── a first install ──────────────────────────────────────────────────────────

section "First install, with the command from the admin panel"
CMD=$(api POST /enrollment-tokens | field install_command)
echo "  ${CMD//--token */--token <token>}"
: >"$LOG"
(cd "$T" && FRAMEIT_INSTALL_NO_SYSTEMD=1 && export FRAMEIT_INSTALL_NO_SYSTEMD &&
    bash -c "${CMD/sudo bash/sudo --preserve-env=FRAMEIT_INSTALL_NO_SYSTEMD bash}") >"$OUT" 2>&1 </dev/null ||
    fail "the install command failed"
echo "--- installer output"
sed 's/^/  | /' "$OUT"
echo "--- $SUDOERS"
cat "$SUDOERS"
echo "--- frameit-agent.service"
cat /etc/systemd/system/frameit-agent.service
echo "--- frameit-ui.service"
cat /etc/systemd/system/frameit-ui.service
echo "---"

hasnt "FRAMEIT_INSTALL_NO_SYSTEMD=1 makes no systemctl call" systemctl "$LOG"
hasnt "no Python" python "$LOG"
has "packages" "[xorg] [x11-xserver-utils] [openbox] [unclutter] [network-manager] [curl] [ca-certificates]" "$LOG"
has "chromium" "apt-get DEBIAN_FRONTEND=noninteractive [-o] [Dpkg::Options::=--force-confdef] [-o] [Dpkg::Options::=--force-confold] [install] [-y] [--no-install-recommends] [chromium]" "$LOG"

modes() {
    stat -c '%a %U:%G %n' /opt/frameit-agent /opt/frameit-agent/* /etc/frameit-agent /etc/frameit-agent/* \
        "$STATE" "$STATE"/* "$SUDOERS" /usr/local/bin/frameit* /usr/local/sbin/frameit* /etc/systemd/system/frameit*
}
eq "files, modes and owners" "$(modes)" "755 pi:pi /opt/frameit-agent
755 pi:pi /opt/frameit-agent/frameit-agent
755 root:root /etc/frameit-agent
644 root:root /etc/frameit-agent/apt.env
644 root:root /etc/frameit-agent/config.toml
700 pi:pi $STATE
600 pi:pi $STATE/state.json
440 root:root $SUDOERS
755 root:root /usr/local/bin/frameit-kiosk.sh
755 root:root /usr/local/sbin/frameit-wifi-connect
644 root:root /etc/systemd/system/frameit-agent.service
644 root:root /etc/systemd/system/frameit-ui.service"
eq "config.toml" "$(grep -v '^#' /etc/frameit-agent/config.toml)" "server_url = \"$BASE\"
kiosk_user = \"pi\""
eq "apt.env" "$(grep -v '^#' /etc/frameit-agent/apt.env)" "DEBIAN_FRONTEND=noninteractive"
eq "the build for this machine" "$(tail -n 1 /opt/frameit-agent/frameit-agent | tr -d '\0')" "build-amd64"
hasnt "the token is not in the output" "$(grep -oE '[0-9a-f]{64}$' <<<"$CMD")" "$OUT"
eq "the kiosk user's groups" "$(id -nG pi | tr ' ' '\n' | sort | xargs)" "input pi tty video"

UNIT=/etc/systemd/system/frameit-agent.service
has "the agent always restarts" "Restart=always" $UNIT
has "and runs as the kiosk user" "User=pi" $UNIT
# As settings, not in the comment that explains why they are missing.
grep -qE '^(ProtectSystem|NoNewPrivileges|ReadWritePaths)' $UNIT && fail "the unit would break apt or sudo"
ok "no ProtectSystem or NoNewPrivileges"
has "which the unit explains" "# - ProtectSystem: apt runs as a child" $UNIT

# ── sudo ─────────────────────────────────────────────────────────────────────

section "Sudo rules"
/usr/sbin/visudo -c -f "$SUDOERS" && ok "visudo -c"
eq "the rules" "$(grep -vE '^(#|$)' "$SUDOERS")" 'Defaults:pi !requiretty
Defaults!/usr/bin/apt-get env_file=/etc/frameit-agent/apt.env
pi ALL=(root) NOPASSWD: /sbin/reboot ""
pi ALL=(root) NOPASSWD: /usr/bin/apt-get update
pi ALL=(root) NOPASSWD: /usr/bin/apt-get -o Dpkg\:\:Options\:\:\=--force-confdef -o Dpkg\:\:Options\:\:\=--force-confold upgrade -y
pi ALL=(root) NOPASSWD: /usr/bin/systemctl restart frameit-ui
pi ALL=(root) NOPASSWD: /usr/bin/systemctl restart frameit-agent
pi ALL=(root) NOPASSWD: /usr/local/sbin/frameit-wifi-connect *'
sudo -l -U pi | tee "$T/sudo-l"
# sudo -l prints a rule the way it is written, escapes included.
has "sudo -l lists the upgrade command" \
    '(root) NOPASSWD: /usr/bin/apt-get -o Dpkg\:\:Options\:\:\=--force-confdef -o Dpkg\:\:Options\:\:\=--force-confold upgrade -y' "$T/sudo-l"

# debconf evaluates DEBIAN_FRONTEND as code, so the caller's value must never
# reach a command that runs as root. A made-up value shows whose arrived.
CALLER_ENV=(DEBIAN_FRONTEND=callerprobe)
as_pi() { runuser -u pi -- env "${CALLER_ENV[@]}" sudo -n "$@"; }
runs() { # <expected log line> <command...>
    local want=$1
    shift
    : >"$LOG"
    as_pi "$@" >/dev/null || fail "refused: $*"
    eq "allowed: $*" "$(cat "$LOG")" "$want"
}
denied() {
    : >"$LOG"
    if as_pi "$@" >/dev/null 2>"$T/err"; then fail "sudo ran: $*"; fi
    grep -qE 'password is required|not allowed' "$T/err" || fail "$*: $(cat "$T/err")"
    [[ ! -s "$LOG" ]] || fail "it ran: $*"
    ok "denied:  $*"
}
UPGRADE=(/usr/bin/apt-get -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade -y)
apt_is_noninteractive() {
    echo "  apt-get, called with: env ${CALLER_ENV[*]}"
    runs "apt-get DEBIAN_FRONTEND=noninteractive [-o] [Dpkg::Options::=--force-confdef] [-o] [Dpkg::Options::=--force-confold] [upgrade] [-y]" "${UPGRADE[@]}"
    runs "apt-get DEBIAN_FRONTEND=noninteractive [update]" /usr/bin/apt-get update
}
apt_is_noninteractive
CALLER_ENV=(-u DEBIAN_FRONTEND)
apt_is_noninteractive
CALLER_ENV=(DEBIAN_FRONTEND=callerprobe)
runs "systemctl DEBIAN_FRONTEND= [restart] [frameit-ui]" /usr/bin/systemctl restart frameit-ui
runs "systemctl DEBIAN_FRONTEND= [restart] [frameit-agent]" /usr/bin/systemctl restart frameit-agent
runs "reboot DEBIAN_FRONTEND=" /sbin/reboot
denied /usr/bin/apt-get upgrade -y
denied "${UPGRADE[@]}" -o APT::Update::Pre-Invoke::=id
denied /usr/bin/apt-get -o APT::Update::Pre-Invoke::=id update
denied /usr/bin/apt-get install -y vim
denied /usr/bin/systemctl stop frameit-ui
denied /usr/bin/systemctl start frameit-ui
denied /usr/bin/systemctl restart ssh
denied /usr/bin/systemctl restart frameit-ui ssh
denied /sbin/reboot --force
denied /bin/sh -c id

# ── the installed agent, through the server ──────────────────────────────────

section "The installed agent"
FRAME=$(grep -oE '"frame_id": *[0-9]+' "$STATE/state.json" | grep -oE '[0-9]+$')
: >"$LOG"
runuser -u pi -- /opt/frameit-agent/frameit-agent run >"$T/agent.log" 2>&1 &
AGENT=$!
wait_for "the kiosk URL" test -s "$STATE/kiosk-url"
wait_for "the kiosk restart" grep -q 'systemctl.*\[restart\] \[frameit-ui\]' "$LOG"
ok "connects, writes the kiosk URL and restarts the kiosk through sudo"
api POST "/frames/$FRAME/agent/apt.upgrade" >"$T/upgrade"
has "apt.upgrade runs noninteractively" "apt-get DEBIAN_FRONTEND=noninteractive [-o]" "$T/upgrade"
has "and succeeds" "[frameit] exit code 0" "$T/upgrade"
# The passphrase must reach nmcli, but not as an argument of anything: every
# account on the Pi can read those. $LOG has the arguments of each nmcli call.
KNOWN=11111111-1111-4111-8111-111111111111
NEW=22222222-2222-4222-8222-222222222222
hex() { printf %s "$1" | od -An -v -tx1 | tr -d ' \n' | tr a-f A-F; }
in_range() { # <ssid> <nmcli's SECURITY:WPA-FLAGS:RSN-FLAGS>
    printf '%s:WPA2:(none):pair_ccmp group_ccmp psk\n%s:%s\n' "$(hex Neighbour)" "$(hex "$1")" "$2" >"$T/networks"
}
known() { # <ssid> <key-mgmt> [mode; empty is unset, as with no mode= line]
    printf 'aaaaaaaa-1111-4111-8111-111111111111:802-3-ethernet\n%s:802-11-wireless\n' "$KNOWN" >"$T/profiles"
    printf '%s\n%s\n%s\n' "$1" "${3-infrastructure}" "$2" >"$T/profile"
}
wifi() { # <json>. Sets ANSWER.
    : >"$LOG"
    rm -f "$T/passwd"
    ANSWER=$(api POST "/frames/$FRAME/agent/wifi.connect" "$1" 2>&1) || true
}
# The nmcli calls that change something.
changes() {
    grep -E '\[(add|clone|modify|edit|up|delete|connect)\]' "$LOG" |
        sed 's/^nmcli DEBIAN_FRONTEND= //; s,/dev/fd/[0-9]*,<pipe>,; s/\[--wait\] \[[0-9]*\] //'
}
UP="[connection] [up] [uuid] [$NEW] [passwd-file] [<pipe>]"
KEEP="[connection] [modify] [uuid] [$NEW] [connection.autoconnect] [yes]"
DROP="[connection] [delete] [uuid] [$NEW]"
ADD="[connection] [add] [save] [no] [type] [wifi] [ifname] [*] [con-name] [My Net: 5G] [autoconnect] [no] [ssid] [My Net: 5G] [wifi-sec.key-mgmt]"
NET='{"ssid":"My Net: 5G","psk":"s3cret pa\\ss"}'
: >"$T/profiles"

in_range "My Net: 5G" "WPA2:(none):pair_ccmp group_ccmp psk"
wifi "$NET"
has "wifi.connect succeeds" '"ok":true' <(echo "$ANSWER")
hasnt "the passphrase is in no argument" s3cret "$LOG"
eq "nmcli gets it through a pipe, escaped" "$(cat "$T/passwd")" '802-11-wireless-security.psk:s3cret\040pa\\ss'
eq "a new network is saved once it works" "$(changes)" "$ADD [wpa-psk]"$'\n'"$UP"$'\n'"$KEEP"

touch "$T/wifi-fails"
wifi "$NET"
rm "$T/wifi-fails"
has "a wrong passphrase is reported" "Is the passphrase right?" <(echo "$ANSWER")
hasnt "without repeating it" s3cret <(echo "$ANSWER")
hasnt "it is in no argument then either" s3cret "$LOG"
eq "and the new profile is deleted" "$(changes)" "$ADD [wpa-psk]"$'\n'"$UP"$'\n'"$DROP"

known "My Net: 5G" wpa-psk
wifi "$NET"
hasnt "a known network: in no argument" s3cret "$LOG"
eq "it is tried on a copy, then stored in the profile itself" "$(changes)" "[connection] [clone] [--temporary] [uuid] [$KNOWN] [My Net: 5G]
[connection] [modify] [--temporary] [uuid] [$NEW] [connection.autoconnect] [no] [wifi-sec.key-mgmt] [wpa-psk] [wifi-sec.psk-flags] [2]
[connection] [modify] [--temporary] [uuid] [$NEW] [wifi-sec.psk-flags] [0]
$UP
[connection] [modify] [uuid] [$KNOWN] [wifi-sec.psk-flags] [0]
[connection] [edit] [uuid] [$KNOWN]
${UP/$NEW/$KNOWN}
$DROP"
eq "through nmcli's editor" "$(cat "$T/edited")" 'nmcli save-confirmation no
set 802-11-wireless-security.key-mgmt wpa-psk
set 802-11-wireless-security.psk
s3cret pa\ss
save persistent
quit'
eq "which can't write its history anywhere" "$(cat "$T/edit-home")" "/dev/null /dev/null"
touch "$T/edit-fails"
wifi "$NET"
rm "$T/edit-fails"
eq "a profile that can't be changed stays, and the copy is saved" "$(changes | tail -n 2)" "[connection] [edit] [uuid] [$KNOWN]
$KEEP"
touch "$T/wifi-fails"
wifi "$NET"
rm "$T/wifi-fails"
eq "a wrong passphrase leaves the known profile alone" \
    "$(changes | tail -n 1) $(changes | grep -c "\[$KNOWN\]")" "$DROP 1" # the clone
known "My Net" wpa-psk
wifi "$NET"
eq "another network's profile is not used" "$(changes | head -n 1)" "$ADD [wpa-psk]"
known "My Net: 5G" wpa-psk ""
wifi "$NET"
eq "a known profile with no mode is recognised" "$(changes | head -n 1)" "[connection] [clone] [--temporary] [uuid] [$KNOWN] [My Net: 5G]"
known "My Net: 5G" wpa-psk ap
wifi "$NET"
eq "a profile in ap mode is not used" "$(changes | head -n 1)" "$ADD [wpa-psk]"
: >"$T/profiles"

in_range "My Net: 5G" "WPA3:(none):pair_ccmp group_ccmp sae"
wifi "$NET"
eq "WPA3" "$(changes | head -n 1)" "$ADD [sae]"
in_range "My Net: 5G" "WPA2 WPA3:(none):pair_ccmp group_ccmp psk sae"
wifi "$NET"
eq "WPA2 and WPA3" "$(changes | head -n 1)" "$ADD [wpa-psk]"
in_range "My Net: 5G" "WEP:(none):(none)"
wifi "$NET"
eq "WEP" "$(changes | head -n 1) $(cut -d: -f1 "$T/passwd")" "$ADD [none] 802-11-wireless-security.wep-key0"
in_range "My Net: 5G" ":(none):(none)"
printf '%s:WPA2:(none):pair_ccmp group_ccmp psk\n' "$(hex "My Net: 5G")" >>"$T/networks"
wifi "$NET"
eq "an open network of the same name is passed over" "$(changes | head -n 1)" "$ADD [wpa-psk]"
in_range "My Net: 5G" ":(none):(none)"
wifi '{"ssid":"My Net: 5G"}'
eq "an open network" "$(changes)" "[dev] [wifi] [connect] [My Net: 5G]"
wifi "$NET"
eq "an open network, with a passphrase it has no use for" "$(changes)" "[dev] [wifi] [connect] [My Net: 5G]"
hasnt "which is in no argument" s3cret "$LOG"

# What the agent does at its timeout: SIGTERM to sudo, which passes it on, but
# not from its own process group. Hence setsid.
in_range "My Net: 5G" "WPA2:(none):pair_ccmp group_ccmp psk"
touch "$T/wifi-hangs"
: >"$LOG"
rm -f "$T/passwd"
setsid runuser -u pi -- sudo -n /usr/local/sbin/frameit-wifi-connect "My Net: 5G" <<<"s3cret pass" >/dev/null 2>&1 &
HELPER=$!
wait_for "nmcli to hang" test -s "$T/passwd"
# Meanwhile, the arguments of all processes, as another user reads them.
runuser -u kiosk -- sh -c 'cat /proc/[0-9]*/cmdline 2>/dev/null' | tr '\0' ' ' >"$T/cmdlines" || true
has "another user sees the helper run" "frameit-wifi-connect My Net: 5G" "$T/cmdlines"
hasnt "but not the passphrase" s3cret "$T/cmdlines"
pkill -TERM -x sudo
wait $HELPER || true
rm "$T/wifi-hangs"
eq "stopping it deletes the new profile" "$(changes)" "$ADD [wpa-psk]"$'\n'"$UP"$'\n'"$DROP"
nothing_left() { ! pgrep -f 'frameit-wifi-connect|nmcli|sleep 60'; }
wait_for "the helper's processes to end" nothing_left
ok "and leaves nothing running"
kill $AGENT
wait $AGENT 2>/dev/null || true

section "The kiosk script"
mkdir -p "$T/x"
for p in xset unclutter openbox chromium-browser; do cp "$T/stub" "$T/x/$p"; done
# Counts instead of waiting, and can deliver the kiosk URL late.
cat >"$T/x/sleep" <<EOF
#!/bin/bash
echo "sleep \$1" >>$LOG
if [[ -e $T/late && \$(grep -c '^sleep' $LOG) -ge 5 ]]; then cat $T/late >$STATE/kiosk-url; fi
exit 0
EOF
chmod 0755 "$T/x/sleep"
kiosk() {
    : >"$LOG"
    RC=0
    runuser -u pi -- env PATH="$T/x:$PATH" /usr/local/bin/frameit-kiosk.sh >"$T/kiosk.out" 2>&1 || RC=$?
}
URL=$(cat "$STATE/kiosk-url")
[[ "$URL" =~ ^$BASE/kiosk/\?frame=$FRAME#t=[0-9a-f]{32}$ ]] || fail "kiosk URL: $URL"
kiosk
eq "exits with the browser" "$RC" 0
grep -q "^chromium-browser .*\[--kiosk\].* \[$URL\]\$" <(sed 's/\\//g' "$LOG") ||
    grep -qF "[$URL]" "$LOG" || fail "the browser didn't get the URL"
ok "opens the agent's URL, in chromium-browser when there is no chromium"
cp "$T/stub" "$T/x/chromium"
runuser -u pi -- cp "$STATE/kiosk-url" "$T/late"
runuser -u pi -- rm "$STATE/kiosk-url"
kiosk
eq "waits for a late URL" "$RC $(grep -c '^chromium ' "$LOG")" "0 1"
rm "$T/late"
runuser -u pi -- rm "$STATE/kiosk-url"
kiosk
eq "gives up after 60 s without one" "$RC $(grep -c '^sleep 1' "$LOG") $(grep -c '^chromium' "$LOG" || true)" "1 61 0"
has "and says why" "no kiosk URL" "$T/kiosk.out"

# ── running it again ─────────────────────────────────────────────────────────

section "Second run, with systemd"
BEFORE=$(snapshot)
SECRET=$(field secret <<<"$(tr -d ' ' <"$STATE/state.json")")
touch "$T/no-chromium" "$T/dhcpcd"
runuser -u pi -- touch "$STATE/kiosk-url"
install_as_root -- --server "$BASE/" --token "$(new_token)" --user pi
[[ "$RC" -eq 0 ]] || fail "the second run failed"
eq "writes the same files, and no leftovers" "$(snapshot)" "$BEFORE"
[[ "$(field secret <<<"$(tr -d ' ' <"$STATE/state.json")")" != "$SECRET" ]] || fail "it kept the old credential"
ok "with a new credential"
has "falls back to chromium-browser" "[--no-install-recommends] [chromium-browser]" "$LOG"
eq "systemctl calls" "$(grep ^systemctl "$LOG" | sed 's/ DEBIAN_FRONTEND=//')" "systemctl [is-enabled] [dhcpcd]
systemctl [disable] [--now] [dhcpcd]
systemctl [enable] [--now] [NetworkManager]
systemctl [daemon-reload]
systemctl [enable] [frameit-agent] [frameit-ui]
systemctl [restart] [frameit-agent]
systemctl [restart] [frameit-ui]"
rm "$T/no-chromium" "$T/dhcpcd"

install_as_root -- --server "$BASE" --token "$HEX"
[[ "$RC" -ne 0 ]] || fail "enrolled with a bad token"
has "a spent or wrong token is explained" "create a new one in the admin panel" "$OUT"
hasnt "and nothing is started" systemctl "$LOG"

section "Files the kiosk user planted"
echo keep >"$T/victim"
chmod 0600 "$T/victim"
ln -sfn "$T/victim" /opt/frameit-agent/frameit-agent
ln -sfn "$T/victim" /opt/frameit-agent/frameit-agent.install
ln -sfn "$T/victim" "$STATE/state.json"
install_as_root FRAMEIT_INSTALL_NO_SYSTEMD=1 -- --server "$BASE" --token "$(new_token)"
[[ "$RC" -eq 0 ]] || fail "install over symlinks"
eq "symlinks are replaced, not followed" "$(cat "$T/victim") $(stat -c '%a %U' "$T/victim")" "keep 600 root"
eq "by real files" "$(stat -c '%F' /opt/frameit-agent/frameit-agent "$STATE/state.json" | sort -u)" "regular file"

section "Another kiosk user, whose group has another name"
install_as_root FRAMEIT_INSTALL_NO_SYSTEMD=1 -- --server "$BASE" --token "$(new_token)" --user kiosk
[[ "$RC" -eq 0 ]] || fail "--user kiosk"
eq "owns the agent and its state" "$(stat -c '%U:%G' /opt/frameit-agent /opt/frameit-agent/frameit-agent "$STATE" "$STATE/state.json" | sort -u)" "kiosk:users"
hasnt "the old user's sudo rules are gone" "pi " "$SUDOERS"
has "the new user's are there" "kiosk ALL=(root) NOPASSWD: /sbin/reboot" "$SUDOERS"
wipe

# ── from v1, and without root ────────────────────────────────────────────────

section "Replacing a v1 install"
mkdir -p /opt/frameit-agent/venv/bin
ln -s /usr/bin/true /opt/frameit-agent/venv/bin/python
touch /opt/frameit-agent/{agent.py,requirements.txt,agent.secret} /etc/frameit-agent.env
chown -R pi:pi /opt/frameit-agent
echo 'ExecStart=/opt/frameit-agent/venv/bin/python /opt/frameit-agent/agent.py' >$UNIT
echo 'pi ALL=(ALL) NOPASSWD: /usr/bin/systemctl stop frameit-ui' >"$SUDOERS"
install_as_root -- --server "$BASE" --token "$(new_token)"
[[ "$RC" -eq 0 ]] || fail "install over v1"
for f in /opt/frameit-agent/{venv,agent.py,requirements.txt,agent.secret} /etc/frameit-agent.env; do
    absent "$f"
    has "  and the output says so" "Removed $f" "$OUT"
done
has "the output says the service was stopped" "Stopped the old frameit-agent service" "$OUT"
eq "it is stopped first" "$(grep ^systemctl "$LOG" | head -n 1)" "systemctl DEBIAN_FRONTEND= [stop] [frameit-agent]"
hasnt "the v1 unit is replaced" agent.py $UNIT
hasnt "the v1 sudo rules are replaced" "stop frameit-ui" "$SUDOERS"
[[ -x /usr/bin/true ]] || fail "rm followed a symlink out of the venv"
touch /opt/frameit-agent/agent.py "$T/stop-fails"
install_as_root -- --server "$BASE" --token "$(new_token)"
[[ "$RC" -eq 0 ]] || fail "a failed stop ended the install"
has "a failed stop is not fatal, and is reported" "Could not stop the old frameit-agent service" "$OUT"
hasnt "and not called a success" "Stopped the old" "$OUT"
rm "$T/stop-fails"
wipe

# ── dhcpcd to NetworkManager on a Pi without a cable ─────────────────────────

section "A Pi on dhcpcd that is only on Wi-Fi"
WLAN='default via 192.0.2.1 dev wlan0 proto dhcp src 192.0.2.7 metric 303'
CABLE='default via 192.0.2.1 dev eth9 proto dhcp src 192.0.2.8 metric 202'
PROFILES=/etc/NetworkManager/system-connections
SWITCH="[disable] [--now] [dhcpcd]"
touch "$T/dhcpcd"
mkdir -p /opt/frameit-agent
touch /opt/frameit-agent/agent.py # a v1 agent must survive the refusal
BEFORE=$(snapshot)
TOKEN=$(new_token)
wifi_refused() { # <why>
    install_as_root FAKE_ROUTE="$WLAN" -- --server "$BASE" --token "$TOKEN"
    [[ "$RC" -ne 0 ]] || fail "installed: $1"
    has "refused: $1" "only connected over Wi-Fi" "$OUT"
    # The whole log: no apt-get, no "stop" and no "disable".
    eq "  after one question to systemd" "$(cat "$LOG")" "systemctl DEBIAN_FRONTEND= [is-enabled] [dhcpcd]"
    hasnt "  without enrolling" "Enrolling" "$OUT"
    eq "  and nothing written" "$(snapshot)" "$BEFORE"
}
wifi_refused "NetworkManager is not installed"
has "the output names the cause" "doesn't read the old settings in wpa_supplicant.conf" "$OUT"
has "and a way out" "Plug in a network cable, log in over it if you use SSH, and run this again" "$OUT"
has "and that a second run is safe" "Running the installer again is safe" "$OUT"
mkdir -p "$PROFILES"
printf '[connection]\nid=lan\ntype=ethernet\n' >"$PROFILES/lan.nmconnection"
chmod 0600 "$PROFILES/lan.nmconnection"
wifi_refused "NetworkManager has only a wired profile"
printf '[connection]\nid=home\ntype=wifi\n\n[wifi]\nssid=home\n' >"$PROFILES/home.nmconnection"
chmod 0644 "$PROFILES/home.nmconnection"
wifi_refused "NetworkManager ignores a profile that others can read"
chmod 0600 "$PROFILES/home.nmconnection"
chown pi "$PROFILES/home.nmconnection"
wifi_refused "NetworkManager ignores a profile that isn't root's"
chown root "$PROFILES/home.nmconnection"
for name in .home.nmconnection home.nmconnection~; do
    mv "$PROFILES/home.nmconnection" "$PROFILES/$name"
    wifi_refused "NetworkManager doesn't load $name"
    mv "$PROFILES/$name" "$PROFILES/home.nmconnection"
done
sed -i 's/^type=wifi$/&\nautoconnect=false/' "$PROFILES/home.nmconnection"
wifi_refused "the Wi-Fi profile doesn't connect by itself"
sed -i '/^autoconnect=/d' "$PROFILES/home.nmconnection"

wifi_installs() { # <why> <token> <default route>
    install_as_root FAKE_ROUTE="$3" -- --server "$BASE" --token "$2"
    [[ "$RC" -eq 0 ]] || fail "refused: $1"
    ok "installed: $1"
}
chmod 0600 "$PROFILES/home.nmconnection"
wifi_installs "NetworkManager has a Wi-Fi profile, and the refusals left the token usable" "$TOKEN" "$WLAN"
has "  and dhcpcd is switched off" "$SWITCH" "$LOG"
rm -r /etc/NetworkManager
wifi_installs "a cable next to the Wi-Fi" "$(new_token)" "$CABLE"$'\n'"$WLAN"
has "  and dhcpcd is switched off" "$SWITCH" "$LOG"
wifi_installs "only a cable" "$(new_token)" "$CABLE"
has "  and dhcpcd is switched off" "$SWITCH" "$LOG"
install_as_root FAKE_ROUTE="$WLAN" FRAMEIT_INSTALL_NO_SYSTEMD=1 -- --server "$BASE" --token "$(new_token)"
eq "FRAMEIT_INSTALL_NO_SYSTEMD=1 skips the check with the switch" "$RC $(grep -c ^systemctl "$LOG" || true)" "0 0"
rm "$T/dhcpcd"
wifi_installs "Wi-Fi without dhcpcd" "$(new_token)" "$WLAN"
hasnt "  and nothing is switched off" "$SWITCH" "$LOG"
wipe

section "Other machines, and an ordinary user with sudo"
for pair in aarch64:arm64 armv7l:arm; do
    install_as_root FAKE_ARCH="${pair%:*}" FRAMEIT_INSTALL_NO_SYSTEMD=1 -- --server "$BASE" --token "$(new_token)"
    [[ "$RC" -eq 0 ]] || fail "$pair"
    eq "${pair%:*} gets linux/${pair#*:}" "$(tail -n 1 /opt/frameit-agent/frameit-agent | tr -d '\0')" "build-${pair#*:}"
    wipe
done
chmod 0644 "$T/install.sh"
TOKEN=$(new_token)
runuser -u boss -- env -C /home/boss FRAMEIT_INSTALL_NO_SYSTEMD=1 \
    bash "$T/install.sh" --server "$BASE" --token "$TOKEN" >"$OUT" 2>&1 </dev/null || fail "install through sudo"
eq "same files, modes and owners through sudo" "$(modes | wc -l) $(stat -c '%a %U:%G' "$SUDOERS" "$STATE/state.json" /opt/frameit-agent/frameit-agent | tr '\n' ' ')" \
    "12 440 root:root 600 pi:pi 755 pi:pi "

section "Removal, with the commands from the README"
# shellcheck disable=SC2016 # Markdown's code fence, not a command
sed -n '/^## Remove it from a Pi/,/^```$/p' "$README" | sed '1,/^```sh$/d; /^```$/d' >"$T/remove.sh"
[[ -s "$T/remove.sh" ]] || fail "no removal commands in $README"
sed 's/^/  | /' "$T/remove.sh"
: >"$LOG"
runuser -u boss -- env -C /home/boss bash -eu "$T/remove.sh" >"$OUT" 2>&1 </dev/null || fail "the removal commands failed"
eq "nothing of the installer's is left" "$(snapshot)" "$NOTHING"
eq "the services are disabled, then forgotten" "$(sed 's/ DEBIAN_FRONTEND=//' "$LOG")" "systemctl [disable] [--now] [frameit-ui] [frameit-agent]
systemctl [daemon-reload]"

echo
echo "installer ok"
