# Warm Moon

A replacement for EWW and Plank in [My LinuxMint-XFCE-RosePine setup](https://github.com/MikeTeok/LinuxMint-XFCE-RosePine) , written in Rust, to resolve EWW and Plank's limitation:
- EWW bar expansion on demand
  as 12 Apr 2025 update in LinuxMint-XFCE-RosePine README, the expansion is glitchy and could not be resolved.
- Picom cannot apply blur or shadow to Plank's dock
  It would blur whole bottom of the screen rather than just the dock area
- Theming limitation on Plank
- Animation limitation on both EWW and Plank

## Showcase

<img width="640" height="246" alt="workspace" src="https://github.com/user-attachments/assets/70776175-0a69-4ea0-ac31-8d4b3247109d" /><img width="640" height="600" alt="calendar" src="https://github.com/user-attachments/assets/ecff9b31-b2d8-4ba5-b93c-8bc17546ead2" />
<img width="640" height="832" alt="control-center" src="https://github.com/user-attachments/assets/52c42869-fcb8-4c0b-b80d-0fa3f1059883" />
<img width="640" height="360" alt="setting" src="https://github.com/user-attachments/assets/06fd281b-fd6e-40e1-b26c-c3b1bc266a99" />
## Build and run

```sh
cargo build --release
./target/release/warm-moon
```

Or run the setup script as your normal user (it asks for `sudo` only when
packages are missing):

```sh
./install.sh
```

On Debian/Ubuntu/Mint, Fedora, Arch and openSUSE it installs missing build and
runtime packages (`pkg-config`, GTK3/GLib development files, `picom`, `pactl`,
`playerctl`, NetworkManager, BlueZ, fonts, icons and `xfce4-session`), installs
Rust through rustup if `cargo` is missing, installs the Plank GSettings schema
under `~/.local/share/glib-2.0/schemas` (so Plank itself does not need to be
installed), builds the release binary and installs it to
`~/.local/bin/warm-moon`. Set `WARM_MOON_BIN_DIR` to install the binary
elsewhere.

Warm Moon still needs an X11 desktop session (and a Nerd Font for the bar
icons); on a bare machine install a desktop or X11 window manager first.

Right-click the dock background for its menu and **Settings**.

## Configuration

`~/.config/warm-moon/config` (or `$XDG_CONFIG_HOME/warm-moon/config`) holds the
settings Warm Moon adds on top of the Plank theme:

- `opacity`, `gap`, `radius`, `edge_gap`
- Overall theme colours: `theme_base`, `theme_panel`, `theme_border`,
  `theme_text`, `theme_muted`, `theme_accent`, `theme_secondary`,
  `theme_highlight`, `theme_danger`, `theme_info`, `theme_active` (older
  Rose Pine colour keys `theme_iris`, `theme_pine`, `theme_gold`, `theme_love`,
  `theme_foam` and `theme_rose` are still read and rewritten on save)
- `bar_vertical_gap`, `bar_horizontal_gap`, `bar_height`, `bar_split`,
  `bar_radius`, `bar_shadow`, `bar_reserve`, `bar_reserve_gap`
- `hover_time`, `zoom_time`, `click_time`, `bounce_time`, `move_time`,
  `glow_time`, `hide_time`, `fade_time`

Most of these are also available live from **Settings**. The dock's size is
Plank's own `icon-size`, so changing it in Warm Moon changes it for Plank too.
Theme colours default to the Rosé Pine Moon palette and can be changed live on
the **Theme** page with built-in presets (Rosé Pine, Rosé Pine Moon, Rosé Pine
Dawn, Dracula and Catppuccin), or tuned per detail under **Advanced**, with a
one-click reset. An older `color` entry is still read as the base colour when
no `theme_base` is set.

## Features

- A full-width top bar, starting with workspace indicators (hollow = inactive,
  filled active = current desktop). Click a dot to switch workspace; it presses
  in, the filled blob flows over as a stretched droplet, and the dot blooms
  back to size. The bar stays above ordinary windows but sits in the window
  manager's dock layer, so a fullscreen video covers it.
- Status glyphs on the right of the bar: wifi, volume, bluetooth and power,
  in the same colours and sizes. Hovering any of the three Control Center
  glyphs (wifi, volume or bluetooth) lights one shared rounded hover background
  behind all three, like the taskbar tray; hovering a
  glyph also tints it, and hovering the power button slides logout and reboot
  out of it. The volume glyph swaps to a muted icon when the default audio sink
  is muted.
- A native **Control Center** opened from the Wi-Fi, volume and Bluetooth
  glyphs (and right-clicking the volume glyph), with no eww dependency. Quick
  toggle tiles switch Wi-Fi, mute and Bluetooth; tabs open a Wi-Fi network list
  (scan, connect to saved or new networks with an inline password field,
  disconnect), sound controls (output volume slider, mute, default output and
  input device selection) and a Bluetooth device list (scan, pair, connect,
  disconnect). The panel matches the dock theme and the native calendar, opens
  with a spring-driven liquid reveal and collapses through the same reversed
  animation when dismissed, and closes on an outside click or Escape.
- A native volume popup matching the eww `volume_popup` visual: a narrow
  rounded vertical pill near the right edge of the screen (98% across, 43%
  down), with the `#6e6e6e` trough, the theme's info colour (`#9ccfd8` by
  default, the eww foam) filling upward with the volume, and the dark speaker
  glyph over the bottom. It appears for three seconds whenever the default
  audio sink's volume changes, refreshes live while a volume drag continues,
  slides in from beyond the right edge with a spring bounce and glides back
  out smoothly at a constant speed, and stays fully click-through without
  taking focus. Volume changes are detected natively by reading `pactl
  subscribe` in a worker thread and comparing against an in-memory previous
  reading, not with eww's script or cache files.
