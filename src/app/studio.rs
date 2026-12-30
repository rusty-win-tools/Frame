mod editor;

use super::*;
use ::frame::{
    media::Runtime,
    speech,
    subtitles::{Format, Source, TICKS_PER_MS, Track},
};
use editor::Editor;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Studio {
    drafts: HashMap<u64, Editor>,
    attempted: Option<u64>,
    discard: bool,
}

pub(crate) enum Update {
    Linked(u64),
    Open(Box<Editor>),
    Saved(u64),
}

pub(super) enum Input {
    Ocr,
    Speech,
    File(PathBuf),
}

pub(super) enum Proposal {
    Link(PathBuf),
    Build(Video, Input),
    Delete(u64, usize),
    Lift(u64, usize),
    Quit,
}

impl Proposal {
    pub(super) fn buttons(&self) -> (&'static str, &'static str) {
        match self {
            Self::Link(_) => ("Open video for subtitles?", "Open video"),
            Self::Build(_, Input::File(_)) => ("Import timed subtitles?", "Import"),
            Self::Build(_, Input::Ocr) => ("Use indexed on-screen text?", "Create OCR cues"),
            Self::Build(_, Input::Speech) => {
                ("Transcribe this video's audio?", "Transcribe locally")
            }
            Self::Delete(..) => ("Remove this cue?", "Remove"),
            Self::Lift(..) => ("Move cues above the controls?", "Move cues"),
            Self::Quit => ("Discard unsaved subtitle edits?", "Discard and close"),
        }
    }

    pub(super) fn explain(&self, ui: &mut Ui) {
        match self {
            Self::Link(path) => {
                ui.label(path.display().to_string());
                ui.label("Store this file’s path, size, modification time and duration in the local library. No OCR or audio recognition will run.");
            }
            Self::Build(video, input) => {
                ui.label(video.path.display().to_string());
                match input {
                    Input::Ocr => ui.label("Use visible text at sampled times, not spoken words. Each cue ends at a text change, blank or gap in sampling."),
                    Input::Speech => ui.label("Decode the first audio track in memory and use the first installed Microsoft desktop SAPI recognizer. No microphone, upload or model download. Up to one hour. Review speech accuracy and phrase timings."),
                    Input::File(path) => ui.label(format!("Read {} as UTF-8 plain cues. Formatting and settings other than WebVTT percentage lines are not preserved.", path.display())),
                };
                ui.label("Success replaces the working cues for this video, including unsaved changes. The saved draft remains unchanged until you choose Save draft.");
            }
            Self::Delete(_, index) => {
                ui.label(format!(
                    "Remove cue {} from this working draft? Save the draft to keep this change.",
                    index + 1
                ));
            }
            Self::Lift(_, count) => {
                ui.label(format!("Move the bottom edge of all {count} cues at risk of control overlap to 2% above the band, including hidden search results. Text and timing stay the same. Check long cues for clipping."));
            }
            Self::Quit => {
                ui.label("One or more videos have unsaved cues. Cancel and choose Save draft for each video you want to keep. Exported subtitle files are not deleted.");
            }
        }
    }
}

impl Studio {
    pub(super) fn refresh(&mut self, videos: &[Video]) {
        self.attempted = None;
        self.drafts.retain(|id, editor| {
            let Some(video) = videos.iter().find(|v| v.id == *id) else {
                return false;
            };
            editor.refresh_source(video);
            true
        });
    }

    pub(super) fn overlay(&self, ui: &Ui, image: Rect, id: u64, pts: i64) {
        if let Some(editor) = self.drafts.get(&id) {
            editor.overlay(ui, image, pts / TICKS_PER_MS);
        }
    }
}

