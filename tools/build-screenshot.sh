#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build as the normal user; never install packages, invoke sudo or start a service.
set -euo pipefail
repo_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
case "${1-}" in
    '') install=no ;;
    --install) install=yes ;;
    --help) printf '%s\n' 'Usage: tools/build-screenshot.sh [--install]' \
        'Build/test the locked Rust source; --install backs up and atomically installs user helpers.'; exit 0 ;;
    *) printf '%s\n' 'Unknown option; use --help.' >&2; exit 2 ;;
esac
[[ $# -le 1 ]] || exit 2
[[ $EUID -ne 0 ]] || { printf '%s\n' 'Run as your normal desktop user, never root.' >&2; exit 2; }
for tool in cargo pkg-config python; do
    command -v "$tool" >/dev/null || { printf '%s\n' "Missing $tool; review official build prerequisites with an agent." >&2; exit 2; }
done
pkg-config --exists 'gtk4 >= 4.12' 'gtk4-layer-shell-0 >= 1.0' || {
    printf '%s\n' 'GTK4 / GTK4 Layer Shell development libraries are missing; no packages were changed.' >&2; exit 2;
}
manifest=$repo_dir/apps/hypr-screenshot/Cargo.toml
# Avoid a machine-wide Cargo config change or parallel compiler memory spikes.
CARGO_TARGET_DIR="$repo_dir/apps/hypr-screenshot/target" CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path "$manifest"
CARGO_TARGET_DIR="$repo_dir/apps/hypr-screenshot/target" CARGO_BUILD_JOBS=1 cargo build --locked --release --manifest-path "$manifest"
if [[ $install == yes ]]; then
    python "$repo_dir/tools/install_screenshot.py" --binary "$repo_dir/apps/hypr-screenshot/target/release/hypr-screenshot-rs"
else
    printf '%s\n' 'Built successfully. No desktop files changed. Use --install for a backed-up user deployment.'
fi
