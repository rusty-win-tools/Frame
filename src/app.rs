use crate::{
    jobs::{self, Report, ScanOptions, Status, Task},
    player::Player,
};
use ::frame::{
    catalog::{Catalog, Hit, PAGE_SIZE, Page, Video, timestamp},
    media::SECOND,
    ocr, slides,
};
use pulse_ui::{self as kit, Latest, Shell, eframe, egui::*};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

const SEARCH: usize = 0;
const LIBRARY: usize = 1;
const CHAPTERS: usize = 2;
const SUBTITLES: usize = 3;
const ACTIVITY: usize = 4;

struct Opened {
    db: Arc<Catalog>,
    videos: Vec<Video>,
    languages: anyhow::Result<Vec<String>>,
}

enum Confirm {
    Add(Vec<PathBuf>),
    Remove(Video),
    Export(Video),
    Subtitle(Proposal),
}

struct Thumbnail {
    hit: Hit,
    image: TextureHandle,
}

struct Results<T> {
    task: Option<Task<Page<T>>>,
    page: Option<Page<T>>,
    offset: usize,
    error: String,
}

impl<T: Send + 'static> Results<T> {
    fn new() -> Self {
        Self {
            task: None,
            page: None,
            offset: 0,
            error: String::new(),
        }
    }

    fn start(&mut self, task: anyhow::Result<Task<Page<T>>>) {
        self.error.clear();
        self.page = None;
        match task {
            Ok(task) => self.task = Some(task),
            Err(e) => self.error = format!("{e:#}"),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(result) = Task::poll(&mut self.task, ctx) {
            match result {
                Ok(page) => self.page = Some(page),
                Err(e) => self.error = format!("{e:#}"),
            }
        }
    }

    fn paging(&mut self, ui: &mut Ui, t: kit::Palette) -> bool {
        if !self.error.is_empty() {
            ui.colored_label(t.danger, &self.error);
        }
        if self.task.is_some() {
            ui.spinner();
        }
        let Some(page) = &self.page else { return false };
        if page.total == 0 {
            return false;
        }
        ui.horizontal(|ui| {
            let label = format!(
                "{}–{} of {}",
                self.offset + 1,
                self.offset + page.items.len(),
                page.total
            );
            ui.label(kit::small(t, label));
            if page.total > PAGE_SIZE {
                if ui
                    .add_enabled(self.offset >= PAGE_SIZE, Button::new("Previous"))
                    .clicked()
                {
                    self.offset -= PAGE_SIZE;
                    return true;
                }
                if ui
                    .add_enabled(self.offset + PAGE_SIZE < page.total, Button::new("Next"))
                    .clicked()
                {
                    self.offset += PAGE_SIZE;
                    return true;
                }
            }
            false
        })
        .inner
    }
}

pub struct Frame {
    shell: Shell,
    page: usize,
    opening: Option<Task<Opened>>,
    db: Option<Arc<Catalog>>,
    videos: Vec<Video>,
    languages: Vec<String>,
    ocr_error: String,
    options: ScanOptions,
    confirm: Option<Confirm>,
    work: Option<Task<Report>>,
    updates: Arc<Latest<Status>>,
    status: Option<Status>,
    cancellable: bool,
    report: Report,
    problem: String,
    query: String,
    scope: Option<u64>,
    search_after: Option<Instant>,
    matches: Results<Hit>,
    chosen: Option<u64>,
    chapter_source: Option<u64>,
    chapters: Results<Thumbnail>,
    player: Option<Player>,
    studio: Studio,
}

impl Frame {
    pub fn new(cc: &eframe::CreationContext<'_>, shell: Shell) -> Self {
        let mut app = Self {
            shell,
            page: SEARCH,
            opening: None,
            db: None,
            videos: Vec::new(),
            languages: Vec::new(),
            ocr_error: String::new(),
            options: ScanOptions::default(),
            confirm: None,
            work: None,
            updates: Latest::new(&cc.egui_ctx),
            status: None,
            cancellable: false,
            report: Report::default(),
            problem: String::new(),
            query: String::new(),
            scope: None,
            search_after: None,
            matches: Results::new(),
            chosen: None,
            chapter_source: None,
            chapters: Results::new(),
            player: None,
            studio: Studio::default(),
        };
        app.open_index(&cc.egui_ctx);
        app
    }

    fn open_index(&mut self, ctx: &Context) {
        let path = self.shell.dir.join("library.redb");
        self.problem.clear();
        let task = Task::start(ctx, "Open index", move |_| {
            let db = Arc::new(Catalog::open(&path)?);
            Ok(Opened {
                videos: db.videos()?,
                db,
                languages: ocr::languages(),
            })
        });
        match task {
            Ok(task) => self.opening = Some(task),
            Err(e) => self.problem = format!("Cannot load library: {e}"),
        }
    }

