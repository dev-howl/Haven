#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod engine;
#[cfg(target_os = "macos")]
mod macos_open;
mod meta;
mod reader;
mod settings;
mod startup;
mod update;

use eframe::egui;
use std::{net::TcpListener, path::PathBuf, time::Duration};

#[cfg(not(target_os = "macos"))]
fn app_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/haven-128.rgba").to_vec(),
        width: 128,
        height: 128,
    }
}

/// A second launch (e.g. a file double-clicked in Explorer while Haven is open)
/// hands its files to the running instance and exits.
fn forward_to_running(args: &[PathBuf], start_mini: bool) {
    use std::io::Write;
    let addr: std::net::SocketAddr = "127.0.0.1:45831".parse().unwrap();
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return;
    };
    if start_mini {
        let _ = s.write_all(b"@HAVEN:MINI\n");
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut msg = String::new();
    for p in args {
        let abs = if p.is_absolute() {
            p.clone()
        } else {
            cwd.join(p)
        };
        msg.push_str(&abs.to_string_lossy());
        msg.push('\n');
    }
    let _ = s.write_all(msg.as_bytes());
}

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "macos")]
    macos_open::install_early(); // before the event loop installs its delegate
    let mut args = std::env::args_os().skip(1).peekable();
    let start_mini = cfg!(target_os = "macos")
        && args.peek().map_or(false, |arg| arg == "--mini-player");
    if start_mini {
        args.next();
    }
    let args: Vec<PathBuf> = args.map(Into::into).collect();
    // The bound loopback port is owned only while Haven is running. A second
    // launch passes its files to that instance and exits, keeping one player
    // instance on Windows and macOS.
    let listener = match TcpListener::bind("127.0.0.1:45831") {
        Ok(listener) => listener,
        Err(_) => {
            forward_to_running(&args, start_mini);
            return Ok(());
        }
    };
    let settings = settings::Settings::load();
    // Apply this before eframe creates its first window so a menu-bar-only
    // launch never flashes an app icon in the Dock.
    #[cfg(target_os = "macos")]
    macos_open::set_menu_bar_only(settings.menu_bar_only);
    let mut vp = egui::ViewportBuilder::default()
        .with_title("Haven")
        .with_inner_size(app::initial_window_size(&settings))
        .with_min_inner_size([240.0, 80.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_drag_and_drop(true);
    // AppKit loads the bundle icon. Avoid overriding it with raw window pixels.
    #[cfg(target_os = "macos")]
    {
        // An omitted icon makes eframe install its own default branding.
        vp = vp.with_icon(std::sync::Arc::new(egui::IconData::default()));
    }
    #[cfg(not(target_os = "macos"))]
    {
        vp = vp.with_icon(std::sync::Arc::new(app_icon()));
    }
    if settings.menu_bar_only && !start_mini {
        vp = vp.with_visible(false);
    }
    if settings.on_top {
        vp = vp.with_always_on_top();
    }
    if let Some((x, y)) = settings.pos {
        #[cfg(target_os = "macos")]
        let [x, y] = {
            let [width, height] = settings.dims();
            macos_open::recover_player_origin(x, y, width, height).unwrap_or([x, y])
        };
        vp = vp.with_position([x, y]);
    }
    let opts = eframe::NativeOptions {
        viewport: vp,
        ..Default::default()
    };
    eframe::run_native(
        "Haven",
        opts,
        Box::new(move |cc| Ok(Box::new(app::Haven::new(cc, args, settings, start_mini, listener)))),
    )
}
