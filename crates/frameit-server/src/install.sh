#!/bin/bash
# FrameIT installer for a Raspberry Pi (Raspberry Pi OS Lite) or a Debian box.
#
# Download it, read it, then run it:
#   curl -fsSL {{ base_url }}/install.sh -o frameit-install.sh
#   sudo bash frameit-install.sh --server {{ base_url }} --token <token> [--user <username>]
#
# It installs the kiosk packages and the FrameIT agent, enrolls this frame with
# the server and starts both services. Running it again is safe: it replaces
# what it wrote before, and needs a new token. FRAMEIT_INSTALL_NO_SYSTEMD=1
# skips every systemctl call, for containers.
#
# Threat model: the kiosk user runs a browser and a network-facing agent, and
# owns /opt/frameit-agent and /var/lib/frameit-agent. A process that took that
# account over could plant symlinks there and wait for this script to run as
# root again, so everything inside those two directories is written as the kiosk
# user. The agent binary is checked against the server's manifest, which
# catches a damaged download but not a malicious server: the server you name
# with --server is trusted, so use https beyond a trusted LAN.

set -euo pipefail

AGENT_DIR="/opt/frameit-agent"
AGENT_BIN="$AGENT_DIR/frameit-agent"
CONFIG_DIR="/etc/frameit-agent"
APT_ENV_FILE="$CONFIG_DIR/apt.env"
STATE_DIR="/var/lib/frameit-agent"
KIOSK_SCRIPT="/usr/local/bin/frameit-kiosk.sh"
SUDOERS_FILE="/etc/sudoers.d/frameit-agent"
WIFI_HELPER="/usr/local/sbin/frameit-wifi-connect"
AGENT_SERVICE="/etc/systemd/system/frameit-agent.service"
UI_SERVICE="/etc/systemd/system/frameit-ui.service"
LEGACY_ENV_FILE="/etc/frameit-agent.env"
# The agent refuses a bigger update too.
MAX_AGENT_BYTES=$((32 * 1024 * 1024))

SERVER=""
TOKEN=""
KIOSK_USER="pi"
KIOSK_GROUP=""
ARCH=""
WORK=""

step() { echo "==> $*"; }

die() {
    echo "Error: $*" >&2
    exit 1
}

usage() {
    echo "Usage: sudo bash frameit-install.sh --server <url> --token <token> [--user <username>]"
    echo "  --server  this FrameIT server, e.g. {{ base_url }}"
    echo "  --token   the enrollment token from the admin panel (64 hex characters)"
    echo "  --user    the user the kiosk runs as (default: pi)"
}

as_root() {
    if [[ "$EUID" -eq 0 ]]; then "$@"; else sudo "$@"; fi
}

as_kiosk() {
    if [[ "$EUID" -eq 0 ]]; then
        runuser -u "$KIOSK_USER" -- "$@"
    else
        sudo -u "$KIOSK_USER" -- "$@"
    fi
}

use_systemd() { [[ "${FRAMEIT_INSTALL_NO_SYSTEMD:-}" != "1" ]]; }

# write_file <mode> <path>: stdin to a root-owned file, moved into place whole.
write_file() {
    as_root install -m "$1" -o root -g root /dev/stdin "$2.new"
    as_root mv -f "$2.new" "$2"
}

# fetch <path on the server> <file>. Redirects are an error, because the agent
# doesn't follow them either: better to hear it now than after the install.
fetch() {
    local code
    code=$(curl -sS --proto '=http,https' --connect-timeout 15 --max-time 600 \
        --max-filesize "$MAX_AGENT_BYTES" -o "$2" -w '%{http_code}' "$SERVER$1") ||
        die "cannot download $SERVER$1"
    case "$code" in
        200) ;;
        3??) die "$SERVER redirects elsewhere (HTTP $code). Pass the address it redirects to as --server." ;;
        *) die "$SERVER$1 answered HTTP $code. Is this a FrameIT v2 server?" ;;
    esac
}