    fn video(&self, id: u64) -> Option<&Video> {
        self.videos.iter().find(|v| v.id == id)
    }

    fn refresh(&mut self, videos: Vec<Video>) {
        self.videos = videos;
        self.studio.refresh(&self.videos);
        if self.chosen.and_then(|id| self.video(id)).is_none() {
            self.chosen = self.videos.first().map(|v| v.id);
        }
        if self.scope.and_then(|id| self.video(id)).is_none() {
            self.scope = None;
        }
        self.player = None;
        self.chapters = Results::new();
        self.chapter_source = None;
        self.queue_search(false);
    }

    fn queue_search(&mut self, debounce: bool) {
        self.matches = Results::new();
        let delay = if debounce {
            Duration::from_millis(200)
        } else {
            Duration::ZERO
        };
        self.search_after = Some(Instant::now() + delay);
    }

    fn search(&mut self, ctx: &Context) {
        self.search_after = None;
        if (self.query.trim().is_empty() && self.scope.is_none()) || self.videos.is_empty() {
            return;
        }
        let Some(db) = self.db.clone() else { return };
        let (query, scope, offset) = (self.query.clone(), self.scope, self.matches.offset);
        self.matches
            .start(Task::start(ctx, "Search OCR", move |cancel| {
                db.search(&query, scope, offset, || cancel.load(Ordering::Acquire))
            }));
    }

    fn load_chapters(&mut self, ctx: &Context) {
        let (Some(db), Some(id)) = (self.db.clone(), self.chosen) else {
            return;
        };
        if self.chapter_source != Some(id) {
            self.chapters = Results::new();
            self.chapter_source = Some(id);
        }
        let offset = self.chapters.offset;
        let textures = ctx.clone();
        self.chapters
            .start(Task::start(ctx, "Visual chapters", move |cancel| {
                let page = db.chapters(id, offset)?;
                let mut items = Vec::new();
                for chapter in page.items {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    let small = chapter.thumbnail;
                    let image = ColorImage::from_rgb(
                        [small.width() as _, small.height() as _],
                        small.as_raw(),
                    );
                    items.push(Thumbnail {
                        hit: chapter.hit,
                        image: textures.load_texture("chapter", image, TextureOptions::LINEAR),
                    });
                }
                Ok(Page {
                    items,
                    total: page.total,
                })
            }));
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(result) = Task::poll(&mut self.opening, ctx) {
            match result {
                Ok(opened) => {
                    self.db = Some(opened.db);
                    self.refresh(opened.videos);
                    match opened.languages {
                        Ok(tags) => self.languages = tags,
                        Err(e) => self.ocr_error = format!("{e:#}"),
                    }
                }
                Err(e) => self.problem = format!("{e:#}"),
            }
        }
        if let Some(update) = self.updates.take() {
            self.status = Some(update);
        }
        if let Some(result) = Task::poll(&mut self.work, ctx) {
            self.status = None;
            match result {
                Ok(mut report) => {
                    if let Some(videos) = report.videos.take() {
                        self.refresh(videos);
                    }
                    if let Some(update) = report.subtitles.take() {
                        self.subtitle_update(update);
                    }
                    if !report.summary.is_empty() {
                        self.shell.notice(&report.summary);
                        self.report = report;
                    }
                }
                Err(e) => self.problem = format!("{e:#}"),
            }
        }
        if let Some(when) = self.search_after {
            if Instant::now() >= when {
                self.search(ctx);
            } else {
                ctx.request_repaint_after(when.saturating_duration_since(Instant::now()));
            }
        }
        self.matches.poll(ctx);
        self.chapters.poll(ctx);
        if let Some(player) = &mut self.player {
            if !matches!(self.page, SEARCH | CHAPTERS | SUBTITLES) {
                player.pause(ctx);
            }
            player.poll(ctx);
        }
    }

    fn free(&self) -> bool {
        self.db.is_some() && self.work.is_none() && self.confirm.is_none()
    }

    fn choose(&mut self, folder: bool) {
        if !self.free() {
            return;
        }
        let picker = rfd::FileDialog::new();
        let paths = if folder {
            picker
                .set_title("Choose a video folder")
                .pick_folder()
                .map(|p| vec![p])
        } else {
            picker
                .set_title("Choose local videos")
                .add_filter("Video", jobs::EXTENSIONS)
                .pick_files()
        };
        if let Some(paths) = paths {
            self.confirm = Some(Confirm::Add(paths));
        }
    }

