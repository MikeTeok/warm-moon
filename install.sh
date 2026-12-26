#!/usr/bin/env bash
# Build and install Warm Moon, including the Plank GSettings schema it needs,
# without requiring Plank itself to be installed.
#
# Run as your normal user. On Debian/Ubuntu/Mint, Fedora, Arch and openSUSE it
# installs missing build/runtime packages with sudo, installs Rust with rustup
# when cargo is missing, and installs the binary to ~/.local/bin.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SCHEMA_SOURCE="$SCRIPT_DIR/data/net.launchpad.plank.gschema.xml"
SCHEMA_ID="net.launchpad.plank.dock.settings"
BIN_DIR="${WARM_MOON_BIN_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}"

say() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

[[ "$(uname -s)" == "Linux" ]] || fail "Warm Moon is a Linux X11 shell; this system is $(uname -s)."
if [[ "${EUID:-$(id -u)}" -eq 0 && -n "${SUDO_USER:-}" ]]; then
    fail "Run ./install.sh as your normal user, not with sudo; it asks for sudo when needed."
fi

distro="Linux"
ID=""
ID_LIKE=""
if [[ -r /etc/os-release ]]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    distro="${PRETTY_NAME:-${NAME:-Linux}}"
fi
say "OS: $distro"

pkg=""
case " ${ID:-} ${ID_LIKE:-} " in
    *debian*|*ubuntu*|*mint*|*pop*) pkg="apt" ;;
    *fedora*|*rhel*|*centos*|*rocky*|*almalinux*|*" ol "*) pkg="dnf" ;;
    *arch*|*manjaro*|*endeavouros*|*cachyos*) pkg="pacman" ;;
    *suse*|*opensuse*|*sles*|*sled*) pkg="zypper" ;;
esac
if [[ -z "$pkg" ]]; then
    for candidate in apt-get dnf pacman zypper; do
        if have "$candidate"; then
            pkg="${candidate%-get}"
            break
        fi
    done
fi

case "$pkg" in
    apt)
        PACKAGES=(build-essential pkg-config libgtk-3-dev libglib2.0-bin curl ca-certificates
            picom pulseaudio-utils playerctl network-manager bluez wpa_supplicant xfce4-session
            fontconfig fonts-dejavu-core adwaita-icon-theme librsvg2-common dconf-gsettings-backend)
        ;;
    dnf)
        PACKAGES=(gcc gcc-c++ make pkgconf-pkg-config gtk3-devel glib2-devel glib2 curl ca-certificates
            picom pulseaudio-utils playerctl NetworkManager bluez wpa_supplicant xfce4-session
            fontconfig dejavu-sans-fonts adwaita-icon-theme librsvg2 dconf)
        ;;
    pacman)
        PACKAGES=(base-devel pkgconf gtk3 glib2 curl ca-certificates
            picom libpulse playerctl networkmanager bluez bluez-utils wpa_supplicant xfce4-session
            fontconfig ttf-dejavu adwaita-icon-theme librsvg dconf)
        ;;
    zypper)
        PACKAGES=(gcc gcc-c++ make pkgconf-pkg-config gtk3-devel glib2-devel glib2-tools curl ca-certificates
            picom pulseaudio-utils playerctl NetworkManager bluez wpa_supplicant xfce4-session
            fontconfig dejavu-fonts adwaita-icon-theme librsvg-2-2 dconf)
        ;;
    *)
        PACKAGES=()
        ;;
esac

# Install missing build and runtime packages in one go.
need_packages=0
have pkg-config || need_packages=1
if have pkg-config && ! pkg-config --exists gtk+-3.0; then need_packages=1; fi
{ have cc || have gcc; } || need_packages=1
have glib-compile-schemas || need_packages=1
have gsettings || need_packages=1
{ have curl || have wget; } || need_packages=1
for command_name in picom pactl playerctl nmcli bluetoothctl xfce4-session-logout fc-cache fc-list; do
    have "$command_name" || need_packages=1
done

