# On-demand Rust screenshot tool

The reference laptop uses **Rust + GTK4 + Cairo**. Python remains a working
fallback and recovery point. Both use the same Noctalia wallpaper palette.

| Stage | Controls |
| --- | --- |
| Capture | Print / Super+Shift+S; drag to crop, F full screen, Esc cancel |
| Preview | C copies, Enter saves/copies, O copies English OCR text, E edits |
| Editor | P pen, A arrow, R rectangle, B soft blur, X opaque black cover |
| Editing | Color/width menus, Ctrl+Z undo, Enter applies, Esc discards edits |

Apply returns to preview; it does not immediately save/copy. Edits are flattened
into the original-resolution PNG. Blur is cosmetic; use Cover to replace sensitive
pixels. Undo holds up to 20 patches within 64 MiB; older steps are evicted.
Coordinates account for fractional scaling and editor letterboxing. One unrotated
output is supported; use Noctalia's native capture for other display layouts.

## Build and installation

The desktop installer distributes the launcher and Python fallback. It does
**not** silently install a compiler or start a networked Cargo build. To select
the native implementation after the reviewed desktop installation:

```sh
./tools/build-screenshot.sh --install
```

Requirements: Rust/Cargo 1.93+, a C linker, pkg-config, GTK4 4.12+ and GTK4 Layer
Shell 1.0+ development libraries. Review missing prerequisites using official
distribution packages; do not bypass package safety gates. Cargo may download
dependencies pinned by the committed checksummed lockfile. Compiled binaries and
build caches are excluded from Git; build on the destination machine.

The script runs tests and a locked release build with one compiler job. With
`--install`, it backs up and atomically installs three **user** helpers, printing
private recovery instructions. Without that flag, it only builds/tests. It never
invokes sudo, changes packages/services, changes keybinds or restarts the desktop.
The launcher prefers the native executable when installed and otherwise starts
Python. Screenshot invocation never compiles code or checks for updates.

The printed recovery script validates every installed/original hash before
restoring the previous helpers. Later edits cause refusal. Close any screenshot
overlay before rollback; no logout/restart is needed.

## Resource behavior

The tool starts only on invocation and exits after copy/save/cancel. Its own
process uses `GSK_RENDERER=cairo`; system/compositor/GPU settings stay untouched.
Drawing and blur consume CPU/image memory while used, not as a continuous desktop
effect. A bounded, validated palette is read once at startup, with neutral
fallback and no watcher. No autostart, tray daemon or background service is added.

Tesseract starts only on O, with one OpenMP thread, nice 10 and an independent
20-second timeout. Normal close or SIGTERM/SIGINT cancels/reaps the owned OCR
group and removes private temporary captures/text. SIGKILL/power loss cannot run
application cleanup; the independent engine timeout remains a fallback. Normal
`wl-copy` ownership/history can persist to serve copied content; it is not OCR.

Rust alone does not prove better battery life. GTK, image buffers and OCR still
consume resources while used. No matched Python/Rust battery benchmark is claimed.

## Checks

```sh
cargo test --locked --manifest-path apps/hypr-screenshot/Cargo.toml
cargo fmt --manifest-path apps/hypr-screenshot/Cargo.toml -- --check
python -m unittest discover -s tests -v
```

Native tests cover image edits/undo, memory limits, coordinates, PNG output,
palette validation and scoped cancellation. Ubuntu CI runs the core with
`--no-default-features`; the reference host also builds/links the GTK UI.

For an explicit synthetic Wayland test, close the screenshot overlay first:

```sh
apps/hypr-screenshot/target/release/hypr-screenshot-rs --self-test /absolute/path/to/synthetic-1920x1080.png /absolute/path/to/new-test-output
```

This briefly displays synthetic input and exercises crop, editor, keys,
copy/save routing and real English OCR. Only synthetic artifacts enter the new
output directory; the real desktop/clipboard are untouched. Physical-key
acceptance and hardware power measurements remain separate checks.
