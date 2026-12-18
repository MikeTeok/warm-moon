//! Launchers: the bridge between Plank's `.dockitem` files and the
//! `.desktop` entries they point at. Mirrors `lib/Items/*` + `lib/Services`.

use gtk::gdk_pixbuf::Pixbuf;
use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use gtk::{IconLookupFlags, IconTheme};
use std::path::{Path, PathBuf};

/// One entry of a `.desktop` file's `Actions=` list (the same FDO desktop
/// actions Plank reads in `ApplicationDockItem.parse_launcher`), plus the
/// legacy Unity quicklist format.
#[derive(Clone)]
pub struct DesktopAction {
    pub name: String,
    pub icon: Option<String>,
    pub exec: String,
}

#[derive(Clone)]
pub struct Launcher {
    pub name: String,
    pub icon_name: String,
    pub desktop_path: PathBuf,
    /// Desktop file id (file stem), used to tell pinned and running apps apart.
    pub desktop_id: String,
    /// WM_CLASS candidates used to find an already-running window.
    pub wm_classes: Vec<String>,
    /// The entry's `StartupWMClass` (original case), if it has one.
    pub wm_class: Option<String>,
    /// The entry's `Exec` line, used to synthesise a desktop file for an
    /// unmatched running application.
    pub exec: Option<String>,
    /// Basename of the executable in `Exec`, used for matching.
    pub exec_name: Option<String>,
    /// False for hidden (`NoDisplay=true`) entries. They are still indexed
    /// because running applications often use hidden desktop files (Chrome).
    pub visible: bool,
    /// FDO desktop actions shown under the item's context menu.
    pub actions: Vec<DesktopAction>,
    app_info: Option<gio::DesktopAppInfo>,
}

impl Launcher {
    /// Reads a `.dockitem` file and resolves the `.desktop` file it points to.
    pub fn from_dockitem(path: &Path) -> Option<Launcher> {
        let kf = glib::KeyFile::new();
        kf.load_from_file(path, glib::KeyFileFlags::NONE).ok()?;
        let uri = kf.string("PlankDockItemPreferences", "Launcher").ok()?;
        let file = gio::File::for_uri(uri.as_str());
        let desktop_path = file.path()?;
        Self::from_desktop(&desktop_path)
    }

    /// Builds a launcher from a `.desktop` entry.
    pub fn from_desktop(path: &Path) -> Option<Launcher> {
        let app_info = gio::DesktopAppInfo::from_filename(path)?;

        let kf = glib::KeyFile::new();
        let _ = kf.load_from_file(path, glib::KeyFileFlags::NONE);

        let name = app_info.display_name().to_string();
        let name = if name.is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Application".to_string())
        } else {
            name
        };