parse_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --server | --token | --user)
                [[ $# -ge 2 ]] || die "$1 needs a value."
                case "$1" in
                    --server) SERVER="$2" ;;
                    --token) TOKEN="$2" ;;
                    --user) KIOSK_USER="$2" ;;
                esac
                shift 2
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *)
                usage >&2
                die "unknown argument: $1"
                ;;
        esac
    done

    if [[ -z "$SERVER" || -z "$TOKEN" ]]; then
        usage >&2
        die "--server and --token are required."
    fi
    # These values end up in a TOML file, the sudoers file and unit files, so
    # the patterns leave out everything that means something there.
    local host='([a-zA-Z0-9._-]+|\[[0-9a-fA-F:.]+\])'
    [[ "$SERVER" =~ ^https?://${host}(:[0-9]{1,5})?(/[a-zA-Z0-9._/-]*)?$ ]] ||
        die "--server must be a valid http/https URL."
    while [[ "$SERVER" == */ ]]; do SERVER="${SERVER%/}"; done
    [[ "$TOKEN" =~ ^[a-fA-F0-9]{64}$ ]] ||
        die "--token must be a 64-character hex string."
    [[ "$KIOSK_USER" =~ ^[a-z_][a-z0-9_-]{0,31}$ ]] ||
        die "--user must be a valid Unix username."
}

detect_arch() {
    local machine
    machine=$(uname -m)
    case "$machine" in
        x86_64) ARCH="amd64" ;;
        # Also a 32-bit Raspberry Pi OS on a 64-bit kernel: the binary is
        # static, so only the kernel matters.
        aarch64) ARCH="arm64" ;;
        armv7l) ARCH="arm" ;;
        armv6l) die "Pi Zero/1 (ARMv6) are not supported." ;;
        *) die "unsupported architecture: $machine" ;;
    esac
}

check_system() {
    if [[ "$EUID" -ne 0 ]]; then
        command -v sudo >/dev/null || die "sudo is not installed. Install it or run as root."
        sudo -v || die "the current user does not have sudo privileges."
    fi
    # The agent reboots, runs apt and restarts services through sudo.
    as_root sh -c 'command -v visudo' >/dev/null || die "sudo is not installed; the agent needs it."
    getent passwd "$KIOSK_USER" >/dev/null ||
        die "user '$KIOSK_USER' not found. Create the user first or pass --user <username>."
    [[ "$(id -u "$KIOSK_USER")" -ne 0 ]] ||
        die "--user must not be root: the kiosk browser and the agent run as this user."
    KIOSK_GROUP=$(id -gn "$KIOSK_USER")
}

uses_dhcpcd() { as_root systemctl is-enabled dhcpcd &>/dev/null; }

# True when every IPv4 default route is wireless. With a cable in as well, the
# Pi stays online whatever happens to its Wi-Fi.
only_on_wifi() {
    local dev wifi=""
    while read -r dev; do
        [[ "$dev" == wl* || -e "/sys/class/net/$dev/phy80211" ]] || return 1
        wifi=1
    done < <(ip -4 route show default 2>/dev/null | grep -oE 'dev [^ ]+' | cut -d' ' -f2)
    [[ -n "$wifi" ]]
}

# Reads NetworkManager's profile files instead of asking nmcli, which needs a
# running NetworkManager: here it can be stopped or not installed yet. Only a
# profile that brings the Pi back online by itself counts. That leaves out what
# NetworkManager doesn't load (a file that isn't root's or that others can read,
# a hidden one, an editor's backup ending in ~) and a profile with autoconnect
# off, which it loads but only connects when somebody asks.
has_wifi_profile() {
    local found
    found=$(as_root find -L /etc/NetworkManager/system-connections /run/NetworkManager/system-connections \
        -maxdepth 1 -type f ! -name '.*' ! -name '*~' -user root ! -perm /077 \
        ! -exec grep -qE '^[[:space:]]*autoconnect[[:space:]]*=[[:space:]]*(false|no|0)[[:space:]]*$' {} \; \
        -exec grep -lE '^[[:space:]]*type[[:space:]]*=[[:space:]]*(wifi|802-11-wireless)[[:space:]]*$' {} + \
        2>/dev/null) || true
    [[ -n "$found" ]]
}

