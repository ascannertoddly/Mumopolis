#!/bin/sh
# INS-13: install one of the packages on a clean system, start every program
# and every window, host a group and join it. Run as root in a throwaway
# container (it leaves its temporary files), from the repository root:
#   installer/linux/test-install.sh build/linux/out/mumopolis_0.1.0-1_amd64.deb
# An AppImage is unpacked and run in place, as containers have no FUSE.
set -eu
package=$(realpath "$1")
root=$(cd "$(dirname "$0")/../.." && pwd)

# Python runs the stand-in host; PulseAudio's library is what nearly every
# desktop plays sound through.
if command -v apt-get >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  set -- python3 libpulse0
  case $package in
    *.deb) apt-get install -y -qq "$package" "$@" >/dev/null ;;
    # A desktop has these already, which an AppImage relies on.
    *) apt-get install -y -qq "$@" libasound2-dev libegl1 libgl1 libopengl0 libfontconfig1 \
      libharfbuzz0b libx11-xcb1 libsm6 libwayland-client0 libdbus-1-3 >/dev/null ;;
  esac
elif command -v dnf >/dev/null; then
  dnf install -y -q "$package" python3 pulseaudio-libs findutils >/dev/null
elif command -v zypper >/dev/null; then
  zypper -q --non-interactive install --allow-unsigned-rpm "$package" python3 libpulse0 findutils >/dev/null
elif command -v pacman >/dev/null; then
  pacman -Syu --noconfirm -q python libpulse >/dev/null
  pacman -U --noconfirm "$package" >/dev/null
fi

work=$(mktemp -d)
# When a run fails, say what the voice server saw. It only ever talks to this
# machine here, and logs neither chat nor passwords.
# (status is set inside the trap itself.)
# shellcheck disable=SC2154
trap 'status=$?; test "$status" = 0 || find "$work" -name server.log -exec tail -v -n 30 {} +; exit "$status"' EXIT
case $package in
  *.AppImage)
    (cd "$work" && "$package" --appimage-extract >/dev/null)
    app=$work/squashfs-root/usr
    client=$work/squashfs-root/AppRun
    ;;
  *)
    app=/opt/mumopolis
    client=mumopolis
    test -f /usr/share/applications/io.github.ascannertoddly.mumopolis.desktop
    ;;
esac

# Nothing is missing, including what the system's sound libraries need when
# they meet the copies we carry.
missing=$(find "$app" -type f \( -name '*.so*' -o -name 'mum*' \) -exec ldd {} + 2>&1 | grep "not found" || true)
for sound in $(ldconfig -p | grep -E 'libpulse\.so\.0|libpipewire-0\.3\.so\.0' | grep x86-64 | sed 's/.*=> //'); do
  missing=$missing$(LD_LIBRARY_PATH=$app/lib ldd -r "$sound" 2>&1 | grep -E "not found|undefined symbol" || true)
done
if test -n "$missing"; then
  echo "$missing" | sort -u
  exit 1
fi

# One OpenSSL only: the plain names lead Qt to the one we are linked to.
test "$(readlink -f "$app/lib/libssl.so")" = "$(readlink -f "$app/lib/libssl.so.3")"
test "$(readlink -f "$app/lib/libcrypto.so")" = "$(readlink -f "$app/lib/libcrypto.so.3")"

"$app/bin/mumble-server" --version
"$app/bin/mumo-agent" --version

export HOME="$work/home" XDG_RUNTIME_DIR="$work/run" QT_QPA_PLATFORM=offscreen
# And why a TLS connection to it failed, if one did.
export QT_LOGGING_RULES="qt.tlsbackend.*=true;qt.network.ssl*=true"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

echo "every window"
MUMOPOLIS_CHECK_DIALOGS=1 timeout 120 "$client" -m

echo "every window while hosting"
MUMOPOLIS_CHECK_DIALOGS=connected timeout 120 "$client" -m

echo "every window as a joined member"
python3 -I "$root/tests/dialog_host.py" "$app/bin/mumo-agent" "$app/bin/mumble-server" \
  "$work/host" "$work/invite" &
host=$!
for _ in $(seq 30); do test -s "$work/invite" && break; sleep 1; done
MUMOPOLIS_CHECK_DIALOGS=connected MUMOPOLIS_CHECK_INVITE="$(cat "$work/invite")" \
  MUMOPOLIS_DATA="$work/member" timeout 120 "$client" -m
kill "$host"
# Those runs drew nowhere. Where this is an apt system, also open every window
# on a real X server and on a Wayland compositor, installed only now so that
# they cannot supply something the package forgot to ask for.
if command -v apt-get >/dev/null; then
  apt-get install -y -qq xvfb xauth weston >/dev/null
  echo "every window on X11"
  QT_QPA_PLATFORM=xcb MUMOPOLIS_CHECK_DIALOGS=1 timeout 120 xvfb-run -a "$client" -m
  echo "every window on Wayland"
  # Without a graphics card it draws in software; older versions say so differently.
  software=--use-pixman
  if weston --help 2>&1 | grep -q -e '--renderer='; then software=--renderer=pixman; fi
  weston --backend=headless-backend.so "$software" --socket=wayland-test >"$work/weston.log" 2>&1 &
  compositor=$!
  for _ in $(seq 30); do test -S "$XDG_RUNTIME_DIR/wayland-test" && break; sleep 1; done
  WAYLAND_DISPLAY=wayland-test QT_QPA_PLATFORM=wayland MUMOPOLIS_CHECK_DIALOGS=1 timeout 120 "$client" -m
  kill "$compositor"
fi
echo "OK: $(basename "$package")"