        let icon_name = kf
            .string("Desktop Entry", "Icon")
            .map(|s| s.to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "application-x-executable".to_string())
            });

        let mut wm_classes = Vec::new();
        if let Ok(class) = kf.string("Desktop Entry", "StartupWMClass") {
            let class = class.trim().to_lowercase();
            if !class.is_empty() {
                wm_classes.push(class);
            }
        }
        if let Some(stem) = path.file_stem() {
            let stem = stem.to_string_lossy().to_lowercase();
            if !stem.is_empty() && !wm_classes.contains(&stem) {
                wm_classes.push(stem);
            }
        }

        let actions = parse_actions(&kf);
        let desktop_id = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let wm_class = kf
            .string("Desktop Entry", "StartupWMClass")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let exec = kf
            .string("Desktop Entry", "Exec")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let exec_name = exec.as_deref().and_then(exec_program_name);
        let visible = app_info.should_show();

        Some(Launcher {
            name,
            icon_name,
            desktop_path: path.to_path_buf(),
            desktop_id,
            wm_classes,
            wm_class,
            exec,
            exec_name,
            visible,
            actions,
            app_info: Some(app_info),
        })
    }

    /// A launcher for a running window that has no matching `.desktop` entry.
    /// It can focus/close the app, and `pin_item` can synthesise a desktop
    /// file for it so "Keep in Dock" still works.
    pub fn fallback(
        instance: &str,
        class: &str,
        title: Option<&str>,
        exec: Option<String>,
    ) -> Launcher {
        let mut wm_classes = Vec::new();
        for value in [instance, class] {
            let value = value.trim().to_lowercase();
            if !value.is_empty() && !wm_classes.contains(&value) {
                wm_classes.push(value);
            }
        }

        let name = title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                class
                    .split(['.', '-', '_'])
                    .filter(|s| !s.is_empty())
                    .next()
                    .map(|s| {
                        let mut chars = s.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                            None => s.to_string(),
                        }
                    })
            })
            .unwrap_or_else(|| "Application".to_string());

        let icon_name = if !class.trim().is_empty() {
            class.trim().to_lowercase()
        } else {
            instance.trim().to_lowercase()
        };

        let exec_name = exec.as_deref().and_then(exec_program_name);

        Launcher {
            name,
            icon_name,
            desktop_path: PathBuf::new(),
            desktop_id: String::new(),
            wm_classes,
            wm_class: Some(class.trim().to_string()).filter(|s| !s.is_empty()),
            exec,
            exec_name,
            visible: false,
            actions: Vec::new(),
            app_info: None,
        }
    }

    /// Focuses an existing window for this application, or launches it.
    pub fn activate_or_launch(&self, wm: Option<&crate::x11wm::WindowManager>) {
        if let Some(wm) = wm {
            if wm.activate(&self.wm_classes) {
                return;
            }
        }
        self.launch();
    }

    pub fn launch(&self) {
        let Some(app_info) = self.app_info.as_ref() else {
            return;
        };
        let files: &[gio::File] = &[];
        if let Err(err) = app_info.launch(files, None::<&gio::AppLaunchContext>) {
            eprintln!(
                "warm-moon: failed to launch `{}` ({}): {}",
                self.name,
                self.desktop_path.display(),
                err
            );
        }
    }

    /// Runs one of this launcher's `.desktop` actions, exactly as Plank's
    /// `ApplicationDockItem.get_menu_items` does.
    pub fn launch_action(&self, action: &DesktopAction) {
        if action.exec.trim().is_empty() {
            return;
        }
        let app = gio::AppInfo::create_from_commandline(
            &action.exec,
            Some(&action.name),
            gio::AppInfoCreateFlags::NONE,
        );
        match app {
            Ok(app) => {
                if let Err(err) = app.launch(&[], None::<&gio::AppLaunchContext>) {
                    eprintln!(
                        "warm-moon: failed to launch action `{}` ({}): {}",
                        action.name, action.exec, err
                    );
                }
            }
            Err(err) => eprintln!(
                "warm-moon: bad action command `{}` ({}): {}",
                action.exec, action.name, err
            ),
        }
    }
}

/// All user-visible `.desktop` entries, indexed by their WM_CLASS hints.
///
/// This is the Rust stand-in for Bamf's application matcher: it lets a running
/// window be matched back to the desktop file that owns it, so an unpinned
/// application can be shown as a transient dock item.
pub struct AppCatalog {
    entries: Vec<Launcher>,
}

impl AppCatalog {
    pub fn load() -> AppCatalog {
        let mut entries: Vec<Launcher> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for info in gio::AppInfo::all() {
            let Some(id) = info.id() else {
                continue;
            };
            let Some(app) = gio::DesktopAppInfo::new(&id) else {
                continue;
            };
            let Some(path) = app.filename() else {
                continue;
            };
            if !seen.insert(path.clone()) {
                continue;
            }
            if let Some(launcher) = Launcher::from_desktop(&path) {
                if !launcher.desktop_id.is_empty() {
                    entries.push(launcher);
                }
            }
        }

        AppCatalog { entries }
    }

