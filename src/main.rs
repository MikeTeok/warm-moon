//! Warm Moon — a dock and shell for the Linux desktop, built in Rust.
//!
//! The dock itself is a reimplementation of Plank's behaviour.
//!
//! It reads Plank's own GSettings (`net.launchpad.plank.dock.settings`) and
//! `.dockitem` files, so it starts with the same dock, items and theme you
//! already have configured in Plank.

// The port mirrors Plank's public settings/theme surface; some accessors are
// kept for parity with the original Vala API even before they are wired up.
#![allow(dead_code)]

mod anim;
mod bar;
mod calendar;
mod config;
mod control;
mod fluid;
mod global_input;
mod layout;
mod launcher;
mod music;
mod prefs;
mod render;
mod settings;
mod shape;
mod theme;
mod volume_popup;
mod window;
mod x11wm;

use std::rc::Rc;

fn main() {
    // Debug helper: `warm-moon --activate <wm_class>` focuses a running window
    // and exits, so the activation logic can be checked without clicking.
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--activate" {
        match x11wm::WindowManager::new() {
            Some(wm) => {
                let ok = wm.activate(&[args[2].to_lowercase()]);
                println!("{}", if ok { "activated" } else { "not-found" });
                std::process::exit(if ok { 0 } else { 1 });
            }
            None => {
                eprintln!("warm-moon: no X11 connection");
                std::process::exit(2);
            }
        }
    }

    // Identify the process and its windows as Warm Moon before GTK creates any
    // window, so WM_CLASS is stable no matter how the binary is invoked.
    glib::set_prgname(Some("warm-moon"));
    glib::set_application_name("Warm Moon");

    if gtk::init().is_err() {
        eprintln!("warm-moon: failed to initialise GTK");
        std::process::exit(1);
    }

    let wm = match x11wm::WindowManager::new() {
        Some(wm) => Some(Rc::new(wm)),
        None => {
            eprintln!("warm-moon: no X11 connection; running apps will be re-launched");
            None
        }
    };

    let docks = prefs::enabled_docks();
    let mut handles = Vec::new();
    for name in &docks {
        match window::Dock::new(name, wm.clone()) {
            Some(dock) => handles.push(dock),
            None => eprintln!("warm-moon: could not start dock '{name}'"),
        }
    }

    if handles.is_empty() {
        eprintln!("warm-moon: no docks started");
        std::process::exit(1);
    }

    // The bar shares the shell process with the docks. Keep it alive until
    // gtk::main() returns.
    let _bar = bar::Bar::new(wm.clone());
    volume_popup::start(wm);

    gtk::main();
}
