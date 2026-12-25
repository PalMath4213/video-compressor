//! The window.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use eframe::egui::{
    self, Align, Button, Color32, Frame, Label, Layout, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2, ViewportCommand, vec2,
};

use crate::engine::{self, Error, Finished, Info, Options, Stopper};
use crate::names;
use crate::settings::{self, Format, Preset, Settings, WHATSAPP_MB};
use crate::theme;

/// News from the threads that do the slow things.
#[derive(Clone)]
enum Event {
    Probed(PathBuf, Result<Info, String>),
    ProbingDone,
    VideosPicked(Vec<PathBuf>),
    FolderPicked(PathBuf),
    DialogClosed,
    GpuChecked(bool),
}

/// News from the thread that compresses. The number is the row.
enum WorkEvent {
    Progress(usize, f64, &'static str),
    Finished(usize, Result<Finished, Error>),
}

/// Sends events to the window and wakes it up.
#[derive(Clone)]
struct Outbox<T> {
    sender: Sender<T>,
    ctx: egui::Context,
}

impl<T> Outbox<T> {
    fn new(ctx: &egui::Context) -> (Self, Receiver<T>) {
        let (sender, receiver) = channel();
        (
            Self {
                sender,
                ctx: ctx.clone(),
            },
            receiver,
        )
    }

    fn send(&self, event: T) {
        let _ = self.sender.send(event); // it only fails when the window is gone
        self.ctx.request_repaint();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Ready,
    Waiting,
    Working,
    Done,
    Failed,
}

struct Row {
    source: PathBuf,
    name: String,
    details: String,
    size: u64,
    target_name: String,
    /// What is in the text field: becomes `target_name` when the user is done typing.
    typed: String,
    state: State,
    status: String,
    status_details: String,
}

impl Row {
    fn set(&mut self, state: State, status: impl Into<String>) {
        self.state = state;
        self.status = status.into();
        self.status_details = self.status.clone();
    }

    fn rename(&mut self, name: String) {
        if name != self.target_name {
            self.target_name = name;
            self.set(State::Ready, "Ready");
        }
        self.typed.clone_from(&self.target_name);
    }
}

struct Work {
    events: Receiver<WorkEvent>,
    stopper: Stopper,
    thread: JoinHandle<()>,
    rows: Vec<usize>,
    done: usize,
    fraction: f64,
}

pub struct App {
    settings: Settings,
    remember_settings: bool,
    rows: Vec<Row>,
    outbox: Outbox<Event>,
    events: Receiver<Event>,
    work: Option<Work>,
    /// None until the check is over.
    gpu_works: Option<bool>,
    probing: usize,
    dialog_open: bool,
    rejected: Vec<String>,
    asking_to_quit: bool,
    last_output: Option<PathBuf>,
    progress: f32,
}

impl App {
    pub fn new(ctx: &egui::Context, settings: Settings, videos: Vec<PathBuf>) -> Self {
        theme::apply(ctx);
        let (outbox, events) = Outbox::new(ctx);
        let mut app = Self {
            settings,
            remember_settings: true,
            rows: Vec::new(),
            outbox: outbox.clone(),
            events,
            work: None,
            gpu_works: None,
            probing: 0,
            dialog_open: false,
            rejected: Vec::new(),
            asking_to_quit: false,
            last_output: None,
            progress: 0.0,
        };
        app.add_videos(videos);
        thread::spawn(move || outbox.send(Event::GpuChecked(engine::find_gpu().is_some())));
        app
    }

    fn save_settings(&self) {
        if self.remember_settings {
            let _ = self.settings.save(); // not worth bothering the user if it fails
        }
    }

    pub fn forget_settings(&mut self) {
        self.remember_settings = false;
    }

    pub fn video_count(&self) -> usize {
        self.rows.len()
    }

    // --- things that happen in the background ---

    fn add_videos(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.probing += 1;
        let outbox = self.outbox.clone();
        thread::spawn(move || {
            for path in paths {
                let path = std::path::absolute(&path).unwrap_or(path);
                let info = engine::probe(&path).map_err(|e| e.to_string());
                outbox.send(Event::Probed(path, info));
            }
            outbox.send(Event::ProbingDone);
        });
    }