    fn begin(&mut self, task: anyhow::Result<Task<Report>>, label: &str, cancellable: bool) {
        self.problem.clear();
        self.report = Report::default();
        self.cancellable = cancellable;
        match task {
            Ok(task) => {
                self.work = Some(task);
                self.status = Some(Status {
                    label: label.to_owned(),
                    detail: String::new(),
                    fraction: 0.,
                });
            }
            Err(e) => self.problem = format!("Cannot start task: {e:#}"),
        }
    }

    fn confirmed(&mut self, ctx: &Context, action: Confirm) {
        let Some(db) = self.db.clone() else { return };
        self.updates = Latest::new(ctx);
        let updates = self.updates.clone();
        match action {
            Confirm::Add(paths) => {
                let options = self.options.clone();
                self.options.force = false;
                let task = Task::start(ctx, "Index video", move |cancel| {
                    jobs::scan(&db, paths, options, &updates, cancel)
                });
                self.page = LIBRARY;
                self.begin(task, "Finding videos…", true);
            }
            Confirm::Remove(video) => {
                let task = Task::start(ctx, "Remove from index", move |_| {
                    db.remove(video.id)?;
                    Ok(Report {
                        summary: format!("Removed {} from the index", video.name()),
                        videos: Some(db.videos()?),
                        ..Default::default()
                    })
                });
                self.begin(task, "Updating library…", false);
            }
            Confirm::Export(video) => {
                let Some(folder) = rfd::FileDialog::new()
                    .set_title("Export chapter slides to a folder")
                    .pick_folder()
                else {
                    return;
                };
                let task = Task::start(ctx, "Export slides", move |cancel| {
                    let times = db.chapter_times(video.id)?;
                    let mut previous = None;
                    let count = slides::export(&video, &times, &folder, |i| {
                        if previous != Some(i) {
                            updates.post(Status {
                                label: format!("Saving slide {} of {}", i + 1, times.len()),
                                detail: timestamp(times[i]),
                                fraction: i as f32 / times.len() as f32,
                            });
                            previous = Some(i);
                        }
                        cancel.load(Ordering::Acquire)
                    })?;
                    let state = if count == times.len() {
                        "Saved"
                    } else {
                        "Cancelled • saved"
                    };
                    Ok(Report {
                        summary: format!("{state} {count} slides in {}", folder.display()),
                        ..Default::default()
                    })
                });
                self.begin(task, "Preparing slides…", true);
            }
            Confirm::Subtitle(proposal) => self.confirm_subtitles(ctx, proposal),
        }
    }

    fn capture(&mut self, ctx: &Context) {
        if !self.free() {
            return;
        }
        let Some(player) = &mut self.player else {
            return;
        };
        if player.image.is_none() {
            return;
        }
        player.pause(ctx);
        let (video, pts) = (player.video.clone(), player.pts);
        let path = rfd::FileDialog::new()
            .set_title("Save full-resolution slide")
            .add_filter("PNG image", &["png"])
            .set_file_name(slides::name(&video, pts))
            .save_file();
        if let Some(path) = path {
            let task = Task::start(ctx, "Capture slide", move |_| {
                slides::capture(&video, pts, &path)?;
                Ok(Report {
                    summary: format!("Saved {}", path.display()),
                    ..Default::default()
                })
            });
            self.begin(task, "Saving slide…", false);
        }
    }

