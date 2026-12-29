#!/bin/sh
# Fetch the pinned packaging tools into the folder given.
set -eu
mkdir -p "$1"
cd "$1"
fetch() {
  test -f "$1" || curl -sSLf --retry 3 -o "$1" "$2"
  echo "$3  $1" | sha256sum -c --quiet -
  chmod +x "$1"
}
gh=https://github.com
fetch linuxdeploy "$gh/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage" \
  c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
fetch linuxdeploy-plugin-qt "$gh/linuxdeploy/linuxdeploy-plugin-qt/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-qt-x86_64.AppImage" \
  15106be885c1c48a021198e7e1e9a48ce9d02a86dd0a1848f00bdbf3c1c92724
fetch appimagetool "$gh/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage" \
  ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch runtime "$gh/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64" \
  2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
fetch nfpm.tar.gz "$gh/goreleaser/nfpm/releases/download/v2.49.2/nfpm_2.49.2_Linux_x86_64.tar.gz" \
  494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15
tar -xzf nfpm.tar.gz nfpm
# Mumble needs CMake 3.23; Ubuntu 22.04 has 3.22.
fetch cmake.tar.gz "$gh/Kitware/CMake/releases/download/v3.31.8/cmake-3.31.8-linux-x86_64.tar.gz" 630615d8e98ac33eba7fbe472626dff5c899c85af3c024585ae109166a6909d0
rm -rf cmake
mkdir cmake
tar -xzf cmake.tar.gz -C cmake --strip-components=1
fetch rustup-init https://static.rust-lang.org/rustup/archive/1.28.2/x86_64-unknown-linux-gnu/rustup-init \
  20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c