    fn open_dialog(
        &mut self,
        show: impl FnOnce(rfd::FileDialog) -> Option<Event> + Send + 'static,
    ) {
        self.dialog_open = true;
        let outbox = self.outbox.clone();
        thread::spawn(move || {
            if let Some(event) = show(rfd::FileDialog::new()) {
                outbox.send(event);
            }
            outbox.send(Event::DialogClosed);
        });
    }

    fn pick_videos(&mut self) {
        let folder = self.settings.last_folder.clone();
        self.open_dialog(move |mut dialog| {
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            dialog
                .set_title("Choose videos")
                .add_filter("Video", &engine::VIDEO_EXTENSIONS)
                .add_filter("All files", &["*"])
                .pick_files()
                .map(Event::VideosPicked)
        });
    }

    fn pick_folder(&mut self) {
        let folder = self.settings.folder.clone();
        self.open_dialog(move |mut dialog| {
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            dialog
                .set_title("Where should videos be saved?")
                .pick_folder()
                .map(Event::FolderPicked)
        });
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Probed(path, info) => self.probed(path, info),
                Event::ProbingDone => self.probing -= 1,
                Event::VideosPicked(paths) => {
                    self.settings.last_folder = paths[0].parent().map(Path::to_path_buf);
                    self.add_videos(paths);
                }
                Event::FolderPicked(folder) => self.settings.folder = Some(folder),
                Event::DialogClosed => self.dialog_open = false,
                Event::GpuChecked(works) => self.gpu_works = Some(works),
            }
        }
        self.receive_work();
    }

    fn probed(&mut self, path: PathBuf, info: Result<Info, String>) {
        if self.rows.iter().any(|row| row.source == path) {
            return;
        }
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let info = match info {
            Ok(info) => info,
            Err(reason) => return self.rejected.push(format!("{name}: {reason}")),
        };
        let seconds = info.duration.round() as u64;
        let target_name = names::suggested(&name, self.settings.format);
        self.rows.push(Row {
            details: format!(
                "{}\n{}×{}, {:.0} fps, {}:{:02}",
                path.display(),
                info.width,
                info.height,
                info.fps,
                seconds / 60,
                seconds % 60
            ),
            source: path,
            name,
            size: info.size,
            typed: target_name.clone(),
            target_name,
            state: State::Ready,
            status: "Ready".into(),
            status_details: String::new(),
        });
    }

    // --- compression ---

    fn start(&mut self) {
        for i in 0..self.rows.len() {
            self.finish_typing(i); // the last name may still be half typed
        }
        self.save_settings();
        let is_new = |i: &usize| self.rows[*i].state != State::Done;
        let mut rows: Vec<usize> = (0..self.rows.len()).filter(is_new).collect();
        if rows.is_empty() {
            // All done already: run again, maybe with other options
            rows = (0..self.rows.len()).collect();
        }
        if rows.is_empty() {
            return;
        }
        let mut queue = Vec::new();
        for i in &rows {
            let row = &mut self.rows[*i];
            row.set(State::Waiting, "Waiting");
            let folder = self.settings.folder.as_deref().or(row.source.parent());
            let target = folder.unwrap_or(Path::new("")).join(&row.target_name);
            queue.push((*i, row.source.clone(), target));
        }
        let options = self.settings.options(self.gpu_works != Some(false));
        let stopper = Stopper::default();
        let (outbox, events) = Outbox::new(&self.outbox.ctx);
        let thread = {
            let stopper = stopper.clone();
            thread::spawn(move || compress_all(queue, &options, &stopper, &outbox))
        };
        self.progress = 0.0;
        self.work = Some(Work {
            events,
            stopper,
            thread,
            rows,
            done: 0,
            fraction: 0.0,
        });
    }

    fn receive_work(&mut self) {
        let Some(work) = &mut self.work else { return };
        // The thread is over only after sending its last event, so look at this first
        let is_over = work.thread.is_finished();
        while let Ok(event) = work.events.try_recv() {
            match event {
                WorkEvent::Progress(i, fraction, text) => {
                    let percent = fraction * 100.0;
                    self.rows[i].set(State::Working, format!("{text} {percent:.0}%"));
                    work.fraction = fraction;
                }
                WorkEvent::Finished(i, result) => {
                    let row = &mut self.rows[i];
                    match result {
                        Ok(finished) => {
                            show_result(row, &finished);
                            self.last_output = finished.path.parent().map(Path::to_path_buf);
                        }
                        Err(e) => row.set(State::Failed, e.to_string()),
                    }
                    work.done += 1;
                    work.fraction = 0.0;
                }
            }
            self.progress = ((work.done as f64 + work.fraction) / work.rows.len() as f64) as f32;
        }
        if is_over {
            for i in &work.rows {
                if matches!(self.rows[*i].state, State::Waiting | State::Working) {
                    self.rows[*i].set(State::Failed, "Something went wrong");
                }
            }
            if work.stopper.is_stopped() {
                self.progress = 0.0;
            }
            self.work = None;
            self.asking_to_quit = false; // nothing left to interrupt
        } else if work.thread.is_finished() {
            self.outbox.ctx.request_repaint();
        }
    }

