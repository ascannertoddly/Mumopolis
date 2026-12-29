#!/bin/sh
# INS-10 to INS-13: build the Linux client, server and agent once, then make the
# AppImage, .deb, .rpm and pacman packages from that one build.
#
# Run from the repository root on Ubuntu 22.04, after deps.sh:
#   installer/linux/build.sh 0.1.0 [more cmake options]
set -eu
version=${1:?usage: build.sh <version> [cmake options]}
shift
root=$(cd "$(dirname "$0")/../.." && pwd)
here=$root/installer/linux
work=$root/build/linux
tools=$work/tools
stage=$work/AppDir
out=$work/out

sh "$here/tools.sh" "$tools"
export APPIMAGE_EXTRACT_AND_RUN=1
PATH=$tools/cmake/bin:$PATH

if ! command -v cargo >/dev/null; then
  "$tools/rustup-init" -y -q --profile minimal --default-toolchain none --no-modify-path
  PATH=$HOME/.cargo/bin:$PATH
fi

# Mumble needs C++20 that 22.04's default GCC 11 lacks. GCC 12's runtime is
# already part of 22.04, so this does not raise what a user needs.
export CC=gcc-12 CXX=g++-12

# The plugin path compiled in is our own, never one an installed Mumble uses
# (INS-9). The options match the Windows build.
cmake -S "$root/mumble" -B "$work/mumble" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX=/opt/mumopolis -DMUMBLE_INSTALL_PLUGINDIR:STRING=bin/plugins \
  -DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache \
  -Dice=OFF -Dzeroconf=OFF -Doverlay=OFF -Doverlay-xcompile=OFF -Dg15=OFF -Dtests=OFF \
  -Denable-mysql=OFF -Denable-postgresql=OFF "$@"
cmake --build "$work/mumble"
(cd "$root/agent" && cargo build --locked --release -p mumo-agent)

rm -rf "$stage" "$out"
mkdir -p "$stage/usr/bin/plugins" "$stage/usr/share/licenses" "$out"
# INS-8: our own program name, so that it is not taken for an installed Mumble's.
cp "$work/mumble/mumble" "$stage/usr/bin/mumopolis"
cp "$work/mumble/mumble-server" "$root/agent/target/release/mumo-agent" "$stage/usr/bin/"
cp "$work/mumble"/plugins/*.so "$stage/usr/bin/plugins/"
cp "$root/mumble/icons/mumopolis.svg" "$work/mumopolis.svg"

# linuxdeploy's Qt plugin leaves these out, and without them no window opens
# on a Wayland desktop.
wayland=
for kind in wayland-decoration-client wayland-graphics-integration-client wayland-shell-integration; do
  mkdir -p "$stage/usr/plugins/$kind"
  cp /usr/lib/x86_64-linux-gnu/qt6/plugins/$kind/*.so "$stage/usr/plugins/$kind/"
  wayland="$wayland --deploy-deps-only $stage/usr/plugins/$kind"
done

# Copy in Qt and the other libraries, leaving out the ones every desktop has
# (glibc, OpenGL, X11, ALSA). The offscreen platform is for the start test.
# OpenSSL stays the system's too: Qt loads that one whatever we carry, and two
# copies in one program broke every connection on Debian 12.
# $wayland is a list of options, so it is split into words on purpose.
# shellcheck disable=SC2086
QMAKE=/usr/bin/qmake6 \
EXTRA_PLATFORM_PLUGINS="libqoffscreen.so;libqwayland-generic.so;libqwayland-egl.so" \
  "$tools/linuxdeploy" --appdir "$stage" \
    --exclude-library 'libssl.so*' --exclude-library 'libcrypto.so*' \
    --executable "$stage/usr/bin/mumopolis" \
    --executable "$stage/usr/bin/mumble-server" \
    --executable "$stage/usr/bin/mumo-agent" \
    --deploy-deps-only "$stage/usr/bin/plugins" $wayland \
    --desktop-file "$here/io.github.ascannertoddly.mumopolis.desktop" \
    --icon-file "$work/mumopolis.svg" \
    --plugin qt

for library in libssl.so.3 libcrypto.so.3; do
  if test -e "$stage/usr/lib/$library"; then
    echo "$library was copied in; it must come from the system" >&2
    exit 1
  fi
done

# INS-7: what is inside, with versions and licenses.
licenses=$stage/usr/share/licenses/mumopolis
mkdir -p "$licenses"
cp "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.md" "$licenses/"
cp "$root/mumble/LICENSE" "$licenses/Mumble-LICENSE.txt"
cp -r "$root/mumble/3rdPartyLicenses/." "$licenses/"
cp "$root/mumble/3rdparty/rnnoise-src/COPYING" "$licenses/rnnoise_license.txt"
cp "$root/mumble/3rdparty/speexdsp/COPYING" "$licenses/speexdsp_license.txt"
python3 -I "$here/dependencies.py" "$stage" "$root/agent/Cargo.toml" "$licenses" "$work/mumble"

appimage=$out/Mumopolis-$version-x86_64.AppImage
ARCH=x86_64 "$tools/appimagetool" --no-appstream --runtime-file "$tools/runtime" "$stage" "$appimage"

# The other three hold the same files under /opt/mumopolis.
for packager in deb rpm archlinux; do
  (cd "$root" && VERSION=$version "$tools/nfpm" package --config "$here/nfpm.yaml" \
    --packager "$packager" --target "$out/")
done

# INS-5: the download page shows these.
(cd "$out" && sha256sum -- * >SHA256SUMS)
ls -l "$out"
