#!/bin/sh
set -eu
umask 022

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
target_dir=${CARGO_TARGET_DIR:-"$root/target"}
case "$target_dir" in
    /*) ;;
    *) target_dir="$root/$target_dir" ;;
esac

CARGO_TARGET_DIR="$target_dir" cargo build --locked --release --manifest-path "$root/Cargo.toml" --bin clipboard --bin clipboardd

stage="$root/packaging/debian/linux-clipboard-manager"
if [ -e "$stage" ] || [ -L "$stage" ]; then
    printf '%s\n' "refusing to overwrite existing package staging directory: $stage" >&2
    exit 1
fi
mkdir -p "$stage"
trap 'rm -rf -- "$stage"' EXIT HUP INT TERM
mkdir -p \
    "$stage/DEBIAN" \
    "$stage/usr/bin" \
    "$stage/usr/lib/systemd/user" \
    "$stage/usr/share/applications" \
    "$stage/usr/share/doc/linux-clipboard-manager"
install -m 0755 "$target_dir/release/clipboard" "$stage/usr/bin/clipboard"
install -m 0755 "$target_dir/release/clipboardd" "$stage/usr/bin/clipboardd"
install -m 0644 "$root/packaging/systemd/clipboardd.service" "$stage/usr/lib/systemd/user/clipboardd.service"
install -m 0644 "$root/packaging/desktop/clipboard.desktop" "$stage/usr/share/applications/clipboard.desktop"
install -m 0644 "$root/README.md" "$stage/usr/share/doc/linux-clipboard-manager/README.md"
install -m 0644 "$root/docs/desktop-integration.md" "$stage/usr/share/doc/linux-clipboard-manager/desktop-integration.md"
install -m 0644 "$root/ARCHITECTURE.md" "$stage/usr/share/doc/linux-clipboard-manager/ARCHITECTURE.md"
gzip -n -9 -c "$root/packaging/debian/changelog" > "$stage/usr/share/doc/linux-clipboard-manager/changelog.Debian.gz"

version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
architecture=$(dpkg --print-architecture)
shlib_output=$(cd "$root/packaging" && dpkg-shlibdeps -O -e "debian/linux-clipboard-manager/usr/bin/clipboardd" -e "debian/linux-clipboard-manager/usr/bin/clipboard")
dependencies=$(printf '%s\n' "$shlib_output" | sed -n 's/^shlibs:Depends=//p')
if [ -z "$version" ] || [ -z "$architecture" ] || [ -z "$dependencies" ]; then
    printf '%s\n' "cannot resolve package version, architecture, or shared-library dependencies" >&2
    exit 1
fi
printf '%s\n' \
    "Package: linux-clipboard-manager" \
    "Version: ${version}-1" \
    "Architecture: ${architecture}" \
    "Section: utils" \
    "Priority: optional" \
    "Maintainer: Linux Clipboard Manager Contributors <maintainers@example.invalid>" \
    "Depends: ${dependencies}, systemd" \
    "Description: native local-first text clipboard history" \
    " Native GTK clipboard history; the GTK-free daemon stores text locally in SQLite." \
    > "$stage/DEBIAN/control"

output_directory="$target_dir/debian-packages"
mkdir -p "$output_directory"
dpkg-deb --build --root-owner-group "$stage" \
    "$output_directory/linux-clipboard-manager_${version}-1_${architecture}.deb"