    fn stop_and_wait(&mut self) {
        if let Some(work) = self.work.take() {
            work.stopper.stop();
            let _ = work.thread.join();
        }
    }

    // --- drawing ---

    fn finish_typing(&mut self, i: usize) {
        let row = &mut self.rows[i];
        if row.typed != row.target_name {
            let name = names::clean(&row.typed, &row.name, self.settings.format);
            row.rename(name);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Video Compressor")
                    .size(23.0)
                    .family(theme::bold()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = self.work.is_some();
                if ui
                    .add_enabled(!busy && !self.dialog_open, Button::new("Add videos"))
                    .clicked()
                {
                    self.pick_videos();
                }
                let clear = Button::new("Clear list");
                if ui
                    .add_enabled(!busy && !self.rows.is_empty(), clear)
                    .on_hover_text("Empties the list. The videos stay where they are.")
                    .clicked()
                {
                    self.rows.clear();
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui) {
        let dragging = ui.input(|i| !i.raw.hovered_files.is_empty()) && self.work.is_none();
        let border = if dragging {
            theme::ACCENT_LIGHT
        } else {
            theme::BORDER
        };
        let frame = Frame::new()
            .fill(theme::PANEL)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(12, 6));
        frame.show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if self.rows.is_empty() {
                let text = match self.probing {
                    0 => "Drop videos here, or press “Add videos”",
                    _ => "Reading the videos…",
                };
                ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(theme::DIM)));
                return;
            }
            let titles = ["Video", "Compressed file name", "Size", "Status", ""];
            let columns = Columns::next_row(ui, 28.0, 0.0);
            for (title, rect) in titles.iter().zip(columns.0) {
                in_cell(ui, rect, |ui| {
                    ui.label(RichText::new(*title).color(theme::DIM))
                });
            }
            let mut removed = None;
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for i in 0..self.rows.len() {
                    if self.row(ui, i) {
                        removed = Some(i);
                    }
                }
            });
            if let Some(i) = removed {
                self.rows.remove(i);
            }
        });
    }

    /// Returns true if the row must be removed.
    fn row(&mut self, ui: &mut Ui, i: usize) -> bool {
        let busy = self.work.is_some();
        let row = &mut self.rows[i];
        let [file, name, size, status, remove] = Columns::next_row(ui, 36.0, 6.0).0;
        in_cell(ui, file, |ui| ui.add(Label::new(&row.name).truncate()))
            .on_hover_text(&row.details);
        let field = TextEdit::singleline(&mut row.typed)
            .id_salt(&row.source)
            .margin(Margin::symmetric(8, 4))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY);
        let field = in_cell(ui, name, |ui| ui.add_enabled(!busy, field))
            .on_hover_text("Click to change the name or the extension");
        in_cell(ui, size, |ui| ui.label(names::size(row.size)));
        let color = match row.state {
            State::Ready | State::Waiting => theme::DIM,
            State::Working => theme::TEXT,
            State::Done => theme::GOOD,
            State::Failed => theme::WARNING,
        };
        let text = RichText::new(&row.status).color(color);
        let label = in_cell(ui, status, |ui| ui.add(Label::new(text).truncate()));
        if matches!(row.state, State::Done | State::Failed) {
            label.on_hover_text(&row.status_details);
        }
        let label = format!("Remove {}", row.name);
        let cross = in_cell(ui, remove, |ui| {
            ui.add_enabled(
                !busy,
                Button::new("").frame(false).min_size(Vec2::splat(24.0)),
            )
        });
        cross.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !busy, label.clone()));
        if !busy {
            let lit = cross.hovered() || cross.has_focus();
            let color = if lit { theme::TEXT } else { theme::DIM };
            draw_cross(ui, cross.rect.center(), color);
        }
        if field.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                row.typed.clone_from(&row.target_name);
            }
            self.finish_typing(i);
        }
        cross.on_hover_text("Remove from the list").clicked()
    }

    fn options(&mut self, ui: &mut Ui) {
        ui.columns(3, |ui| {
            let presets = [
                ("Discord", Preset::Discord),
                ("WhatsApp", Preset::WhatsApp),
                ("Custom", Preset::Custom),
            ];
            for (ui, (name, preset)) in ui.iter_mut().zip(presets) {
                let selected = self.settings.preset == preset;
                let button = Button::selectable(selected, name).frame_when_inactive(true);
                if ui.add_sized([ui.available_width(), 38.0], button).clicked() {
                    self.settings.preset = preset;
                }
            }
        });
        ui.add_space(6.0);
        // Always the same height, so the list does not jump when the preset changes
        ui.allocate_ui(vec2(ui.available_width(), 3.0 * 36.0 + 2.0 * 8.0), |ui| {
            ui.set_min_height(ui.available_height());
            match self.settings.preset {
                Preset::Discord => {
                    choice(ui, "Limit", &settings::DISCORD_LIMITS, &mut self.settings.discord_mb);
                    note(ui, "Resolution and frame rate adapt automatically to stay sharp below the limit.");
                }
                Preset::WhatsApp => {
                    note(ui, &format!("The video stays below {WHATSAPP_MB} MB."));
                    note(ui, "Resolution and frame rate adapt automatically.");
                }
                Preset::Custom => self.custom_options(ui),
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let before = self.settings.format;
            small_choice(
                ui,
                "Format",
                110.0,
                &settings::FORMATS,
                &mut self.settings.format,
            );
            if self.settings.format != before {
                for row in &mut self.rows {
                    let name = names::with_format(&row.target_name, self.settings.format);
                    row.rename(name);
                }
            }
            ui.add_space(12.0);
            small_choice(
                ui,
                "Codec",
                185.0,
                &settings::CODECS,
                &mut self.settings.h265,
            );
            if self.gpu_works == Some(true) {
                ui.add_space(12.0);
                small_choice(ui, "Use", 145.0, &settings::DEVICES, &mut self.settings.gpu);
            }
        });
        // Its place is kept when there is nothing to say, for the same reason
        let text = self.warning().unwrap_or_default();
        ui.add_sized(
            [ui.available_width(), 20.0],
            Label::new(RichText::new(text).size(13.0).color(theme::WARNING)).truncate(),
        );
    }

    fn custom_options(&mut self, ui: &mut Ui) {
        let s = &mut self.settings;
        ui.columns(2, |ui| {
            let [left, right] = ui else { unreachable!() };
            left.spacing_mut().item_spacing.y = 8.0;
            right.spacing_mut().item_spacing.y = 8.0;
            choice(left, "Mode", &settings::BY_SIZE, &mut s.by_size);
            if s.by_size {
                labeled(left, "Maximum size", |ui| {
                    let value = egui::DragValue::new(&mut s.max_mb)
                        .range(1.0..=100_000.0)
                        .max_decimals(1)
                        .suffix(" MB");
                    ui.add_sized([ui.available_width(), 36.0], value)
                        .on_hover_text("Click to type, or drag to change");
                });
            } else {
                choice(left, "Quality", &settings::QUALITIES, &mut s.quality);
            }
            if !(s.gpu && self.gpu_works == Some(true)) {
                choice(left, "Speed", &settings::SPEEDS, &mut s.speed);
            }
            choice(
                right,
                "Resolution",
                &settings::RESOLUTIONS,
                &mut s.resolution,
            );
            choice(
                right,
                "Frame rate",
                &settings::FRAME_RATES,
                &mut s.frame_rate,
            );
            choice(right, "Audio", &settings::AUDIO, &mut s.audio_kbps);
        });
    }

    fn warning(&self) -> Option<&'static str> {
        let all_mp4 = match self.rows.is_empty() {
            true => self.settings.format == Format::Mp4,
            false => self
                .rows
                .iter()
                .all(|r| names::extension(&r.target_name) == "mp4"),
        };
        if all_mp4 && !self.settings.h265 {
            return None;
        }
        match self.settings.preset {
            Preset::Discord => Some(
                "On Discord this may not play in chat for everyone. The safest choice is .mp4 with H.264.",
            ),
            Preset::WhatsApp => Some(
                "WhatsApp may reject this or only send it as a document. The safest choice is .mp4 with H.264.",
            ),
            Preset::Custom => None,
        }
    }

    fn folder(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label("Save to");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let free = self.work.is_none();
                if ui
                    .add_enabled(free && !self.dialog_open, Button::new("Change"))
                    .clicked()
                {
                    self.pick_folder();
                }
                if self.settings.folder.is_some()
                    && ui
                        .add_enabled(free, Button::new("Next to original"))
                        .clicked()
                {
                    self.settings.folder = None;
                }
                let text = match &self.settings.folder {
                    Some(folder) => folder.display().to_string(),
                    None => "Same folder as the original video".into(),
                };
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(text).color(theme::DIM)).truncate());
                });
            });
        });
    }

    fn bottom(&mut self, ui: &mut Ui) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let stopping = self.work.as_ref().is_some_and(|w| w.stopper.is_stopped());
            let (text, enabled) = match &self.work {
                Some(_) => ("Stop", !stopping),
                None => ("Compress", !self.rows.is_empty()),
            };
            let text = RichText::new(text).family(theme::bold());
            let button = Button::selectable(enabled, text).min_size(vec2(122.0, 42.0));
            if ui
                .add_enabled(enabled, button.frame_when_inactive(true))
                .clicked()
            {
                match &self.work {
                    Some(work) => work.stopper.stop(),
                    None => self.start(),
                }
            }
            let open = ui.add_enabled(self.last_output.is_some(), Button::new("Open folder"));
            if let (true, Some(folder)) = (open.clicked(), &self.last_output) {
                let _ = open::that_detached(folder);
            }
            let size = vec2(ui.available_width(), 10.0);
            let (rect, bar) = ui.allocate_exact_size(size, Sense::hover());
            bar.widget_info(|| {
                let mut info = egui::WidgetInfo::new(egui::Role::ProgressIndicator);
                info.value = Some(f64::from(self.progress) * 100.0);
                info
            });
            ui.painter().rect_filled(rect, 5.0, theme::CONTROL);
            if self.progress > 0.0 {
                let mut filled = rect;
                filled.set_width((rect.width() * self.progress.min(1.0)).max(10.0));
                ui.painter().rect_filled(filled, 5.0, theme::ACCENT);
            }
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if !self.rejected.is_empty() {
            let modal = theme::modal(ctx, "rejected").show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(RichText::new("Some files were not added").family(theme::bold()));
                ui.add_space(4.0);
                ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.label(RichText::new(self.rejected.join("\n")).color(theme::DIM));
                });
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.button("OK").clicked()
                })
                .inner
            });
            if modal.inner || modal.should_close() {
                self.rejected.clear();
            }
        }
        if self.asking_to_quit {
            let modal = theme::modal(ctx, "quit").show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(RichText::new("Compression in progress").family(theme::bold()));
                ui.add_space(4.0);
                ui.label("Stop everything and quit?");
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let keep = ui.button("Keep going").clicked();
                    (keep, ui.button("Stop and quit").clicked())
                })
                .inner
            });
            let (keep, quit) = modal.inner;
            if quit {
                self.stop_and_wait();
                self.asking_to_quit = false;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else if keep || modal.should_close() {
                self.asking_to_quit = false;
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        if ctx.input(|i| i.viewport().close_requested()) && self.work.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.asking_to_quit = true;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if self.work.is_none() {
            self.add_videos(dropped);
        }
        let gap = |ui: &mut Ui| ui.add_space(14.0);
        let page = Frame::new().fill(theme::BACKGROUND).inner_margin(20);
        egui::CentralPanel::default().frame(page).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            self.header(ui);
            gap(ui);
            // The list takes whatever the parts below, measured in the previous frame, leave free
            let id = ui.scope_id().with("lower part");
            let lower = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(420.0);
            let height = (ui.available_height() - lower).max(110.0);
            let size = vec2(ui.available_width(), height);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            self.list(&mut ui.new_child(UiBuilder::new().max_rect(rect)));

            let top = ui.cursor().top();
            gap(ui);
            let panel = Frame::new()
                .fill(theme::PANEL)
                .corner_radius(10)
                .inner_margin(16);
            panel.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.add_enabled_ui(self.work.is_none(), |ui| self.options(ui));
            });
            gap(ui);
            self.folder(ui);
            gap(ui);
            ui.allocate_ui(vec2(ui.available_width(), 42.0), |ui| self.bottom(ui));
            let measured = ui.cursor().top() - top;
            if (measured - lower).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, measured));
                ui.ctx().request_repaint();
            }
        });
        self.dialogs(ui.ctx());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_and_wait();
        self.save_settings();
    }
}

