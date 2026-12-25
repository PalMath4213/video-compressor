// Without this, Windows would open a console next to the window
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bundle;
mod engine;
mod names;
mod self_test;
mod settings;
mod theme;

use std::path::PathBuf;
use std::process::ExitCode;

use eframe::egui::ViewportBuilder;

use app::App;
use settings::Settings;

fn window_options() -> eframe::NativeOptions {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
    let mut viewport = ViewportBuilder::default()
        .with_title("Video Compressor")
        .with_app_id("video-compressor")
        .with_inner_size([900.0, 740.0])
        .with_min_inner_size([720.0, 600.0]);
    if let Ok(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport,
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(|builder| {
            // Dropping files does not work with native Wayland windows yet, but does through XWayland
            use winit::platform::x11::EventLoopBuilderExtX11;
            if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
                builder.with_x11();
            }
        })),
        ..Default::default()
    }
}

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if let [flag, source, target] = &args[..]
        && flag.as_os_str() == "--self-test"
    {
        return self_test::run(source, target);
    }
    let result = eframe::run_native(
        "video-compressor",
        window_options(),
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, Settings::load(), args)))),
    );
    if let Err(e) = result {
        eprintln!("{e}");
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Video Compressor")
            .set_description(format!("The window could not be opened.\n{e}"))
            .show();
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
