#!/usr/bin/env bash
set -euo pipefail

version=$1
platform=$2
output=$3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

case "$platform" in
  linux-*)
    install -Dm755 target/release/cubecli "$work/root/usr/bin/cubecli"
    mkdir "$work/root/DEBIAN"
    cat > "$work/root/DEBIAN/control" <<EOF
Package: cubecli
Version: $version
Architecture: $(dpkg --print-architecture)
Maintainer: CodeFlusher
Depends: libc6, libgcc-s1
Description: Create, configure, run, and maintain Minecraft servers
EOF
    dpkg-deb --build --root-owner-group "$work/root" "$output.deb"
    dpkg-deb -x "$output.deb" "$work/extracted"
    binary="$work/extracted/usr/bin/cubecli"
    ;;
  macos-*)
    mkdir "$work/root"
    install -m 755 target/release/cubecli "$work/root/cubecli"
    pkgbuild --root "$work/root" --identifier me.codeflusher.cubecli \
      --version "$version" --install-location /usr/local/bin "$output.pkg"
    pkgutil --expand-full "$output.pkg" "$work/extracted"
    binary=$(find "$work/extracted" -type f -name cubecli)
    ;;
  *)
    echo "Unsupported platform: $platform" >&2
    exit 1
    ;;
esac

[[ $("$binary" --version) == "cubecli $version" ]]