fn compress_all(
    queue: Vec<(usize, PathBuf, PathBuf)>,
    options: &Options,
    stopper: &Stopper,
    outbox: &Outbox<WorkEvent>,
) {
    for (i, source, target) in queue {
        let progress = |fraction, text| outbox.send(WorkEvent::Progress(i, fraction, text));
        let result = engine::compress(&source, &target, options, stopper, &progress);
        outbox.send(WorkEvent::Finished(i, result));
    }
    // The window only learns that this thread is over if it wakes up after the end
    let ctx = outbox.ctx.clone();
    thread::spawn(move || {
        thread::sleep(std::time::Duration::from_millis(30));
        ctx.request_repaint();
    });
}

fn show_result(row: &mut Row, finished: &Finished) {
    let after = std::fs::metadata(&finished.path).map_or(0, |m| m.len());
    let change = (after as f64 / row.size.max(1) as f64 - 1.0) * 100.0;
    row.set(
        State::Done,
        format!("Done: {} ({change:+.0}%)", names::size(after)),
    );
    row.status_details = finished.path.display().to_string();
    if finished.fell_back {
        row.status_details += "\nThe graphics card could not do it: the processor did the work.";
    }
}

// --- small pieces of the window ---

/// The cells of one row of the list: video, name, size, status, remove.
struct Columns([Rect; 5]);