run_root() {
    if [[ "${EUID:-$(id -u)}" -eq 0 ]]; then
        "$@"
    else
        sudo "$@"
    fi
}

if [[ "$need_packages" -eq 1 && ${#PACKAGES[@]} -gt 0 ]]; then
    if [[ "${EUID:-$(id -u)}" -ne 0 ]] && ! have sudo; then
        fail "Missing build/runtime packages and sudo is not available. Install them first or run as root."
    fi
    say "Installing build and runtime packages with $pkg..."
    case "$pkg" in
        apt)
            run_root env DEBIAN_FRONTEND=noninteractive apt-get update -qq
            run_root env DEBIAN_FRONTEND=noninteractive apt-get install -y "${PACKAGES[@]}"
            ;;
        dnf)
            run_root dnf install -y "${PACKAGES[@]}"
            ;;
        pacman)
            run_root pacman -Sy --needed --noconfirm "${PACKAGES[@]}"
            ;;
        zypper)
            run_root zypper --non-interactive install --no-recommends "${PACKAGES[@]}"
            ;;
    esac
fi

# Install Rust with rustup when cargo is missing.
if ! have cargo; then
    say "Installing Rust with rustup..."
    if have curl; then
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    elif have wget; then
        wget -qO- https://sh.rustup.rs | sh -s -- -y --profile minimal
    else
        fail "curl or wget is needed to install Rust."
    fi
    export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
    hash -r
    have cargo || fail "Rust was installed but cargo is not on PATH; open a new shell and run ./install.sh again."
fi

# Re-check the essentials now that packages are installed.
for command_name in pkg-config glib-compile-schemas gsettings; do
    have "$command_name" || fail "Still missing $command_name. Install build dependencies for $distro and rerun ./install.sh."
done
pkg-config --exists gtk+-3.0 || fail "GTK3 development files are still missing (pkg-config gtk+-3.0)."
{ have cc || have gcc; } || fail "A C compiler/linker is still missing (gcc or cc)."

say "GTK3 development files: $(pkg-config --modversion gtk+-3.0)"
say "Rust: $(rustc --version); $(cargo --version)"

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
( cd "$SCRIPT_DIR" && cargo build --release --locked )

BINARY="$SCRIPT_DIR/target/release/warm-moon"
[[ -x "$BINARY" ]] || fail "Build finished but $BINARY was not created."

install -d -m 0755 "$BIN_DIR"
install -m 0755 "$BINARY" "$BIN_DIR/warm-moon"
say "Installed binary to $BIN_DIR/warm-moon"

if [[ "${XDG_SESSION_TYPE:-}" == "wayland" ]]; then
    warn "This is a Wayland session. Warm Moon needs an X11/Xorg session (log out and choose X11)."
elif [[ -z "${DISPLAY:-}" ]]; then
    warn "No X11 DISPLAY is set. Start Warm Moon from an X11 session."
fi
if ! have picom; then
    warn "picom is missing; transparency, blur and rounded corners will not render correctly."
fi
if have fc-list && [[ -z "$(fc-list ':charset=f057e' family 2>/dev/null | head -n 1)" ]]; then
    warn "No Nerd Font glyphs found (U+F057E); install any Nerd Font so the bar icons render."
fi
if have picom && [[ ! -f "${XDG_CONFIG_HOME:-$HOME/.config}/picom.conf" && ! -f "${XDG_CONFIG_HOME:-$HOME/.config}/picom/picom.conf" ]]; then
    warn "No picom config found; add Warm Moon's rules from README.md (Compositor)."
fi

printf '\nWarm Moon is ready.\n'
if [[ ":$PATH:" != *":$BIN_DIR:"* ]]; then
    warn "$BIN_DIR is not in your PATH."
    printf 'Run it with:\n  %s/warm-moon\n' "$BIN_DIR"
else
    printf 'Run it with:\n  warm-moon\n'
fi
printf 'If an older Warm Moon is running:\n  pkill -x warm-moon && warm-moon &\n'
