#!/bin/sh
# Builds Touchveil, installs it for the current user and sets up the permissions.
# The daemon then runs as a systemd user service; the overlay is started as an app
# (application menu, icon in the tray).
#
#   ./install.sh              install or update
#   ./install.sh --uninstall  remove again (the config is kept)
#
# PREFIX (default ~/.local) sets where the programs go.
set -eu

cd "$(dirname "$0")"
PREFIX=${PREFIX:-$HOME/.local}
BIN=$PREFIX/bin
CONFIG=${XDG_CONFIG_HOME:-$HOME/.config}/touchveil/config.toml
RULE=/etc/udev/rules.d/70-touchveil.rules
MODULES=/etc/modules-load.d/touchveil.conf
SERVICE=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/touchveil-daemon.service
DESKTOP=${XDG_DATA_HOME:-$HOME/.local/share}/applications/touchveil.desktop
ICON=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/touchveil.svg

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }

if [ "${1:-}" = "--uninstall" ]; then
    say "Stopping and removing the service"
    systemctl --user disable --now touchveil-daemon.service 2>/dev/null || true
    rm -f "$SERVICE" "$DESKTOP" "$ICON"
    systemctl --user daemon-reload 2>/dev/null || true
    say "Removing programs from $BIN"
    rm -f "$BIN/touchveil-daemon" "$BIN/touchveil-overlay"
    say "Removing udev rule (sudo)"
    sudo rm -f "$RULE" "$MODULES"
    sudo udevadm control --reload
    say "Done. The config at $CONFIG is kept."
    exit 0
fi

case $BIN in
    *[[:space:]]*) echo "PREFIX must not contain spaces: $BIN" >&2; exit 1 ;;
esac
# Several distributions ship a Rust that is too old, and cargo's own error does not say so.
NEEDED=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
rust_help() {
    echo "Touchveil needs Rust $NEEDED or newer. Arch: pacman -S rust, Fedora: dnf install cargo" >&2
    echo "Debian/Ubuntu: apt install rustup, then: rustup default stable (or see https://rustup.rs)" >&2
    exit 1
}
command -v cargo >/dev/null || { echo "cargo is missing." >&2; rust_help; }
RUST=$(cargo --version | cut -d' ' -f2)
[ -n "$RUST" ] || { echo "cargo does not work." >&2; rust_help; }
if [ "$(printf '%s\n' "$NEEDED" "$RUST" | sort -V | head -n1)" != "$NEEDED" ]; then
    echo "Rust $RUST ($(command -v cargo)) is too old." >&2
    echo "With rustup, update it: rustup update stable" >&2
    rust_help
fi
for lib in xkbcommon fontconfig wayland-client egl; do
    pkg-config --exists "$lib" 2>/dev/null || {
        echo "Library $lib is missing. Arch: pacman -S libxkbcommon fontconfig wayland mesa" >&2
        exit 1
    }
done

# Streams (PipeWire video) need libpipewire, and libclang to build; without them Touchveil
# is built without streams.
STREAMS=yes
if ! pkg-config --exists libpipewire-0.3 2>/dev/null \
    || ! { ldconfig -p 2>/dev/null | grep -q 'libclang[-.]' || command -v llvm-config >/dev/null; }; then
    echo "PipeWire headers or libclang missing: building without streams." >&2
    echo "For streams: Arch: pacman -S pipewire clang, Debian/Ubuntu: apt install libpipewire-0.3-dev libclang-dev" >&2
    STREAMS=no
fi

say "Building (takes a few minutes the first time)"
if [ "$STREAMS" = yes ]; then
    cargo build --release --locked -p touchveil-daemon -p touchveil-overlay
else
    cargo build --release --locked -p touchveil-daemon -p touchveil-overlay --no-default-features
fi

say "Installing to $BIN"
install -Dm755 target/release/touchveil-daemon "$BIN/touchveil-daemon"
install -Dm755 target/release/touchveil-overlay "$BIN/touchveil-overlay"

if [ -e "$CONFIG" ]; then
    say "Config exists, left unchanged: $CONFIG"
    echo "To add the explanations of new options:  $BIN/touchveil-overlay --update-config"
else
    say "Creating example config: $CONFIG"
    install -Dm644 config.example.toml "$CONFIG"
fi

say "Setting up access to the touchscreen and uinput (sudo)"
sudo install -Dm644 packaging/70-touchveil.rules "$RULE"
echo uinput | sudo tee "$MODULES" >/dev/null
sudo modprobe uinput
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=input --subsystem-match=misc

say "Creating app entry: $DESKTOP"
mkdir -p "$(dirname "$DESKTOP")"
sed "s|@BIN@|$BIN|g" packaging/touchveil.desktop > "$DESKTOP"
install -Dm644 packaging/touchveil.svg "$ICON"

say "Setting up the touchveil-daemon service"
mkdir -p "$(dirname "$SERVICE")"
sed "s|@BIN@|$BIN|g" packaging/touchveil-daemon.service > "$SERVICE"
if systemctl --user daemon-reload 2>/dev/null; then
    systemctl --user enable touchveil-daemon.service
    # restart instead of start: picks up the new version on an update.
    systemctl --user restart touchveil-daemon.service
else
    echo "No systemd user service manager reachable (e.g. via sudo or ssh without a session)." >&2
    echo "After logging in, run: systemctl --user enable --now touchveil-daemon" >&2
fi

say "Done."
echo "Start Touchveil from the application menu or:  $BIN/touchveil-overlay &"
HYPR=${XDG_CONFIG_HOME:-$HOME/.config}/hypr
if [ -e "$HYPR/hyprland.conf" ] && [ ! -e "$HYPR/hyprland.lua" ]; then
    echo "To start it automatically with Hyprland (optional), in $HYPR/hyprland.conf:"
    echo "    exec-once = $BIN/touchveil-overlay"
else
    echo "To start it automatically with Hyprland (optional), in $HYPR/hyprland.lua:"
    echo "    hl.on(\"hyprland.start\", function() hl.exec_cmd(\"$BIN/touchveil-overlay\") end)"
fi
