#!/usr/bin/env bash
# Build and install Warm Moon, including the Plank GSettings schema it needs,
# without requiring Plank itself to be installed.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SCHEMA_SOURCE="$SCRIPT_DIR/data/net.launchpad.plank.gschema.xml"
SCHEMA_ID="net.launchpad.plank.dock.settings"
BIN_DIR="${WARM_MOON_BIN_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}"

say() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# ---------------------------------------------------------------------------
# OS and session checks
# ---------------------------------------------------------------------------
if [[ "$(uname -s)" != "Linux" ]]; then
    fail "Warm Moon is a Linux X11 shell; this system is $(uname -s)."
fi

distro="Linux"
if [[ -r /etc/os-release ]]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    distro="${PRETTY_NAME:-${NAME:-Linux}}"
fi
say "OS: $distro"

if [[ "${XDG_SESSION_TYPE:-}" == "wayland" ]]; then
    fail "Wayland session detected. Warm Moon requires an X11 session (log out and choose X11/Xorg)."
fi
if [[ -z "${DISPLAY:-}" ]]; then
    fail "No X11 DISPLAY is set. Run this from an X11 desktop session."
fi
say "Session: X11 (DISPLAY=$DISPLAY)"

# ---------------------------------------------------------------------------
# Build/runtime dependency checks
# ---------------------------------------------------------------------------
missing=()

have cargo || missing+=("cargo (Rust toolchain)")
if have pkg-config; then
    if pkg-config --exists gtk+-3.0; then
        say "GTK3 development files: $(pkg-config --modversion gtk+-3.0)"
    else
        missing+=("GTK3 development files (pkg-config gtk+-3.0)")
    fi
else
    missing+=("pkg-config")
fi
{ have cc || have gcc; } || missing+=("C compiler/linker (gcc or cc)")
have glib-compile-schemas || missing+=("glib-compile-schemas (GLib tools)")
have gsettings || missing+=("gsettings (GLib tools)")

if ((${#missing[@]} > 0)); then
    warn "Missing build requirement(s):"
    for item in "${missing[@]}"; do
        printf '  - %s\n' "$item" >&2
    done

    family="${ID:-} ${ID_LIKE:-}"
    case "$family" in
        *debian*|*ubuntu*)
            printf '\nInstall them on Debian/Ubuntu with:\n' >&2
            printf '  sudo apt update && sudo apt install build-essential pkg-config libgtk-3-dev libglib2.0-bin\n\n' >&2
            ;;
        *fedora*|*rhel*|*centos*)
            printf '\nInstall them on Fedora/RHEL with:\n' >&2
            printf '  sudo dnf install gcc pkgconf-pkg-config gtk3-devel glib2-devel glib2-tools\n\n' >&2
            ;;
        *arch*|*manjaro*)
            printf '\nInstall them on Arch with:\n' >&2
            printf '  sudo pacman -S --needed base-devel pkgconf gtk3 glib2\n\n' >&2
            ;;
        *suse*|*opensuse*)
            printf '\nInstall them on openSUSE with:\n' >&2
            printf '  sudo zypper install gcc pkg-config gtk3-devel glib2-tools glib2-devel\n\n' >&2
            ;;
        *)
            printf '\nInstall a C toolchain, pkg-config, GTK3 development files and GLib tools for your distro.\n\n' >&2
            ;;
    esac
    if ! have cargo; then
        printf 'Install Rust with rustup (https://rustup.rs):\n' >&2
        printf '  curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh\n' >&2
    fi
    exit 1
fi

if have ldconfig && ! ldconfig -p 2>/dev/null | grep 'libgtk-3\.so' >/dev/null; then
    warn "libgtk-3 runtime library was not found by ldconfig; the built binary may not start."
fi

if have picom; then
    say "picom found: $(command -v picom)"
else
    warn "picom was not found."
    warn "Warm Moon will still launch, but its translucent backgrounds, blur and rounded corners"
    warn "will not render correctly without a compositor. Install picom for the intended look."
fi

# ---------------------------------------------------------------------------
# Install the Plank GSettings schema locally (no Plank package required)
# ---------------------------------------------------------------------------
[[ -f "$SCHEMA_SOURCE" ]] || fail "Missing schema file: $SCHEMA_SOURCE"

SCHEMA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/glib-2.0/schemas"
if gsettings list-keys "$SCHEMA_ID" >/dev/null 2>&1; then
    say "Plank GSettings schema already installed; keeping the existing one."
else
    install -d -m 0755 "$SCHEMA_DIR"
    install -m 0644 "$SCHEMA_SOURCE" "$SCHEMA_DIR/net.launchpad.plank.gschema.xml"
    glib-compile-schemas "$SCHEMA_DIR"
    say "Installed Plank GSettings schema in $SCHEMA_DIR"

    if ! gsettings list-keys "$SCHEMA_ID" >/dev/null 2>&1; then
        if GSETTINGS_SCHEMA_DIR="$SCHEMA_DIR" gsettings list-keys "$SCHEMA_ID" >/dev/null 2>&1; then
            fail "Schema installed but not visible in the default GSettings search path. Log in again or set GSETTINGS_SCHEMA_DIR=$SCHEMA_DIR."
        fi
        fail "The installed GSettings schema could not be read."
    fi
fi

# ---------------------------------------------------------------------------
# Build and install
# ---------------------------------------------------------------------------
say "Building Warm Moon (release)..."
( cd "$SCRIPT_DIR" && cargo build --release )

BINARY="$SCRIPT_DIR/target/release/warm-moon"
[[ -x "$BINARY" ]] || fail "Build finished but $BINARY was not created."

install -d -m 0755 "$BIN_DIR"
install -m 0755 "$BINARY" "$BIN_DIR/warm-moon"
say "Installed binary to $BIN_DIR/warm-moon"

printf '\nWarm Moon is ready.\n'
if [[ ":$PATH:" != *":$BIN_DIR:"* ]]; then
    warn "$BIN_DIR is not in your PATH."
    printf 'Run it with:\n  %s/warm-moon\n' "$BIN_DIR"
else
    printf 'Run it with:\n  warm-moon\n'
fi
printf 'If an older Warm Moon is running:\n  pkill -x warm-moon && warm-moon &\n'