- A native **music bar** and expanding player panel modeled on eww's `music`
  and `music_c` widgets, without eww's scripts or `zscroll`. Warm Moon reads
  MPRIS state itself from `playerctl --follow` streams and a light position
  sampler, and draws the previous, play/pause, stop and next controls plus the
  scrolling `artist - title` label while a player is playing or paused;
  stopping hides it again. In split mode the music bar is its own separate
  short pill after the workspace pill (never merged into or overlapping it);
  in a single full-width bar it sits after the workspace dots. Hovering a
  control recolours it, and hovering the track area draws the same soft rounded
  capsule as the date bar. Clicking the music bar expands it in place with the
  same spring-driven liquid background and shadow as the calendar, revealing
  rounded cover art (or a music-note placeholder when no local artwork is
  available), the title, transport controls and a seekable progress scale —
  click or drag the scale to seek. The pill is replaced by the expanding
  surface so it reads as one body, and the row slides to stay centred in the
  widening background before returning on collapse. The music panel and
  calendar are mutually exclusive, and the panel closes on a second click, an
  outside click or Escape.
- The Bar page opens with a **Layout preset** dropdown: **Separated floating
  bar** (separate rounded pills with the shipped 6 px edge gaps), **Single
  floating bar** (one rounded bar inset from the edges) and **Single bar**
  (one edge-to-edge bar with no corner radius or gaps). Individual split, height,
  corner, shadow, gap and reserve controls live under **Advanced**.
- The bar can be either one full-width bar or separated bars (workspace
  dots, a separate music pill while a player is active, clock and status
  glyphs), toggled live from the Bar page or with `bar_split`. Each bar is a
  separate rounded pill with its own shadow and clickable input shape. Hovering
  the shutdown button expands the status pill leftwards as logout and reboot
  slide out, so they appear inside the growing bar.
- A clock in the middle of the bar, showing the date and time in the same
  format, font and colour as the eww bar's clock (`date '+%d %b  %I:%M %p'`).
  Clicking the clock expands the date bar itself into Warm Moon's own calendar
  panel (native GTK, no eww) inside the bar window: the date pill widens and
  grows downward while the clock text stays at the top, the calendar starts on
  the current month and day, can be navigated month by month, and collapses
  through the same spring animation on clicking the date again, clicking
  elsewhere, or Escape.
- The date bar's calendar uses a spring-driven liquid expansion: the capsule
  widens and drops into the full panel, with the bottom edge sagging and the
  sides pinching as it moves, and the window shape follows the same outline;
  the date bar reverses those same springs when collapsing. While open, the
  panel's surface replaces its pill (and cuts its footprint out of a single
  full-width bar's fill), so it expands and shrinks as one body instead of
  showing two stacked translucent backgrounds.
- Dock and bar sizes are settings, not constants. The dock's size is its icon
  size, so icons, padding and zoom follow it; the bar's height scales its
  workspace dots, status glyphs, clock text and the gaps between them, so the
  bar keeps the same proportions whether it is 22 or 80 pixels tall.
- Warm Moon draws the bar's rounded corners and its drop shadow itself, the
  same way it draws the dock's. Its corner radius is a live setting on the Bar
  page (and `bar_radius` in the config), and the shadow has a single on/off
  switch (also `bar_shadow`). The bar window carries a rounded shape so the
  compositor's background blur follows the corners.
- Click to launch, focus or minimise; drag pinned icons to reorder them.
- Zoom, hover, bounce and click animations with Plank theme timings.
- Auto-hide and intelligent hiding, with a screen gap that keeps the reveal
  trigger at the screen edge.
- Transient items for running applications.
- Settings window painted as one flat surface at the dock's own base colour
  and opacity, with no stacked panel or row backgrounds, and its pages grouped
  under **Dock**, **Bar** and **Shell** in the sidebar. The **Theme** page has
  preset palettes and an **Advanced** section that edits every colour the
  shell paints (background, panel, border, text, muted text, accent, secondary,
  highlight, danger, info and active) live across the dock, bar, calendar and
  control center, with a reset to Rosé Pine Moon. Right-click the bar for a
  menu that opens **Dock** or **Bar** settings, which is the way in when the
  dock is hidden behind a window.
- Theme accents: active for the focused-app glow and workspace highlight, and
  secondary for connection glyphs and suggested actions.

## Compositor

Warm Moon paints its own drop shadow for the dock and for the top bar, each in a
separate window that sits behind it, so the shadow never picks up the
compositor's background blur. The shadow falls on the right and bottom sides
only, wrapping the rounded corners and fading out at each end, like a window
shadow offset towards the bottom right. With picom, two rules are needed for
that to work:

```conf
{
  match = "name = 'Warm Moon shadow'";
  blur-background = false;
  shadow = false;
},
{
  match = "class_g = 'Warm-moon'";
  shadow = false;
},
```

The second rule stops picom from drawing its own shadow around the dock: picom
builds that shadow from the window shape, which has to include the bouncing
icons, so it would flash a square shadow every time an icon jumps.

## Licence

GPL-3.0-or-later.