# start_services replaces dhcpcd with NetworkManager, which doesn't read
# wpa_supplicant.conf. A Pi that has only Wi-Fi would go offline there and stay
# offline, so it is refused here: before apt, because installing NetworkManager
# also starts it, before a v1 agent is removed and before the token is spent.
check_network() {
    use_systemd || return 0
    only_on_wifi || return 0
    uses_dhcpcd || return 0
    if has_wifi_profile; then return 0; fi
    die "this Pi is only connected over Wi-Fi, and the install would take it offline.
The installer switches it from dhcpcd to NetworkManager, which has no Wi-Fi
network set up and doesn't read the old settings in wpa_supplicant.conf.

Nothing was changed, and the token was not used. Do one of these:
  - Plug in a network cable, log in over it if you use SSH, and run this again.
    Then set up Wi-Fi with \"Change WiFi\" in the frame's agent panel or with
    'sudo nmtui', and only then unplug the cable.
  - Install Raspberry Pi OS Bookworm or newer, which uses NetworkManager, with
    your Wi-Fi network set in Raspberry Pi Imager. Then run this again.
Running the installer again is safe."
}

# Nobody may be there to answer, and stdin can be this script (curl | bash), so
# apt gets neither a question to ask nor the script to eat. A changed
# configuration file keeps its local version.
apt_get() {
    as_root env DEBIAN_FRONTEND=noninteractive apt-get \
        -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$@" </dev/null
}

install_packages() {
    step "Installing packages..."
    apt_get update -qq
    apt_get install -y --no-install-recommends \
        xorg x11-xserver-utils openbox unclutter network-manager curl ca-certificates
    # Debian and current Raspberry Pi OS call it chromium, older ones
    # chromium-browser.
    if ! apt_get install -y --no-install-recommends chromium; then
        echo "    No chromium package, trying chromium-browser"
        apt_get install -y --no-install-recommends chromium-browser ||
            die "could not install Chromium."
    fi
}

# Downloads the agent for this machine into $WORK and checks it. Nothing has
# been written to the system when this fails.
download_agent() {
    step "Downloading the FrameIT agent (linux/$ARCH)..."
    fetch /api/agents/releases/manifest "$WORK/manifest"

    # No JSON parser on a fresh Pi. The manifest is flat enough for grep: one
    # object without nested braces per platform.
    local entry sha url
    entry=$(tr -d '[:space:]' <"$WORK/manifest" | grep -oE "\"linux/$ARCH\":\{[^{}]*\}") ||
        die "this server has no agent for linux/$ARCH."
    sha=$(grep -oE '"sha256":"[0-9a-f]{64}"' <<<"$entry" | cut -d'"' -f4) ||
        die "the server's release manifest has no checksum for linux/$ARCH."
    url=$(grep -oE '"url":"/[a-zA-Z0-9._/-]+"' <<<"$entry" | cut -d'"' -f4) ||
        die "the server's release manifest has no usable address for linux/$ARCH."

    fetch "$url" "$WORK/frameit-agent"
    (cd "$WORK" && echo "$sha  frameit-agent" | sha256sum -c --status -) ||
        die "the downloaded agent doesn't match the server's checksum. Nothing was installed."
    echo "    sha256 $sha OK"
}