impl Columns {
    fn next_row(ui: &mut Ui, height: f32, space: f32) -> Self {
        const FIXED: [f32; 3] = [84.0, 190.0, 26.0];
        const GAP: f32 = 12.0;
        let width = ui.available_width();
        let (row, _) = ui.allocate_exact_size(vec2(width, height + space), Sense::hover());
        let flexible = (width - FIXED.iter().sum::<f32>() - 4.0 * GAP).max(0.0) / 2.0;
        let mut x = row.left();
        Self([flexible, flexible, FIXED[0], FIXED[1], FIXED[2]].map(|w| {
            let cell = Rect::from_min_size(Pos2::new(x, row.top()), vec2(w, height));
            x += w + GAP;
            cell
        }))
    }
}

fn in_cell<R>(ui: &mut Ui, cell: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let layout = Layout::left_to_right(Align::Center);
    add(&mut ui.new_child(UiBuilder::new().max_rect(cell).layout(layout)))
}

fn draw_cross(ui: &Ui, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    for direction in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
        ui.painter()
            .line_segment([center - direction, center + direction], stroke);
    }
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::DIM));
}

fn labeled<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) {
    ui.horizontal(|ui| {
        let (cell, _) = ui.allocate_exact_size(vec2(96.0, 36.0), Sense::hover());
        in_cell(ui, cell, |ui| ui.label(label));
        add(ui);
    });
}