    fn confirmation(&mut self, ctx: &Context) {
        let t = self.shell.t;
        let Some(action) = self.confirm.as_ref() else {
            return;
        };
        let (title, verb) = match action {
            Confirm::Add(_) => ("Index on-screen text", "Index videos"),
            Confirm::Remove(_) => ("Remove from the library?", "Remove index"),
            Confirm::Export(_) => ("Export visual chapters", "Choose folder"),
            Confirm::Subtitle(proposal) => proposal.buttons(),
        };
        let mut proceed = false;
        let close = kit::dialog(ctx, t, title, |ui| {
            match action {
                Confirm::Add(paths) => {
                    if paths.len() == 1 {
                        let path = paths[0].display().to_string();
                        ui.add(Label::new(&path).truncate()).on_hover_text(&path);
                    } else {
                        ui.label(format!("{} selected items", paths.len()));
                    }
                    ui.label("Store paths, timestamps, recognized text and small chapter previews in the local index. Original videos stay unchanged.");
                    let o = &mut self.options;
                    ui.horizontal(|ui| {
                        ui.label("Sample every");
                        ComboBox::from_id_salt("stride")
                            .selected_text(format!("{} s", o.step_ms as f32 / 1000.))
                            .show_ui(ui, |ui| {
                                for ms in [250, 500, 1000, 2000, 5000, 10000, 30000] {
                                    ui.selectable_value(
                                        &mut o.step_ms,
                                        ms,
                                        format!("{} s", ms as f32 / 1000.),
                                    );
                                }
                            });
                    });
                    ui.label(kit::small(t, "Shorter intervals find briefer text but take more time and space. Only sampled frames are indexed."));
                    ui.horizontal(|ui| {
                        ui.label("Windows OCR");
                        ComboBox::from_id_salt("language")
                            .selected_text(if o.language.is_empty() {
                                "Windows default"
                            } else {
                                &o.language
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut o.language,
                                    String::new(),
                                    "Windows default",
                                );
                                for tag in &self.languages {
                                    ui.selectable_value(&mut o.language, tag.clone(), tag);
                                }
                            });
                    });
                    ui.checkbox(&mut o.recursive, "Include subfolders");
                    ui.checkbox(&mut o.force, "Reindex even if nothing changed");
                    if !self.ocr_error.is_empty() {
                        ui.colored_label(t.danger, &self.ocr_error);
                    }
                }
                Confirm::Remove(video) => {
                    ui.label(video.path.display().to_string());
                    ui.label("Remove all locally indexed text, timestamps, chapter previews and saved or unsaved subtitle drafts for this video. This cannot be undone. The video and exported files are not deleted.");
                }
                Confirm::Export(video) => {
                    ui.label(format!(
                        "Save {} full-resolution PNGs from {}?",
                        video.chapters,
                        video.name()
                    ));
                    ui.label("Use an empty folder. Existing files will not be replaced. If you cancel, any completed slides remain.");
                }
                Confirm::Subtitle(proposal) => proposal.explain(ui),
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    return true;
                }
                let enabled = !matches!(action, Confirm::Add(_)) || self.ocr_error.is_empty();
                proceed = ui
                    .add_enabled_ui(enabled, |ui| kit::primary(ui, t, verb))
                    .inner
                    .clicked();
                proceed
            })
            .inner
        });
        if close
            && let Some(action) = self.confirm.take()
            && proceed
        {
            self.confirmed(ctx, action);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        kit::header(
            ui,
            [
                "Find on-screen text",
                "Video library",
                "Visual chapters",
                "Timed subtitles",
                "Activity & privacy",
            ][self.page],
            |ui| {
                ui.add_enabled_ui(self.free(), |ui| {
                    if kit::primary(ui, t, "Add videos")
                        .on_hover_text("Select files  (Ctrl+O)")
                        .clicked()
                    {
                        self.choose(false);
                    }
                    if ui.button("Add folder").clicked() {
                        self.choose(true);
                    }
                });
            },
        );
        if let Some(status) = &self.status
            && let Some(work) = &self.work
        {
            kit::panel(ui, t, |ui| {
                ui.horizontal(|ui| {
                    if self.cancellable && ui.button("Cancel").clicked() {
                        work.cancel();
                        self.cancellable = false;
                    }
                    ui.spinner();
                    ui.add(Label::new(&status.label).truncate())
                        .on_hover_text(&status.label);
                });
                kit::meter(ui, t, status.fraction, t.accent);
                if !status.detail.is_empty() {
                    ui.label(kit::small(t, &status.detail));
                }
            });
        }
        if !self.problem.is_empty() {
            ui.colored_label(t.danger, &self.problem);
        }
        if self.page != ACTIVITY && !self.report.issues.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(t.warning, &self.report.summary);
                if ui.button("Review issues").clicked() {
                    self.page = ACTIVITY;
                }
            });
        }
    }

    fn library(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            kit::badge(ui, t, &format!("{} videos", self.videos.len()));
            ui.label(kit::small(
                t,
                "Click a video for its actions, or drop files and folders here.",
            ));
        });
        kit::row(
            ui,
            t,
            &[
                ("Video", 0.43, Align::Min),
                ("Duration", 0.22, Align::Min),
                ("With text", 0.19, Align::Max),
                ("Chapters", 0.16, Align::Max),
            ],
            true,
            false,
        );
        let chosen = self.chosen;
        let mut browse = None;
        let mut chapters = None;
        ScrollArea::vertical()
            .id_salt("videos")
            .max_height(290.)
            .show_rows(ui, kit::ROW, self.videos.len(), |ui, rows| {
                for i in rows {
                    let video = &self.videos[i];
                    let response = kit::row(
                        ui,
                        t,
                        &[
                            (&video.name(), 0.43, Align::Min),
                            (&timestamp(video.duration), 0.22, Align::Min),
                            (
                                &format!("{}/{}", video.readable, video.samples),
                                0.19,
                                Align::Max,
                            ),
                            (&video.chapters.to_string(), 0.16, Align::Max),
                        ],
                        false,
                        chosen == Some(video.id),
                    )
                    .on_hover_text(video.path.display().to_string());
                    if response.clicked() {
                        self.chosen = Some(video.id);
                    }
                    if response.double_clicked() {
                        if video.samples == 0 {
                            self.page = SUBTITLES;
                        } else {
                            chapters = Some(video.id);
                        }
                    }
                    response.context_menu(|ui| {
                        if ui.button("Edit subtitles").clicked() {
                            self.chosen = Some(video.id);
                            self.page = SUBTITLES;
                            ui.close();
                        }
                        if video.samples > 0 && ui.button("Browse recognized text").clicked() {
                            browse = Some(video.id);
                            ui.close();
                        }
                        if video.samples > 0 && ui.button("View visual chapters").clicked() {
                            chapters = Some(video.id);
                            ui.close();
                        }
                        if ui.button("Copy path").clicked() {
                            ui.ctx().copy_text(video.path.display().to_string());
                            ui.close();
                        }
                    });
                }
            });
        if let Some(video) = self.chosen.and_then(|id| self.video(id)).cloned() {
            kit::panel(ui, t, |ui| {
                let path = video.path.display().to_string();
                ui.add(Label::new(kit::section(video.name())).truncate())
                    .on_hover_text(&path);
                ui.add(Label::new(kit::small(t, &path)).truncate())
                    .on_hover_text(&path);
                let detail = if video.samples == 0 {
                    "Linked for subtitles · no OCR index yet".into()
                } else {
                    format!(
                        "{}   •   {} OCR   •   every {} s",
                        kit::bytes(video.size),
                        video.language,
                        video.step_ms as f32 / 1000.
                    )
                };
                ui.label(kit::small(t, detail));
                ui.horizontal_wrapped(|ui| {
                    if video.samples > 0 && kit::primary(ui, t, "Browse text").clicked() {
                        browse = Some(video.id);
                    }
                    if video.chapters > 0 && ui.button("Chapters").clicked() {
                        chapters = Some(video.id);
                    }
                    if ui.button("Subtitles").clicked() {
                        self.page = SUBTITLES;
                    }
                    if ui.button("Show file").clicked()
                        && let Err(e) = kit::native::reveal(&video.path)
                    {
                        self.problem = format!("Cannot locate video: {e}");
                    }
                    if ui
                        .add_enabled(
                            self.free(),
                            Button::new(if video.samples == 0 {
                                "Index OCR…"
                            } else {
                                "Reindex…"
                            }),
                        )
                        .clicked()
                    {
                        self.options.force = true;
                        self.options.step_ms = video.step_ms;
                        self.options.language = video.language.clone();
                        self.confirm = Some(Confirm::Add(vec![video.path.clone()]));
                    }
                    if ui
                        .add_enabled(self.free(), Button::new("Remove…"))
                        .clicked()
                    {
                        self.confirm = Some(Confirm::Remove(video));
                    }
                });
            });
        }
        if let Some(id) = browse {
            self.chosen = Some(id);
            self.scope = Some(id);
            self.query.clear();
            self.page = SEARCH;
            self.queue_search(false);
        } else if let Some(id) = chapters {
            self.chosen = Some(id);
            self.page = CHAPTERS;
        }
    }

    fn show_hit(&mut self, ctx: &Context, hit: Hit) {
        if let Some(video) = self.video(hit.id).cloned() {
            self.chosen = Some(video.id);
            self.player = Some(Player::open(ctx, video, hit));
        }
    }

    fn active(&self, hit: &Hit) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| p.origin.id == hit.id && p.origin.pts == hit.pts)
    }

    fn hits(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let mut selected = None;
        if self.matches.paging(ui, t) {
            self.search(ui.ctx());
        }
        if self.query.trim().is_empty() && self.scope.is_none() {
            kit::empty(
                ui,
                t,
                "\u{e721}",
                "Search the pixels",
                "Enter part of a title, code sample or label, or choose one video to browse its text.",
            );
            return;
        }
        let Some(page) = &self.matches.page else {
            return;
        };
        if page.total == 0 {
            kit::empty(
                ui,
                t,
                "\u{e721}",
                "No matching frames",
                "Try a shorter phrase or reindex with a shorter sample interval.",
            );
        }
        ScrollArea::vertical()
            .id_salt(("results", self.matches.offset))
            .max_height(475.)
            .show(ui, |ui| {
                for hit in &page.items {
                    let Some(video) = self.video(hit.id) else {
                        continue;
                    };
                    let title = format!("{}   {}", timestamp(hit.pts), video.name());
                    let response = kit::item(
                        ui,
                        t,
                        &title,
                        &hit.text.replace('\n', " "),
                        self.active(hit),
                    )
                    .on_hover_text(video.path.display().to_string());
                    if response.clicked() {
                        selected = Some(hit.clone());
                    }
                    response.context_menu(|ui| copy_actions(ui, hit));
                }
            });
        if let Some(hit) = selected {
            self.show_hit(ui.ctx(), hit);
        }
    }

    fn search_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let prev = (self.scope, self.query.clone());
        let response = ui
            .horizontal(|ui| {
                let title = self
                    .scope
                    .and_then(|id| self.video(id))
                    .map_or_else(|| "All videos".into(), Video::name);
                ComboBox::from_id_salt("search scope")
                    .width(175.)
                    .truncate()
                    .selected_text(title)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.scope, None, "All videos");
                        video_options(ui, &self.videos, &mut self.scope);
                    });
                if kit::glyph_button(ui, "\u{e711}", "Clear search").clicked() {
                    self.query.clear();
                }
                kit::search(
                    ui,
                    &mut self.query,
                    "Search the words visible in videos  (Ctrl+F)",
                    ui.available_width() - 26.,
                )
            })
            .inner;
        if prev.0 != self.scope || prev.1 != self.query {
            self.player = None;
            self.queue_search(true);
        } else if response.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter))
            && let Some(hit) = self
                .matches
                .page
                .as_ref()
                .and_then(|p| p.items.first())
                .cloned()
        {
            self.show_hit(ui.ctx(), hit);
        }
        ui.label(kit::small(t, "Search is case-insensitive. Click a match to seek to the first sampled frame with that text."));
        ui.columns(2, |cols| {
            self.hits(&mut cols[0]);
            self.preview(&mut cols[1]);
        });
    }

    fn chapter_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            let title = self
                .chosen
                .and_then(|id| self.video(id))
                .map_or_else(|| "Select a video".into(), Video::name);
            ComboBox::from_id_salt("chapter video")
                .width(ui.available_width() * 0.56)
                .truncate()
                .selected_text(title)
                .show_ui(ui, |ui| {
                    video_options(ui, &self.videos, &mut self.chosen);
                });
            if ui
                .add_enabled(
                    self.free()
                        && self
                            .chosen
                            .and_then(|id| self.video(id))
                            .is_some_and(|v| v.chapters > 0),
                    Button::new("Export slides…"),
                )
                .clicked()
                && let Some(video) = self.chosen.and_then(|id| self.video(id)).cloned()
            {
                self.confirm = Some(Confirm::Export(video));
            }
        });
        if self.player.as_ref().map(|p| p.video.id) != self.chosen {
            self.player = None;
        }
        if self
            .chosen
            .and_then(|id| self.video(id))
            .is_some_and(|v| v.samples == 0)
        {
            ui.label("Linked for subtitles only. Choose Index OCR in Library to detect chapters.");
            return;
        }
        if self.chapter_source != self.chosen {
            self.load_chapters(ui.ctx());
        }
        ui.label(kit::small(t, "First frame and detected scene or slide changes. Select a preview to jump to the original."));
        let mut selected = None;
        ui.columns(2, |cols| {
            let left = &mut cols[0];
            if self.chapters.paging(left, t) {
                self.load_chapters(left.ctx());
            }
            ScrollArea::vertical()
                .id_salt(("chapters", self.chosen, self.chapters.offset))
                .max_height(485.)
                .show(left, |ui| {
                    if let Some(page) = &self.chapters.page {
                        for chapter in &page.items {
                            let response = thumbnail(ui, t, chapter, self.active(&chapter.hit));
                            if response.clicked() {
                                selected = Some(chapter.hit.clone());
                            }
                            response.context_menu(|ui| copy_actions(ui, &chapter.hit));
                        }
                    }
                });
            self.preview(&mut cols[1]);
        });
        if let Some(hit) = selected {
            self.show_hit(ui.ctx(), hit);
        }
    }

    fn preview(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let free = self.free();
        let subtitles = self.page == SUBTITLES;
        let Some(player) = &mut self.player else {
            kit::empty(
                ui,
                t,
                "\u{e714}",
                "Frame preview",
                "Select a timestamp to inspect the source, play a silent preview or save a full-resolution PNG.",
            );
            return;
        };
        let mut capture = false;
        kit::panel(ui, t, |ui| {
            ui.add(Label::new(kit::section(player.video.name())).truncate())
                .on_hover_text(player.video.path.display().to_string());
            if !player.error.is_empty() {
                ui.colored_label(t.danger, &player.error);
                if ui.button("Retry").clicked() {
                    player.seek(ui.ctx(), player.pts, false);
                }
                return;
            }
            if let Some(texture) = &player.image {
                let size = texture.size_vec2();
                let scale = (ui.available_width() / size.x).min(265. / size.y);
                ui.vertical_centered(|ui| {
                    let image =
                        ui.add(Image::from_texture(texture).fit_to_exact_size(size * scale));
                    if subtitles {
                        self.studio
                            .overlay(ui, image.rect, player.video.id, player.position);
                    }
                });
            } else {
                ui.spinner();
            }
            let playhead = if subtitles {
                player.position
            } else {
                player.pts
            };
            let shown = player.scrub.unwrap_or(playhead as f64 / SECOND as f64);
            let mut position = shown;
            let duration = player.video.duration as f64 / SECOND as f64;
            ui.monospace(format!(
                "{} / {}",
                timestamp((shown * SECOND as f64) as i64),
                timestamp(player.video.duration)
            ));
            ui.spacing_mut().slider_width = ui.available_width().max(120.);
            let slider = ui.add(
                Slider::new(&mut position, 0.0..=duration)
                    .show_value(false)
                    .smart_aim(false),
            );
            if slider.dragged() {
                player.pause(ui.ctx());
                player.scrub = Some(position);
            } else if slider.drag_stopped() || slider.changed() {
                player.seek(ui.ctx(), (position * SECOND as f64).round() as i64, false);
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("−1 s").clicked() {
                    player.seek(ui.ctx(), playhead - SECOND, false);
                }
                if ui
                    .button(if player.playing { "Pause" } else { "Play" })
                    .on_hover_text("Silent preview  (Space)")
                    .clicked()
                {
                    player.toggle(ui.ctx());
                }
                if ui.button("+1 s").clicked() {
                    player.seek(ui.ctx(), playhead + SECOND, false);
                }
                if !subtitles
                    && ui
                        .add_enabled(free && player.image.is_some(), Button::new("Save slide"))
                        .on_hover_text("Save PNG  (Ctrl+S)")
                        .clicked()
                {
                    capture = true;
                }
            });
            if player.image.is_some() {
                ui.label(kit::small(
                    t,
                    format!("{} × {}   •   Silent preview", player.size.0, player.size.1),
                ));
            }
            if !subtitles && !player.origin.text.is_empty() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::small(t, "Recognized at"));
                    if ui.link(timestamp(player.origin.pts)).clicked() {
                        player.seek(ui.ctx(), player.origin.pts, false);
                    }
                });
                ScrollArea::vertical()
                    .id_salt("recognized")
                    .max_height(140.)
                    .show(ui, |ui| {
                        ui.add(Label::new(&player.origin.text).selectable(true).wrap())
                            .context_menu(|ui| copy_actions(ui, &player.origin));
                    });
            }
        });
        if capture {
            self.capture(ui.ctx());
        }
    }

    fn activity(&self, ui: &mut Ui) {
        let t = self.shell.t;
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Latest task"));
            if self.report.summary.is_empty() {
                ui.label(if self.work.is_some() {
                    "Working…"
                } else {
                    "No completed tasks in this session."
                });
            } else {
                ui.label(&self.report.summary);
                for issue in &self.report.issues {
                    ui.colored_label(t.warning, issue);
                }
            }
        });
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Local storage"));
            ui.label("Indexing uses Media Foundation and Windows OCR for the picture only. Transcribe speech is a separate, optional operation using the installed Microsoft SAPI recognizer and selected video’s first audio stream. No microphone, model download or video upload.");
            ui.label("Paths, timestamps, recognized text, saved subtitle drafts and chapter thumbnails remain in this local index. Use Library → Remove to forget a video without deleting its source or exports.");
            ui.label(kit::small(
                t,
                self.shell.dir.join("library.redb").display().to_string(),
            ));
            if !self.ocr_error.is_empty() {
                ui.colored_label(t.danger, &self.ocr_error);
            }
        });
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Keyboard"));
            for (key, action) in [
                ("Ctrl+O", "Choose videos"),
                ("Ctrl+F", "Focus text search"),
                ("Space", "Play or pause silent preview"),
                ("Left / Right", "Seek one second"),
                ("Ctrl+S", "Save subtitle draft or selected frame"),
                ("Ctrl+B", "Toggle sidebar"),
            ] {
                kit::property(ui, t, key, action);
            }
        });
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.confirm.is_some() || self.db.is_none() {
            return;
        }
        let dropped = kit::dropped(ctx);
        if !dropped.is_empty() {
            if self.free()
                && dropped.iter().any(|p| {
                    p.extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("srt") || e.eq_ignore_ascii_case("vtt")
                    })
                })
            {
                self.drop_subtitles(dropped);
            } else if self.free() {
                self.confirm = Some(Confirm::Add(dropped));
            } else {
                self.shell
                    .notice("Wait for the current task to finish before adding files.");
            }
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::O)) {
            self.choose(false);
        }
        if self.page != SUBTITLES && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F)) {
            self.page = SEARCH;
        }
        if matches!(self.page, SEARCH | CHAPTERS | SUBTITLES) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::S)) {
                if self.page == SUBTITLES {
                    self.save_draft(ctx);
                } else {
                    self.capture(ctx);
                }
            }
            if !ctx.wants_keyboard_input()
                && let Some(player) = &mut self.player
            {
                if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
                    player.toggle(ctx);
                } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
                    player.seek(ctx, player.position - SECOND, false);
                } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                    player.seek(ctx, player.position + SECOND, false);
                }
            }
        }
    }
}