    /// User-visible desktop entries, sorted by display name. Used by the
    /// settings window's application picker.
    pub fn applications(&self) -> Vec<Launcher> {
        let mut out: Vec<Launcher> = self
            .entries
            .iter()
            .filter(|entry| entry.visible)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    /// Finds the desktop entry that owns a window. Matches on `WM_CLASS`,
    /// desktop-file id, `Exec` basename and the owning process name, ignoring
    /// case and punctuation (so "Dota 2" matches the `dota2` window).
    pub fn find(&self, instance: &str, class: &str, pid: Option<u32>) -> Option<&Launcher> {        let instance = normalize(instance);
        let class = normalize(class);
        let comm = pid
            .and_then(process_comm)
            .map(|name| normalize(&name))
            .filter(|name| !GENERIC_COMMANDS.contains(&name.as_str()));
        let mut best: Option<(u32, &Launcher)> = None;

        for entry in &self.entries {
            // WM_CLASS may only match the entry's own ids/hints. `Exec` is
            // deliberately excluded here: every Steam game shares `Exec=steam`.
            let mut class_targets: Vec<String> = entry
                .wm_classes
                .iter()
                .map(|target| normalize(target))
                .collect();
            class_targets.push(normalize(&entry.desktop_id));

            let mut score = 0u32;
            for target in &class_targets {
                if target.is_empty() {
                    continue;
                }
                if class == *target {
                    score = score.max(1000);
                }
                if instance == *target {
                    score = score.max(900);
                }
                if !class.is_empty() && class.contains(target) {
                    score = score.max(500 + target.chars().count() as u32);
                }
                if !instance.is_empty() && instance.contains(target) {
                    score = score.max(400 + target.chars().count() as u32);
                }
            }

            // The owning process name can also identify the app, but only for
            // unambiguous process names (see GENERIC_COMMANDS).
            if let Some(comm) = &comm {
                let mut comm_targets = class_targets.clone();
                if let Some(name) = &entry.exec_name {
                    comm_targets.push(normalize(name));
                }
                if comm_targets.iter().any(|target| target == comm) {
                    score = score.max(800);
                }
            }

            if score == 0 {
                continue;
            }
            // Prefer a menu-visible entry when two entries match equally well.
            if entry.visible {
                score += 10;
            }
            match best {
                None => best = Some((score, entry)),
                Some((best_score, _)) if score > best_score => best = Some((score, entry)),
                _ => {}
            }
        }

        best.map(|(_, entry)| entry)
    }
}

/// Case- and punctuation-insensitive key used for application matching.
fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Interpreter/runtime names that say nothing about which app a window is.
const GENERIC_COMMANDS: &[&str] = &[
    "java", "python", "python2", "python3", "node", "nodejs", "wine", "wine64", "mono",
    "dotnet", "sh", "bash", "dash", "env", "steam", "steamwebhelper", "electron", "flatpak",
];

fn process_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// Reconstructs a runnable `Exec` line from a process's command line.
pub fn process_command(pid: u32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = raw
        .split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).to_string())
        .collect();
    if args.is_empty() {
        return None;
    }
    Some(
        args.iter()
            .map(|arg| quote_exec_arg(arg))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn quote_exec_arg(arg: &str) -> String {
    if arg
        .chars()
        .any(|c| c.is_whitespace() || "\"'\\$`".contains(c))
    {
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

/// First executable of an `Exec` line, without arguments or `env` prefixes.
fn exec_program_name(exec: &str) -> Option<String> {
    let mut tokens = exec.split_whitespace();
    let mut token = tokens.next()?;
    while token == "env" || (token.contains('=') && !token.starts_with('/')) {
        token = tokens.next()?;
    }
    let token = token.trim_matches('"').trim_matches('\'');
    Path::new(token)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
}

const DESKTOP_ACTIONS_KEY: &str = "Actions";
const UNITY_QUICKLISTS_KEY: &str = "X-Ayatana-Desktop-Shortcuts";

/// Reads the FDO desktop actions (and legacy Unity quicklists) from a parsed
/// `.desktop` file. Mirrors `ApplicationDockItem.parse_launcher`.
fn parse_actions(kf: &glib::KeyFile) -> Vec<DesktopAction> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for key in [DESKTOP_ACTIONS_KEY, UNITY_QUICKLISTS_KEY] {
        let Ok(list) = kf.string_list("Desktop Entry", key) else {
            continue;
        };
        for action in list.iter() {
            let action = action.as_str();
            if action.is_empty() {
                continue;
            }

            let mut group = format!("Desktop Action {action}");
            if !kf.has_group(&group) {
                group = format!("{action} Shortcut Group");
                if !kf.has_group(&group) {
                    continue;
                }
            }

            if let Ok(target) = kf.string(&group, "TargetEnvironment") {
                let target = target.trim();
                if !target.is_empty() && target != "Unity" && target != "Plank" {
                    continue;
                }
            }
            if let Ok(not_show) = kf.string_list(&group, "NotShowIn") {
                if not_show.iter().any(|s| s.as_str() == "Plank") {
                    continue;
                }
            }
            if let Ok(only_show) = kf.string_list(&group, "OnlyShowIn") {
                if !only_show
                    .iter()
                    .any(|s| matches!(s.as_str(), "Unity" | "Plank"))
                {
                    continue;
                }
            }

            let name = kf
                .locale_string(&group, "Name", None)
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let Some(name) = name else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }

            let icon = kf
                .locale_string(&group, "Icon", None)
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let exec = kf
                .string(&group, "Exec")
                .map(|s| s.to_string())
                .unwrap_or_default();

            out.push(DesktopAction {
                name,
                icon,
                exec,
            });
        }
    }

    out
}

/// Loads an icon by themed name or absolute path at the requested size.
pub fn load_icon(name: &str, size: i32) -> Option<Pixbuf> {
    let path = Path::new(name);
    if path.is_absolute() && path.exists() {
        if let Ok(pixbuf) = Pixbuf::from_file_at_scale(path, size, size, true) {
            return Some(pixbuf);
        }
    }

    let theme = IconTheme::default()?;
    theme
        .load_icon(name, size, IconLookupFlags::FORCE_SIZE)
        .ok()
        .flatten()
        .or_else(|| {
            theme
                .load_icon(
                    "application-x-executable",
                    size,
                    IconLookupFlags::FORCE_SIZE,
                )
                .ok()
                .flatten()
        })
}