fn choice<T: PartialEq + Copy>(ui: &mut Ui, label: &str, choices: &[(&str, T)], value: &mut T) {
    labeled(ui, label, |ui| {
        combo(ui, label, ui.available_width(), choices, value)
    });
}

fn small_choice<T: PartialEq + Copy>(
    ui: &mut Ui,
    label: &str,
    width: f32,
    choices: &[(&str, T)],
    value: &mut T,
) {
    ui.label(label);
    combo(ui, label, width, choices, value);
}

fn combo<T: PartialEq + Copy>(
    ui: &mut Ui,
    label: &str,
    width: f32,
    choices: &[(&str, T)],
    value: &mut T,
) {
    let current = choices
        .iter()
        .find(|(_, v)| v == value)
        .map_or("", |(text, _)| text);
    let response = egui::ComboBox::from_id_salt(label)
        .width(width)
        .selected_text(current)
        .icon(|ui, rect, visuals, _| {
            let c = rect.center();
            let points = [
                c + vec2(-4.0, -2.0),
                c + vec2(0.0, 2.0),
                c + vec2(4.0, -2.0),
            ];
            ui.painter()
                .line(points.to_vec(), Stroke::new(1.6, visuals.text_color()));
        })
        .show_ui(ui, |ui| {
            for (text, choice) in choices {
                ui.selectable_value(value, *choice, *text);
            }
        })
        .response;
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, label);
        info.current_text_value = Some(current.to_owned());
        info
    });
}