impl eframe::App for Frame {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.confirm_unsaved(ctx);
        self.shortcuts(ctx);
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e721}", "Search"),
                ("\u{e8b7}", "Library"),
                ("\u{e8a9}", "Chapters"),
                ("\u{e8c1}", "Subtitles"),
                ("\u{e9d9}", "Activity"),
            ],
            "Ctrl+F   Find text",
        );
        let t = self.shell.t;
        kit::body(t).show(ctx, |ui| {
            self.header(ui);
            ScrollArea::vertical().id_salt(("page", self.page)).show(ui, |ui| {
                if self.opening.is_some() {
                    ui.spinner();
                    ui.label("Opening the local index…");
                } else if self.db.is_none() {
                    if ui.button("Retry").clicked() { self.open_index(ctx) }
                } else if self.page == ACTIVITY {
                    self.activity(ui);
                } else if self.page == SUBTITLES {
                    self.subtitle_page(ui);
                } else if self.videos.is_empty() {
                    if self.work.is_none() {
                        kit::empty(ui, t, "\u{e8b2}", "Find the moment a word appeared",
                            "Add videos or drop a folder. OCR reads the picture. Choose Subtitles for local speech or subtitle files.");
                        if ui.button("Open a video for subtitles").clicked() {
                            self.page = SUBTITLES;
                        }
                        kit::panel(ui, t, |ui| {
                            ui.label(kit::section("A local, searchable timeline"));
                            ui.label("1   Choose files and a sample interval. All decoding and OCR happen here.");
                            ui.label("2   Search a phrase and select a timestamp to seek the original video.");
                            ui.label("3   Browse slide changes and save selected frames at full resolution.");
                            ui.label(kit::small(t, "The index stores recognized text and small chapter previews. Review storage and privacy under Activity."));
                        });
                    }
                    if !self.ocr_error.is_empty() {
                        ui.colored_label(t.danger, &self.ocr_error);
                    }
                } else {
                    match self.page {
                        LIBRARY => self.library(ui),
                        CHAPTERS => self.chapter_page(ui),
                        _ => self.search_page(ui),
                    }
                }
            });
        });
        self.confirmation(ctx);
        self.shell.finish(ctx);
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.player = None;
        if let Some(job) = self.work.take() {
            job.join_on_exit();
        }
    }
}

