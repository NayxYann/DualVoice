//! DualVoice: a voice intercom for the local network.

#![forbid(unsafe_code)]
// A Windows release build is a windowed program, not a console one.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod controller;
mod fonts;
mod i18n;
mod icons;
mod logging;
mod settings;
mod theme;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dualvoice_core::identity::Identity;
use dualvoice_core::trust::TrustStore;
use dualvoice_platform::single::{CONTROL_PORT, Instance, SingleInstance};
use dualvoice_platform::{Icon, paths, store};
use eframe::egui;

use crate::settings::Settings;

fn load_identity(dir: Option<&std::path::Path>) -> Arc<Identity> {
    let path = dir.map(|d| d.join("identity.key"));
    if let Some(identity) = path
        .as_deref()
        .and_then(store::read)
        .and_then(|text| Identity::from_private_hex(text.trim()).ok())
    {
        return Arc::new(identity);
    }
    let identity = Identity::generate().unwrap_or_else(|_| Identity::from_private([7; 32]));
    if let Some(path) = path
        && let Err(error) = store::write(&path, &identity.private_hex(), true)
    {
        logging::line(format!("cannot save the identity: {error}"));
    }
    Arc::new(identity)
}

fn main() -> eframe::Result {
    let dir = paths::config_dir();
    if let Some(data) = paths::data_dir() {
        logging::init(&data);
    }
    logging::line(format!("DualVoice {} starting", env!("CARGO_PKG_VERSION")));

    let context_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let _single = match &dir {
        Some(dir) => {
            let slot = context_slot.clone();
            match SingleInstance::acquire(dir, CONTROL_PORT, move || {
                if let Ok(slot) = slot.lock()
                    && let Some(ctx) = slot.as_ref()
                {
                    controller::show_window(ctx);
                }
            }) {
                Ok(Instance::Second) => {
                    logging::line("already running: exiting");
                    return Ok(());
                }
                Ok(Instance::First(guard)) => Some(guard),
                Err(error) => {
                    logging::line(format!("single instance check failed: {error}"));
                    None
                }
            }
        }
        None => None,
    };

    let settings = dir
        .as_deref()
        .and_then(|d| store::read(&d.join("settings.json")))
        .map_or_else(Settings::default, |text| Settings::from_json(&text));
    let identity = load_identity(dir.as_deref());
    let trusted = dir
        .as_deref()
        .and_then(|d| store::read(&d.join("trusted.txt")))
        .and_then(|text| TrustStore::from_text(&text).ok())
        .unwrap_or_default();

    let minimized_flag =
        std::env::args().any(|arg| arg == dualvoice_platform::autostart::MINIMIZED_ARG);
    let start_hidden = minimized_flag && settings.start_minimized;

    let window_icon = Icon::microphone(
        64,
        theme::accent_rgb(
            settings.theme_color,
            settings.theme_mode,
            settings.custom_color32(),
        ),
        false,
    );
    let make_options = |renderer: eframe::Renderer| {
        let viewport = egui::ViewportBuilder::default()
            .with_title("DualVoice")
            .with_app_id("dualvoice")
            .with_inner_size([780.0, 620.0])
            .with_min_inner_size([620.0, 460.0])
            // On Windows a window that is created invisible is redrawn in a tight
            // loop; one that starts minimized is left alone, and is then taken
            // off the taskbar once the tray icon is up.
            .with_visible(!start_hidden || cfg!(windows))
            .with_minimized(start_hidden && cfg!(windows))
            .with_icon(egui::IconData {
                rgba: window_icon.rgba.clone(),
                width: window_icon.size,
                height: window_icon.size,
            });
        eframe::NativeOptions {
            viewport,
            renderer,
            ..Default::default()
        }
    };

    // OpenGL first; on machines where it is missing or too old, try wgpu.
    let first = launch(
        make_options(eframe::Renderer::Glow),
        context_slot.clone(),
        dir.clone(),
        settings.clone(),
        identity.clone(),
        trusted.clone(),
        start_hidden,
    );
    match first {
        Ok(()) => Ok(()),
        Err(error) => {
            logging::line(format!("OpenGL window failed ({error}); trying wgpu"));
            launch(
                make_options(eframe::Renderer::Wgpu),
                context_slot,
                dir,
                settings,
                identity,
                trusted,
                start_hidden,
            )
        }
    }
}

fn launch(
    options: eframe::NativeOptions,
    context_slot: Arc<Mutex<Option<egui::Context>>>,
    dir: Option<std::path::PathBuf>,
    settings: Settings,
    identity: Arc<Identity>,
    trusted: TrustStore,
    start_hidden: bool,
) -> eframe::Result {
    let shown = Arc::new(AtomicBool::new(!start_hidden));
    eframe::run_native(
        "DualVoice",
        options,
        Box::new(move |cc| {
            if let Ok(mut slot) = context_slot.lock() {
                *slot = Some(cc.egui_ctx.clone());
            }
            fonts::install(&cc.egui_ctx);
            controller::set_native_window(native_window(cc));
            let handle = controller::spawn(
                controller::Params {
                    ctx: cc.egui_ctx.clone(),
                    dir,
                    settings,
                    identity,
                    trusted,
                    voice_port: 0,
                    discovery_port: 0,
                }
                .standard_ports(),
            );
            // Without a tray, a hidden start would leave nothing to click on.
            if start_hidden {
                let available = handle
                    .snapshot
                    .lock()
                    .map(|s| s.tray_available)
                    .unwrap_or(false);
                if !available {
                    controller::show_window(&cc.egui_ctx);
                    shown.store(true, Ordering::Relaxed);
                } else if cfg!(windows) {
                    controller::hide_window(&cc.egui_ctx);
                } else {
                    controller::start_hidden();
                }
            }
            Ok(Box::new(app::App::new(handle)))
        }),
    )
}

/// The Win32 handle of the window, or nothing on other systems.
fn native_window(cc: &eframe::CreationContext<'_>) -> dualvoice_platform::NativeWindow {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = cc
        .window_handle()
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
            _ => None,
        })
        .unwrap_or(0);
    dualvoice_platform::NativeWindow::from_handle(handle)
}