impl Frame {
    pub(super) fn confirm_unsaved(&mut self, ctx: &Context) {
        if self.studio.discard || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.work.is_some() && !self.cancellable {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.shell
                .notice("Wait for the current operation to finish.");
        } else if self.studio.drafts.values().any(|e| e.dirty) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Subtitle(Proposal::Quit));
        }
    }

    pub(super) fn drop_subtitles(&mut self, mut paths: Vec<PathBuf>) {
        if paths.len() == 1
            && let Some(video) = self.chosen.and_then(|id| self.video(id)).cloned()
        {
            self.page = SUBTITLES;
            self.confirm = Some(Confirm::Subtitle(Proposal::Build(
                video,
                Input::File(paths.remove(0)),
            )));
        } else {
            self.shell
                .notice("Select a video in Subtitles, then drop one SRT or WebVTT file.");
        }
    }

    pub(super) fn confirm_subtitles(&mut self, ctx: &Context, proposal: Proposal) {
        let Some(db) = self.db.clone() else { return };
        match proposal {
            Proposal::Link(path) => {
                let task = Task::start(ctx, "Open subtitle video", move |_| {
                    let video = db.link_video(&path, &Runtime::start()?)?;
                    Ok(Report {
                        summary: format!("Opened {} for subtitles", video.name()),
                        videos: Some(db.videos()?),
                        subtitles: Some(Update::Linked(video.id)),
                        ..Default::default()
                    })
                });
                self.begin(task, "Checking video…", false);
            }
            Proposal::Build(video, input) => {
                let updates = self.updates.clone();
                let task = Task::start(ctx, "Prepare subtitles", move |stop| {
                    let cancelled = || stop.load(Ordering::Acquire);
                    let mut last = None;
                    let result = match input {
                        Input::Ocr => db.ocr_track(&video, cancelled),
                        Input::File(path) => Track::import(&path),
                        Input::Speech => speech::transcribe(&video, |stage, fraction| {
                            if last.is_none_or(|at: Instant| {
                                at.elapsed() >= Duration::from_millis(200)
                            }) {
                                last = Some(Instant::now());
                                updates.post(Status {
                                    label: stage.into(),
                                    detail: video.name(),
                                    fraction,
                                });
                            }
                            !cancelled()
                        }),
                    };
                    if cancelled() {
                        return Ok(Report {
                            summary: "Cancelled · previous draft kept".into(),
                            ..Default::default()
                        });
                    }
                    let track = result?;
                    let summary = format!(
                        "{} cues from {} · review before saving",
                        track.cues.len(),
                        track.source.label()
                    );
                    let draft = Editor::new(video, track, true, false);
                    if cancelled() {
                        return Ok(Report {
                            summary: "Cancelled · previous draft kept".into(),
                            ..Default::default()
                        });
                    }
                    Ok(Report {
                        summary,
                        subtitles: Some(Update::Open(Box::new(draft))),
                        ..Default::default()
                    })
                });
                self.begin(task, "Preparing timed cues…", true);
            }
            Proposal::Delete(id, index) => {
                if let Some(draft) = self.studio.drafts.get_mut(&id) {
                    draft.delete(index);
                }
            }
            Proposal::Lift(id, _) => {
                if let Some(draft) = self.studio.drafts.get_mut(&id) {
                    draft.lift_covered();
                }
            }
            Proposal::Quit => {
                self.studio.discard = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    pub(super) fn subtitle_update(&mut self, update: Update) {
        match update {
            Update::Linked(id) => {
                self.chosen = Some(id);
                self.page = SUBTITLES;
            }
            Update::Open(editor) => {
                self.studio.attempted = None;
                if self.page == SUBTITLES && self.chosen == Some(editor.video.id) {
                    self.player = None;
                }
                self.studio.drafts.insert(editor.video.id, *editor);
            }
            Update::Saved(id) => {
                if let Some(editor) = self.studio.drafts.get_mut(&id) {
                    editor.dirty = false;
                    editor.stale = false;
                }
            }
        }
    }

    fn open_draft(&mut self, ctx: &Context, video: Video) {
        let Some(db) = self.db.clone() else { return };
        self.studio.attempted = Some(video.id);
        self.studio.drafts.retain(|_, editor| editor.dirty);
        let task = Task::start(ctx, "Open subtitles", move |_| {
            let (track, stale) = db
                .load_track(&video)?
                .unwrap_or_else(|| (Track::new(Source::Manual), false));
            Ok(Report {
                subtitles: Some(Update::Open(Box::new(Editor::new(
                    video, track, false, stale,
                )))),
                ..Default::default()
            })
        });
        match task {
            Ok(task) => {
                self.work = Some(task);
                self.cancellable = false;
                self.status = Some(Status {
                    label: "Opening subtitle draft…".into(),
                    detail: String::new(),
                    fraction: 0.,
                });
            }
            Err(e) => self.problem = format!("Cannot open subtitle draft: {e:#}"),
        }
    }

    pub(super) fn save_draft(&mut self, ctx: &Context) {
        if !self.free() {
            return;
        }
        let Some(db) = self.db.clone() else { return };
        let Some(draft) = self.chosen.and_then(|id| self.studio.drafts.get(&id)) else {
            return;
        };
        if !draft.dirty && !draft.stale {
            return;
        }
        let (video, track) = (draft.video.clone(), draft.track.clone());
        let task = Task::start(ctx, "Save subtitles", move |_| {
            db.save_track(&video, track)?;
            Ok(Report {
                summary: format!("Saved local subtitle draft for {}", video.name()),
                subtitles: Some(Update::Saved(video.id)),
                ..Default::default()
            })
        });
        self.begin(task, "Saving subtitle draft…", false);
    }

    fn export_subtitles(&mut self, ctx: &Context, format: Format) {
        if !self.free() {
            return;
        }
        let Some(draft) = self.chosen.and_then(|id| self.studio.drafts.get(&id)) else {
            return;
        };
        let ext = format.extension();
        let stem = draft
            .video
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Export subtitles to a new file")
            .set_file_name(format!("{stem} - captions.{ext}"))
            .add_filter("Subtitles", &[ext])
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        let track = draft.track.clone();
        let duration = draft.video.duration_ms();
        let task = Task::start(ctx, "Export subtitles", move |_| {
            track.export(&path, format, duration)?;
            Ok(Report {
                summary: format!("Exported {} cues to {}", track.cues.len(), path.display()),
                ..Default::default()
            })
        });
        self.begin(task, "Saving a new subtitle file…", false);
    }

    pub(super) fn subtitle_page(&mut self, ui: &mut Ui) {
        let free = self.free();
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(free, Button::new("Open video…"))
                .on_hover_text("Link a video without indexing or OCR")
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Video", jobs::EXTENSIONS)
                    .pick_file()
            {
                self.confirm = Some(Confirm::Subtitle(Proposal::Link(path)));
            }
            let title = self
                .chosen
                .and_then(|id| self.video(id))
                .map_or_else(|| "Select a video".into(), Video::name);
            ComboBox::from_id_salt("subtitle video")
                .width(ui.available_width().min(350.))
                .truncate()
                .selected_text(title)
                .show_ui(ui, |ui| {
                    for video in &self.videos {
                        let mut label = video.name();
                        if self.studio.drafts.get(&video.id).is_some_and(|e| e.dirty) {
                            label.push_str(" · unsaved");
                        }
                        ui.selectable_value(&mut self.chosen, Some(video.id), label)
                            .on_hover_text(video.path.display().to_string());
                    }
                });
        });
        let Some(video) = self.chosen.and_then(|id| self.video(id)).cloned() else {
            kit::empty(
                ui,
                t,
                "\u{e8c1}",
                "Choose a local video",
                "Open video links it without scanning. Import SRT/WebVTT, transcribe local audio or write cues yourself. Add videos indexes visible text for OCR cues.",
            );
            return;
        };
        let id = video.id;
        if !self.studio.drafts.contains_key(&id) {
            if self.free()
                && (self.studio.attempted != Some(id) || ui.button("Retry opening draft").clicked())
            {
                self.open_draft(ui.ctx(), video);
            }
            return;
        }
        let draft = self.studio.drafts.get_mut(&id).unwrap();
        if self.player.as_ref().map(|p| p.video.id) != Some(id) {
            let pts = draft.selected_pts().unwrap_or_default();
            self.player = Some(Player::open(
                ui.ctx(),
                video.clone(),
                Hit {
                    id,
                    pts,
                    text: String::new(),
                },
            ));
        }
        let player = self.player.as_mut().unwrap();
        draft.set_size(player.size);
        let mut input = None;
        let mut export = None;
        let mut save = false;
        ui.add_enabled_ui(free, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Import SRT / VTT…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Subtitles", &["srt", "vtt"])
                        .pick_file()
                {
                    input = Some(Input::File(path));
                }
                if ui
                    .add_enabled(video.readable > 0, Button::new("From screen OCR…"))
                    .on_disabled_hover_text(
                        "Use Library → Index OCR first. Requires readable on-screen text.",
                    )
                    .clicked()
                {
                    input = Some(Input::Ocr);
                }
                if ui
                    .button("Transcribe speech…")
                    .on_hover_text("Local Windows dictation on the first audio stream")
                    .clicked()
                {
                    input = Some(Input::Speech);
                }
                if ui
                    .add_enabled(
                        draft.track.cues.len() < ::frame::subtitles::MAX_CUES,
                        Button::new("New cue here"),
                    )
                    .on_hover_text("Add a cue at the current playhead")
                    .clicked()
                {
                    player.pause(ui.ctx());
                    draft.add(player.position / TICKS_PER_MS);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let valid = !draft.has_errors();
                save = ui
                    .add_enabled(
                        valid && (draft.dirty || draft.stale),
                        Button::new("Save draft"),
                    )
                    .on_hover_text("Keep this version in the local library (Ctrl+S)")
                    .clicked();
                let can_export = valid && !draft.track.cues.is_empty();
                if ui
                    .add_enabled(can_export, Button::new("Export SRT…"))
                    .on_hover_text("Text and timing only")
                    .clicked()
                {
                    export = Some(Format::Srt);
                }
                if ui
                    .add_enabled_ui(can_export, |ui| kit::primary(ui, t, "Export VTT…"))
                    .inner
                    .on_hover_text("Includes percentage line positions")
                    .clicked()
                {
                    export = Some(Format::Vtt);
                }
                let state = if draft.dirty { " · unsaved" } else { "" };
                ui.label(kit::small(
                    t,
                    format!("Base: {}{state}", draft.track.source.label()),
                ));
            });
        });
        if draft.stale {
            ui.colored_label(t.warning, "The video was reindexed after changing. Review timings before saving the draft against this version.");
        }
        ui.columns(2, |columns| {
            let draft = self.studio.drafts.get_mut(&id).unwrap();
            if let Some(pts) = draft.list(&mut columns[0], t, free) {
                self.player
                    .as_mut()
                    .unwrap()
                    .seek(columns[0].ctx(), pts, false);
            }
            if draft.risks > 0
                && columns[0]
                    .add_enabled(free, Button::new("Move all at-risk cues clear…"))
                    .clicked()
            {
                self.confirm = Some(Confirm::Subtitle(Proposal::Lift(id, draft.risks)));
            }
            self.preview(&mut columns[1]);
            let draft = self.studio.drafts.get_mut(&id).unwrap();
            let player = self.player.as_mut().unwrap();
            columns[1].add_enabled_ui(free, |ui| {
                if ui
                    .push_id(("editor", id, draft.selected), |ui| {
                        draft.detail(ui, t, player)
                    })
                    .inner
                {
                    self.confirm = Some(Confirm::Subtitle(Proposal::Delete(id, draft.selected)));
                }
            });
        });
        if let Some(input) = input {
            self.confirm = Some(Confirm::Subtitle(Proposal::Build(video, input)));
        } else if let Some(format) = export {
            self.export_subtitles(ui.ctx(), format);
        } else if save {
            self.save_draft(ui.ctx());
        }
    }
}