fn video_options(ui: &mut Ui, videos: &[Video], selected: &mut Option<u64>) {
    for v in videos {
        ui.selectable_value(selected, Some(v.id), v.name())
            .on_hover_text(v.path.display().to_string());
    }
}

fn copy_actions(ui: &mut Ui, hit: &Hit) {
    if !hit.text.is_empty() && ui.button("Copy recognized text").clicked() {
        ui.ctx().copy_text(hit.text.clone());
        ui.close();
    }
    if ui.button("Copy timestamp").clicked() {
        ui.ctx().copy_text(timestamp(hit.pts));
        ui.close();
    }
}

fn thumbnail(ui: &mut Ui, t: kit::Palette, thumb: &Thumbnail, selected: bool) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 86.), Sense::click());
    let stamp = timestamp(thumb.hit.pts);
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            &stamp,
        )
    });
    let color = if selected {
        t.hover
    } else if response.hovered() || response.has_focus() {
        t.surface
    } else {
        t.panel
    };
    ui.painter().rect_filled(r, kit::RADIUS, color);
    let size = thumb.image.size_vec2();
    let image_area = Rect::from_min_size(r.min + vec2(9., 9.), vec2(110., 68.));
    let image = Rect::from_center_size(
        image_area.center(),
        size * (110. / size.x).min(68. / size.y),
    );
    ui.painter().image(
        thumb.image.id(),
        image,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
    let line =
        |y| Rect::from_min_size(r.min + vec2(128., y), vec2((r.width() - 136.).max(1.), 22.));
    kit::text(
        ui,
        line(17.),
        &stamp,
        kit::bold(kit::BODY),
        t.accent,
        Align::Min,
    );
    let title = thumb.hit.text.lines().next().unwrap_or("Scene change");
    kit::text(
        ui,
        line(46.),
        title,
        FontId::proportional(kit::CAPTION),
        t.ink,
        Align::Min,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}
mod studio;

pub(crate) use studio::Update as SubtitleUpdate;
use studio::{Proposal, Studio};
