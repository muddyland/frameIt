#!/bin/bash
# Runs inside each fake Pi (debian:trixie) of the end-to-end test (ci/e2e.yml
# via ci/e2e_test.sh): the machine the real installer meets.
#
#   E2E_MODE=main|conf|wifi  SERVER_BASE=<url>  FRAMEIT_TOKEN=<token>
#
# Real: sudo, visudo, the installer, the enrollment. Stubbed, logging every
# argv and printing canned output: apt-get, systemctl, xset, nmcli, reboot.
# sudo is not stubbed: its rules are part of what is tested, as in
# ci/installer_test.sh. The agent is started by the test afterwards.
#
# main: the stubs stay; this is the Pi the API checks run against.
# conf: keeps the real apt-get (restored after the installer) and builds a
#       local apt repository: a package with a conffile, modified locally,
#       and an upgrade whose conffile changed. apt.upgrade must keep both.
# wifi: replaces the installed WiFi helper with one that records its root pid
#       and then sleeps, so wifi.connect can be watched timing out.
set -Eeuo pipefail

MODE=${E2E_MODE:?E2E_MODE is required}
SERVER=${SERVER_BASE:?SERVER_BASE is required}
ENROLL=${FRAMEIT_TOKEN:-}
[[ -n $ENROLL ]] || { echo "FRAMEIT_TOKEN is required" >&2; exit 2; }
trap 'echo "line $LINENO: exit $?" >&2' ERR

# ── the machine ──────────────────────────────────────────────────────────────
apt-get update -qq >/dev/null
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    sudo curl ca-certificates procps >/dev/null 2>&1
# On a Pi, udev's package has created this one; here apt-get is real at first.
groupadd -f --system input
useradd -m pi

# ── the stubs ────────────────────────────────────────────────────────────────
mkdir -p /stub
: >/tmp/e2e-calls
cat >/stub/stub <<'EOF'
#!/bin/bash
name=$(basename "$0")
line="$name"
for a in "$@"; do line+=" [$a]"; done
echo "$line" >>/tmp/e2e-calls
echo "$line"
case "$name" in
    apt-get)
        echo "E2E-APT-STUB $*"
        echo "Reading package lists... Done"
        ;;
    xset)
        # A state the `q` answer follows, so display.set can be checked.
        case "$1 $3" in
            "dpms on") echo on >/tmp/e2e-xset-state ;;
            "dpms off") echo off >/tmp/e2e-xset-state ;;
        esac
        case "$1" in
            q)
                if [[ -r /tmp/e2e-xset-state ]] && [[ $(cat /tmp/e2e-xset-state) == on ]]; then
                    echo "DPMS is Enabled"
                    echo "  Monitor is On"
                else
                    echo "DPMS is Enabled"
                    echo "  Monitor is Off"
                fi
                ;;
        esac
        ;;
esac
exit 0
EOF
chmod 0755 /stub/stub
if [[ "$MODE" == conf ]]; then
    # The installer must not pull xorg and Chromium; the conffile test needs
    # the real apt-get back afterwards.
    cp /usr/bin/apt-get /usr/local/bin/apt-get-real
fi
for p in /usr/bin/apt-get /usr/bin/systemctl /usr/bin/nmcli /usr/bin/xset /sbin/reboot; do
    rm -f "$p"
    cp /stub/stub "$p"
done

# ── the real installer ───────────────────────────────────────────────────────
curl -fsS "$SERVER/install.sh" -o /tmp/install.sh
FRAMEIT_INSTALL_NO_SYSTEMD=1 bash /tmp/install.sh --server "$SERVER" --token "$ENROLL"

if [[ "$MODE" == conf ]]; then
    mv /usr/local/bin/apt-get-real /usr/bin/apt-get
    # ── the local apt repository, with a conffile on both sides ─────────────
    mkdir -p /repo /pkg/DEBIAN /pkg/etc
    # dpkg-deb refuses a control directory outside 0755..0775, and the
    # container's umask is not ours to promise.
    chmod 0755 /repo /pkg /pkg/DEBIAN /pkg/etc
    # dpkg only spares a modified file across an upgrade when the package
    # lists it in DEBIAN/conffiles; without that it is an ordinary file and
    # the upgrade always overwrites it. The file stays in /pkg, so version 2
    # lists it too.
    printf '/etc/frameit-conf-test.conf\n' >/pkg/DEBIAN/conffiles
    printf 'local = original\n' >/pkg/etc/frameit-conf-test.conf
    cat >/pkg/DEBIAN/control <<'CTLEOF'
Package: frameit-conf-test
Version: 1
Architecture: all
Maintainer: FrameIT e2e <e2e@example.invalid>
Description: conffile test package
CTLEOF
    dpkg-deb -b /pkg /repo/frameit-conf-test_1_all.deb
    dpkg -i /repo/frameit-conf-test_1_all.deb
    printf 'local = kept-by-pi\n' >/etc/frameit-conf-test.conf
    printf 'remote = changed\n' >/pkg/etc/frameit-conf-test.conf
    sed -i 's/^Version: 1$/Version: 2/' /pkg/DEBIAN/control
    dpkg-deb -b /pkg /repo/frameit-conf-test_2_all.deb
    # A flat Packages file is enough for a file:// repository.
    : >/repo/Packages
    for deb in frameit-conf-test_1_all.deb frameit-conf-test_2_all.deb; do
        ver=${deb#frameit-conf-test_}
        ver=${ver%_all.deb}
        {
            echo "Package: frameit-conf-test"
            echo "Version: $ver"
            echo "Architecture: all"
            echo "Maintainer: FrameIT e2e <e2e@example.invalid>"
            echo "Filename: ./$deb"
            echo "Size: $(stat -c%s "/repo/$deb")"
            echo "SHA256: $(sha256sum "/repo/$deb" | cut -d' ' -f1)"
            echo "Description: conffile test package"
        } >>/repo/Packages
    done
    echo 'deb [trusted=yes] file:/repo ./' >/etc/apt/sources.list.d/e2e.list
    apt-get update -qq
elif [[ "$MODE" == wifi ]]; then
    # The helper the sudo rules grant: records its root pid, then never ends.
    cat >/usr/local/sbin/frameit-wifi-connect <<'WIFIEOF'
#!/bin/bash
echo $$ >/run/frameit-wifi-pid
exec sleep 300
WIFIEOF
    chmod 0755 /usr/local/sbin/frameit-wifi-connect
fi