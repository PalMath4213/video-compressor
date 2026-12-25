//! Used by the release builds: check that window, ffmpeg and both encoders work.

use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, ColorImage, ViewportCommand};

use crate::app::App;
use crate::engine::{self, Codec, Goal, MB, Options, Stopper};
use crate::settings::Settings;

pub fn run(source: &Path, target: &Path) -> ExitCode {
    let result =
        window(source, &target.with_extension("png")).and_then(|()| encoders(source, target));
    if let Err(e) = result {
        eprintln!("{e}");
        // On Windows a program with a window has nowhere to print
        let _ = std::fs::write(target.with_extension("error.txt"), e);
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

type Screenshot = Arc<Mutex<Option<Arc<ColorImage>>>>;

/// Opens the window with a video in it, and closes it as soon as there is a picture of it.
struct Tester {
    app: App,
    frames: u32,
    screenshot: Screenshot,
}

impl eframe::App for Tester {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        ui.ctx().request_repaint_after(Duration::from_millis(30));
        if self.app.video_count() > 0 {
            self.frames += 1;
        }
        if self.frames == 20 {
            let screenshot = self.screenshot.clone();
            ui.ctx()
                .request_screenshot(move |image| *screenshot.lock().unwrap() = Some(image));
        }
        if self.screenshot.lock().unwrap().is_some() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

fn window(video: &Path, picture: &Path) -> Result<(), String> {
    let screenshot = Screenshot::default();
    let (videos, saved) = (vec![video.to_path_buf()], screenshot.clone());
    eframe::run_native(
        "video-compressor",
        crate::window_options(),
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx, Settings::default(), videos);
            app.forget_settings();
            Ok(Box::new(Tester {
                app,
                frames: 0,
                screenshot: saved,
            }))
        }),
    )
    .map_err(|e| format!("window: {e}"))?;
    let image = screenshot
        .lock()
        .unwrap()
        .take()
        .ok_or("the window showed nothing")?;
    let [width, height] = image.resolution().map(|side| side as u32);
    image::save_buffer(
        picture,
        image.as_raw(),
        width,
        height,
        image::ColorType::Rgba8,
    )
    .map_err(|e| format!("screenshot: {e}"))?;
    let colors: std::collections::HashSet<_> = image.pixels().iter().collect();
    if colors.len() < 20 {
        Err("the window is blank".into())
    } else {
        Ok(())
    }
}

fn encoders(source: &Path, target: &Path) -> Result<(), String> {
    for codec in Codec::ALL {
        for goal in [Goal::MaxMb(1.0), Goal::Crf(25)] {
            let options = Options::new(codec, goal);
            let result =
                engine::compress(source, target, &options, &Stopper::default(), &|_, _| {})
                    .map_err(|e| format!("{codec:?}: {e}"))?;
            let info = engine::probe(&result.path).map_err(|e| format!("{codec:?}: {e}"))?;
            if info.duration <= 0.0 || (matches!(goal, Goal::MaxMb(_)) && info.size as f64 > MB) {
                return Err(format!("{codec:?} {goal:?}: wrong result"));
            }
        }
    }
    Ok(())
}