# A v1 install: a Python agent in a venv, with its token in an env file. The
# units, the sudoers file and the kiosk script have the same names in v2 and are
# overwritten later.
remove_legacy() {
    local path found=()
    for path in "$AGENT_DIR"/{venv,agent.py,requirements.txt,agent.secret} "$LEGACY_ENV_FILE"; do
        if [[ -e "$path" || -L "$path" ]]; then found+=("$path"); fi
    done
    [[ ${#found[@]} -gt 0 ]] || return 0
    step "Replacing the old Python agent..."
    if use_systemd; then
        # Not fatal: the restart at the end replaces the old process as well.
        if as_root systemctl stop frameit-agent; then
            echo "    Stopped the old frameit-agent service"
        else
            echo "    Could not stop the old frameit-agent service, carrying on"
        fi
    fi
    for path in "${found[@]}"; do
        as_root rm -rf "$path"
        echo "    Removed $path"
    done
}

install_agent() {
    step "Installing the agent to $AGENT_BIN..."
    as_root install -d -m 0755 -o "$KIOSK_USER" -g "$KIOSK_GROUP" "$AGENT_DIR"
    as_root install -d -m 0700 -o "$KIOSK_USER" -g "$KIOSK_GROUP" "$STATE_DIR"
    # As the kiosk user, see the top. The rename also works while the old
    # agent is running.
    # shellcheck disable=SC2016 # $1 is for the inner shell
    as_kiosk sh -euc 'rm -f "$1.install"; cat >"$1.install"; chmod 0755 "$1.install"; mv -f "$1.install" "$1"' \
        sh "$AGENT_BIN" <"$WORK/frameit-agent"
    as_root install -d -m 0755 -o root -g root "$CONFIG_DIR"
    write_file 0644 "$CONFIG_DIR/config.toml" <<EOF
# Written by the FrameIT installer.
server_url = "$SERVER"
kiosk_user = "$KIOSK_USER"
EOF
}

# A fixed-arity wrapper, so sudo can be granted on one known command instead of
# a wildcard after "nmcli dev wifi connect". The passphrase arrives on stdin and
# goes on to nmcli through a pipe: any local account can read the arguments of
# every process, so it must not be in those, and there is no file to clean up.
# Root can still read it, and NetworkManager stores it (0600) once it works.
install_wifi_helper() {
    step "Installing the WiFi helper..."
    write_file 0755 "$WIFI_HELPER" <<'WIFIEOF'
#!/bin/bash
# FrameIT — connect to a wireless network.
# Usage: frameit-wifi-connect <ssid>   (passphrase read from stdin, may be empty)
# Never put the passphrase in a command's arguments: everybody can read those.
set -euo pipefail
# nmcli replaces what the locale can't show, and SSIDs are compared below.
export LC_ALL=C.UTF-8

SSID="${1:-}"
if [[ -z "$SSID" ]]; then
    echo "usage: $0 <ssid>  (passphrase on stdin)" >&2
    exit 2
fi
if [[ ${#SSID} -gt 32 ]]; then
    echo "SSID exceeds 32 characters" >&2
    exit 2
fi

PSK=""
if [[ ! -t 0 ]]; then
    IFS= read -r PSK || true
fi
# A carriage return would start another line in the passwd-file.
if [[ "$PSK" == *[[:cntrl:]]* ]]; then
    echo "the passphrase contains a control character" >&2
    exit 2
fi

# "nmcli dev wifi connect" takes a passphrase only as an argument, "connection
# up" also from a file. That needs a profile, and the profile needs to know what
# the network uses. NetworkManager picks the same way: WPA3 only without WPA2.
KEY_MGMT=""
SECRET=psk
SECRET_FLAGS=psk-flags
if [[ -n "$PSK" ]]; then
    hex=$(printf %s "$SSID" | od -An -v -tx1 | tr -d ' \n' | tr a-f A-F)
    # Scans first if the last scan is old, for 15 s at most.
    networks=$(nmcli -t -f SSID-HEX,SECURITY,WPA-FLAGS,RSN-FLAGS dev wifi list)
    while IFS=: read -r ssid security flags; do
        [[ "$ssid" == "$hex" ]] || continue
        case " ${flags//:/ } " in
            *" psk "*) KEY_MGMT=wpa-psk ;;
            *" sae "*) KEY_MGMT=sae ;;
            *) if [[ "$security" == WEP ]]; then KEY_MGMT=none SECRET=wep-key0 SECRET_FLAGS=wep-key-flags; fi ;;
        esac
        # Not at an open one: with a passphrase, a protected one is meant.
        [[ -z "$KEY_MGMT" ]] || break
    done <<<"$networks"
fi
if [[ -z "$KEY_MGMT" ]]; then
    # No passphrase, or no use for one. Also a network that isn't there: nmcli
    # says so.
    exec nmcli dev wifi connect "$SSID"
fi

# The profile this network already has, for the other settings in it.
KNOWN=""
while IFS=: read -r uuid type; do
    [[ "$type" == 802-11-wireless ]] || continue
    have=$(nmcli -e no -g 802-11-wireless.ssid,802-11-wireless.mode,802-11-wireless-security.key-mgmt \
        connection show uuid "$uuid") || continue
    case "$SECRET ${have##*$'\n'}" in
        "psk wpa-psk" | "psk sae" | "wep-key0 none") ;;
        *) continue ;;
    esac
    # An unset mode means infrastructure, so an empty one counts too.
    if [[ "${have%$'\n'*}" == "$SSID"$'\n'infrastructure || "${have%$'\n'*}" == "$SSID"$'\n' ]]; then
        KNOWN=$uuid
        break
    fi
done < <(nmcli -t -f UUID,TYPE connection show)

# Try the passphrase on a profile that is only in memory: a copy of the known
# one, or a new one. If it fails, that one goes and the known one still has the
# passphrase it had, so a typo doesn't cost the frame its network.
NEW=""
NMCLI_PID=""
cleanup() {
    if [[ -n "$NMCLI_PID" ]]; then kill "$NMCLI_PID" 2>/dev/null || true; fi
    if [[ -n "$NEW" ]]; then nmcli connection delete uuid "$NEW" &>/dev/null || true; fi
}
trap cleanup EXIT
trap 'exit 143' TERM INT HUP
# Quiet unless it fails: nmcli warns about the two profiles of one name, and the
# agent reports the first line of stderr.
change() {
    local out
    out=$(nmcli connection modify "$@" 2>&1) || {
        grep -v '^Warning: ' <<<"$out" >&2 || true
        exit 1
    }
}
if [[ -n "$KNOWN" ]]; then
    create=(nmcli connection clone --temporary uuid "$KNOWN" "$SSID")
else
    create=(nmcli connection add save no type wifi ifname '*' con-name "$SSID" autoconnect no
        ssid "$SSID" wifi-sec.key-mgmt "$KEY_MGMT")
fi
made=$("${create[@]}" 2>&1) || {
    echo "$made" >&2
    exit 1
}
# "... (<uuid>) successfully added." or "... cloned as <name> (<uuid>)."
[[ "$made" =~ .*\(([0-9a-f-]{36})\) ]] || {
    echo "nmcli did not name the new connection" >&2
    exit 1
}
NEW=${BASH_REMATCH[1]}
if [[ -n "$KNOWN" ]]; then
    # NetworkManager only asks for a passphrase it doesn't have, and keeps the
    # old one when it is set to nothing. "Not saved" (2) does drop it.
    change --temporary uuid "$NEW" connection.autoconnect no \
        wifi-sec.key-mgmt "$KEY_MGMT" "wifi-sec.$SECRET_FLAGS" 2
    change --temporary uuid "$NEW" "wifi-sec.$SECRET_FLAGS" 0
fi

# nmcli reads backslash escapes in this file and trims spaces.
escaped=${PSK//\\/\\\\}
escaped=${escaped// /\\040}
# In the background, because bash handles a signal only after a foreground
# command has ended.
up() { # <uuid> <seconds since the start to be done by>
    local rc=0 left=$(($2 - SECONDS))
    # Never 0: nmcli would not wait at all and report success.
    [[ "$left" -ge 3 ]] || left=3
    nmcli --wait "$left" connection up uuid "$1" \
        passwd-file <(printf '802-11-wireless-security.%s:%s\n' "$SECRET" "$escaped") &
    NMCLI_PID=$!
    wait "$NMCLI_PID" || rc=$?
    NMCLI_PID=""
    return "$rc"
}

# Stores the passphrase in a saved profile. nmcli's editor takes it on stdin, on
# a line of its own because it trims the others. It also keeps a history of its
# input in the home or cache directory, so it gets neither. It always exits with
# 0, hence the look at the result.
store_secret() { # <uuid>
    nmcli connection modify uuid "$1" "wifi-sec.$SECRET_FLAGS" 0 &>/dev/null || return 1
    printf '%s\n' "nmcli save-confirmation no" \
        "set 802-11-wireless-security.key-mgmt $KEY_MGMT" \
        "set 802-11-wireless-security.$SECRET" "$PSK" "save persistent" quit |
        HOME=/dev/null XDG_CACHE_HOME=/dev/null nmcli connection edit uuid "$1" &>/dev/null || return 1
    [[ "$(nmcli -s -e no -g "802-11-wireless-security.$SECRET" connection show uuid "$1")" == "$PSK" ]]
}

# nmcli offers a wrong passphrase until its time is up, and then only mentions
# the time. One that can't be right is "not provided". The agent shows the first
# line of this. It gives the helper 45 s.
exec 3> >(sed -e 's/^Error: Timeout expired.*/Error: could not connect in time. Is the passphrase right?/' \
    -e 's/^Error: .*Secrets were required, but not provided.*/Error: the passphrase was not accepted/' >&2)
SED_PID=$!
rc=0
up "$NEW" 35 2>&3 3>&- || rc=$?
exec 3>&-
wait "$SED_PID" || true
[[ "$rc" -eq 0 ]] || exit "$rc"

# It works. Update the known profile in place: on Raspberry Pi OS it can belong
# to netplan, where deleting it takes the copy along.
if [[ -n "$KNOWN" ]] && store_secret "$KNOWN"; then
    up "$KNOWN" 42 >/dev/null || rc=$?
    exit "$rc"
fi
# A new network (or a profile that can't be changed, which then stays beside
# this one). "modify" also writes it to disk, passphrase included.
change uuid "$NEW" connection.autoconnect yes
NEW=""
WIFIEOF
}

# The sudo commands of the agent's own table (crates/frameit-agent/src/exec.rs),
# argument for argument. Checked under a name sudo ignores (it skips files with
# a dot in sudoers.d): a broken file under the real name could disable sudo,
# and with it the command that removes the file.
install_sudoers() {
    step "Writing the sudo rules for '$KIOSK_USER'..."
    local staged="$SUDOERS_FILE.check"
    write_file 0644 "$APT_ENV_FILE" <<'EOF'
# Written by the FrameIT installer. sudo gives this to apt-get.
DEBIAN_FRONTEND=noninteractive
EOF
    write_file 0440 "$staged" <<EOF
# FrameIT agent: what $KIOSK_USER may run as root.
# Written by the FrameIT installer. Do not edit; running it again replaces this.

# The agent runs under systemd, without a terminal.
Defaults:$KIOSK_USER !requiretty
# apt needs DEBIAN_FRONTEND, or an upgrade can stop at a question nobody sees.
# The value comes from a file only root can write. Never use env_keep for it:
# debconf runs the value as Perl code, so $KIOSK_USER could become root.
Defaults!/usr/bin/apt-get env_file=$APT_ENV_FILE

$KIOSK_USER ALL=(root) NOPASSWD: /sbin/reboot ""
$KIOSK_USER ALL=(root) NOPASSWD: /usr/bin/apt-get update
$KIOSK_USER ALL=(root) NOPASSWD: /usr/bin/apt-get -o Dpkg\:\:Options\:\:\=--force-confdef -o Dpkg\:\:Options\:\:\=--force-confold upgrade -y
$KIOSK_USER ALL=(root) NOPASSWD: /usr/bin/systemctl restart frameit-ui
$KIOSK_USER ALL=(root) NOPASSWD: /usr/bin/systemctl restart frameit-agent
$KIOSK_USER ALL=(root) NOPASSWD: $WIFI_HELPER *
EOF
    if ! as_root visudo -c -f "$staged" >/dev/null; then
        as_root rm -f "$staged"
        die "the generated sudo rules failed validation and were removed."
    fi
    as_root mv -f "$staged" "$SUDOERS_FILE"
}

install_services() {
    step "Installing the kiosk script and the services..."
    as_root usermod -a -G tty,video,input "$KIOSK_USER"

    write_file 0755 "$KIOSK_SCRIPT" <<'KIOSKEOF'
#!/bin/bash
# FrameIT kiosk: the X session that frameit-ui.service starts.
# Written by the FrameIT installer.
set -u
export DISPLAY=:0
URL_FILE=/var/lib/frameit-agent/kiosk-url

xset s off
xset -dpms
xset s noblank

unclutter -idle 1 -root &

openbox &
sleep 1

# The agent writes this file once the server has welcomed it. On first boot
# that can be after X is up. If it takes longer, systemd starts this again.
for ((i = 0; i < 60; i++)); do
    [[ -s "$URL_FILE" ]] && break
    sleep 1
done
url=""
[[ -r "$URL_FILE" ]] && IFS= read -r url <"$URL_FILE"
if [[ ! "$url" =~ ^https?:// ]]; then
    echo "no kiosk URL in $URL_FILE; is frameit-agent running and enrolled?" >&2
    exit 1
fi

browser=$(command -v chromium || command -v chromium-browser) || {
    echo "Chromium is not installed" >&2
    exit 1
}
exec "$browser" \
    --kiosk \
    --noerrdialogs \
    --disable-infobars \
    --disable-session-crashed-bubble \
    --no-first-run \
    --disable-translate \
    --autoplay-policy=no-user-gesture-required \
    --disable-features=Translate \
    "$url"
KIOSKEOF

    write_file 0644 "$AGENT_SERVICE" <<EOF
[Unit]
Description=FrameIT Agent
After=network-online.target
Wants=network-online.target

[Service]
User=$KIOSK_USER
ExecStart=$AGENT_BIN run
Restart=always
RestartSec=10
PrivateTmp=yes
# Two settings are left out on purpose:
# - ProtectSystem: apt runs as a child of the agent and would find /usr and
#   /etc read-only, even under sudo. The agent's own user can't write there.
# - NoNewPrivileges: it would stop the agent from using sudo.
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF

    write_file 0644 "$UI_SERVICE" <<EOF
[Unit]
Description=FrameIT Kiosk UI
After=frameit-agent.service systemd-user-sessions.service
Conflicts=getty@tty1.service

[Service]
User=$KIOSK_USER
TTYPath=/dev/tty1
StandardInput=tty
PAMName=login
UtmpIdentifier=tty1
UtmpMode=user
ExecStart=/usr/bin/xinit $KIOSK_SCRIPT -- /usr/bin/X :0 vt1 -nocursor -nolisten tcp
Restart=always
RestartSec=5
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF
}

enroll() {
    step "Enrolling this frame with $SERVER..."
    as_kiosk "$AGENT_BIN" enroll --server "$SERVER" --token "$TOKEN" ||
        die "enrollment failed. A token works once and for 24 hours: create a new one in the admin panel and run this again."
    # From an earlier enrollment, maybe with another server or user. The agent
    # writes the new one as soon as it connects, and the kiosk waits for it.
    as_kiosk rm -f "$STATE_DIR/kiosk-url"
}

start_services() {
    if ! use_systemd; then
        step "FRAMEIT_INSTALL_NO_SYSTEMD=1: services not enabled or started."
        return
    fi
    step "Starting the services..."
    # nmcli needs NetworkManager; Raspberry Pi OS before Bookworm runs dhcpcd.
    # Only now, because the switch interrupts the network. check_network has
    # refused a Pi that has only Wi-Fi and no profile for it.
    if uses_dhcpcd; then
        echo "    Switching from dhcpcd to NetworkManager"
        as_root systemctl disable --now dhcpcd || true
    fi
    as_root systemctl enable --now NetworkManager || true
    as_root systemctl daemon-reload
    as_root systemctl enable frameit-agent frameit-ui
    # restart, not start: on a second run both are already running.
    as_root systemctl restart frameit-agent
    as_root systemctl restart frameit-ui
}

main() {
    # A root shell from plain `su` can lack the sbin directories.
    PATH="$PATH:/usr/sbin:/sbin"
    parse_args "$@"
    detect_arch
    check_system
    check_network
    WORK=$(mktemp -d)
    trap 'rm -rf "$WORK"' EXIT

    install_packages
    download_agent
    remove_legacy
    install_agent
    install_wifi_helper
    install_sudoers
    install_services
    enroll
    start_services

    echo
    step "FrameIT is installed."
    echo "    Server:     $SERVER"
    echo "    Kiosk user: $KIOSK_USER"
    echo "    Agent:      systemctl status frameit-agent"
    echo "    Kiosk:      systemctl status frameit-ui"
}

# Last, so a download that was cut short defines functions and runs nothing.
main "$@"
