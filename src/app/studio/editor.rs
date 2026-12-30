use super::*;
use ::frame::{
    catalog::normalize,
    subtitles::{Anchor, Cue, MAX_CHARS, clock, parse_clock},
};

struct Review {
    words: String,
    widths: Vec<usize>,
    problem: Option<&'static str>,
    covered: bool,
    clipped: bool,
}

impl Review {
    fn new(cue: &Cue, duration: i64) -> Self {
        let widths = cue
            .text
            .lines()
            .map(|line| {
                line.chars()
                    .map(|ch| if ch >= '\u{2e80}' { 2 } else { 1 })
                    .sum()
            })
            .collect();
        Self {
            words: normalize(&cue.text),
            widths,
            problem: cue.problem(duration),
            covered: false,
            clipped: false,
        }
    }

    fn measure(&mut self, cue: &Cue, aspect: f32, band: u8) {
        // Estimate wrap at 86% width and 4.6% font height for the whole list. The live
        // overlay below uses the actual wrapped glyph bounds in the decoded image rect.
        let columns = (aspect * 0.86 / (0.046 * 0.56)).floor().max(1.) as usize;
        let rows: usize = self.widths.iter().map(|n| n.div_ceil(columns).max(1)).sum();
        let placement = cue.place(0.018 + 0.058 * rows.max(1) as f32, band);
        self.covered = placement.covered;
        self.clipped = placement.clipped;
    }
}

pub(crate) struct Editor {
    pub(super) video: Video,
    pub(super) track: Track,
    pub(super) stale: bool,
    pub(super) dirty: bool,
    pub(super) selected: usize,
    query: String,
    flagged_only: bool,
    aspect: f32,
    reviews: Vec<Review>,
    visible: Vec<usize>,
    first_problem: Option<usize>,
    pub(super) risks: usize,
}

impl Editor {
    pub(super) fn new(video: Video, track: Track, dirty: bool, stale: bool) -> Self {
        let reviews = track
            .cues
            .iter()
            .map(|cue| Review::new(cue, video.duration_ms()))
            .collect();
        let mut editor = Self {
            video,
            track,
            dirty,
            stale,
            reviews,
            selected: 0,
            query: String::new(),
            flagged_only: false,
            aspect: 16. / 9.,
            visible: Vec::new(),
            first_problem: None,
            risks: 0,
        };
        editor.rebuild();
        editor
    }

    pub(super) fn refresh_source(&mut self, video: &Video) {
        if !self.video.same_source(video) {
            self.stale = !self.track.cues.is_empty();
            for (review, cue) in self.reviews.iter_mut().zip(&self.track.cues) {
                review.problem = cue.problem(video.duration_ms());
            }
            self.rebuild();
        }
        self.video = video.clone();
    }

    pub(super) fn set_size(&mut self, (width, height): (u32, u32)) {
        if width > 0 && height > 0 {
            let ratio = width as f32 / height as f32;
            if ratio != self.aspect {
                self.aspect = ratio;
                self.rebuild();
            }
        }
    }

    pub(super) fn selected_pts(&self) -> Option<i64> {
        self.track
            .cues
            .get(self.selected)
            .map(|cue| cue.start_ms.saturating_mul(TICKS_PER_MS))
    }

    pub(super) fn has_errors(&self) -> bool {
        self.first_problem.is_some()
    }

    fn rebuild(&mut self) {
        self.first_problem = None;
        self.risks = 0;
        for (i, (cue, review)) in self.track.cues.iter().zip(&mut self.reviews).enumerate() {
            review.measure(cue, self.aspect, self.track.controls);
            self.risks += usize::from(review.covered);
            if review.problem.is_some() {
                self.first_problem.get_or_insert(i);
            }
        }
        self.filter();
    }

    fn filter(&mut self) {
        let query = normalize(&self.query);
        self.visible.clear();
        self.visible
            .extend(self.reviews.iter().enumerate().filter_map(|(i, review)| {
                ((!self.flagged_only || review.covered || review.clipped)
                    && review.words.contains(&query))
                .then_some(i)
            }));
    }

    pub(super) fn add(&mut self, at: i64) {
        let duration = self.video.duration_ms();
        let start = at.clamp(0, duration - 1);
        let end = (start + 2500).min(duration);
        let cue = Cue::new(start, end, String::new());
        self.selected = self.track.cues.len();
        self.reviews.push(Review::new(&cue, duration));
        self.track.cues.push(cue);
        self.query.clear();
        self.flagged_only = false;
        self.dirty = true;
        self.rebuild();
    }

    pub(super) fn delete(&mut self, index: usize) {
        self.track.cues.remove(index);
        self.reviews.remove(index);
        self.selected = index.min(self.track.cues.len().saturating_sub(1));
        self.dirty = true;
        self.rebuild();
    }

    pub(super) fn lift_covered(&mut self) {
        for (cue, review) in self.track.cues.iter_mut().zip(&self.reviews) {
            if review.covered {
                cue.lift(self.track.controls);
            }
        }
        self.dirty = true;
        self.rebuild();
    }

    pub(super) fn list(&mut self, ui: &mut Ui, t: kit::Palette, free: bool) -> Option<i64> {
        let mut seek = None;
        let count = format!("{}/{}", self.visible.len(), self.track.cues.len());
        let before = self.query.clone();
        kit::filter_bar(ui, t, &mut self.query, "Find cues (Ctrl+F)", &count);
        if self.query != before {
            self.filter();
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.flagged_only, "Flagged only")
                .changed()
            {
                self.filter();
            }
            let color = if self.risks > 0 { t.warning } else { t.sub };
            ui.colored_label(color, format!("{} likely covered", self.risks));
        });
        ui.add_enabled_ui(free, |ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 160.).max(65.);
            if ui
                .add(
                    Slider::new(&mut self.track.controls, 0..=40)
                        .text("Control bar")
                        .suffix("%"),
                )
                .changed()
            {
                self.dirty = true;
                self.rebuild();
            }
        });
        ui.label(kit::small(t, "Estimated bottom band. Flags use line position, wrapping and video shape. SRT players choose their own placement; use VTT to request a line."));
        if let Some(index) = self.first_problem
            && ui
                .button(
                    RichText::new(format!("Fix cue {} before saving", index + 1)).color(t.danger),
                )
                .clicked()
        {
            seek = Some(index);
            self.query.clear();
            self.flagged_only = false;
            self.filter();
        }
        if self.track.cues.is_empty() {
            kit::empty(
                ui,
                t,
                "\u{e8c1}",
                "No cues yet",
                "Import subtitles, use speech or indexed OCR, or seek the video and add a cue here.",
            );
        } else if self.visible.is_empty() {
            ui.label("No matching cues. Change the filter.");
        }
        ScrollArea::vertical()
            .id_salt(("subtitle list", self.video.id))
            .max_height(400.)
            .show_rows(ui, 62., self.visible.len(), |ui, rows| {
                for row in rows {
                    let index = self.visible[row];
                    let cue = &self.track.cues[index];
                    let review = &self.reviews[index];
                    let (label, color) = if review.problem.is_some() {
                        ("Fix", t.danger)
                    } else if review.clipped {
                        ("Clips", t.warning)
                    } else if review.covered {
                        ("Risk", t.warning)
                    } else {
                        ("", t.ink)
                    };
                    let title = format!("{label}  {} – {}", clock(cue.start_ms), clock(cue.end_ms));
                    let response = kit::item(
                        ui,
                        kit::Palette { ink: color, ..t },
                        &title,
                        &cue.text.replace('\n', " "),
                        self.selected == index,
                    )
                    .on_hover_text(format!(
                        "Cue {} · click to seek\n{}",
                        index + 1,
                        cue.text
                    ));
                    if response.clicked() {
                        seek = Some(index);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Copy cue text").clicked() {
                            ui.ctx().copy_text(cue.text.clone());
                            ui.close();
                        }
                        if ui.button("Copy start time").clicked() {
                            ui.ctx().copy_text(clock(cue.start_ms));
                            ui.close();
                        }
                    });
                }
            });
        if let Some(index) = seek {
            self.selected = index;
            self.selected_pts()
        } else {
            None
        }
    }

    pub(super) fn detail(&mut self, ui: &mut Ui, t: kit::Palette, player: &mut Player) -> bool {
        let Some(cue) = self.track.cues.get_mut(self.selected) else {
            return false;
        };
        let duration = self.video.duration_ms();
        let mut changed = false;
        let mut remove = false;
        kit::panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(kit::section(format!("Cue {}", self.selected + 1)));
                if ui.button("Seek").clicked() {
                    player.seek(ui.ctx(), cue.start_ms.saturating_mul(TICKS_PER_MS), false);
                }
                remove = ui.button("Remove…").clicked();
            });
            changed |= ui
                .add(
                    TextEdit::multiline(&mut cue.text)
                        .char_limit(MAX_CHARS)
                        .desired_rows(2)
                        .desired_width(ui.available_width())
                        .hint_text("Write caption text…"),
                )
                .changed();
            let at = player.position / TICKS_PER_MS;
            changed |= time_row(ui, "Start", &mut cue.start_ms, duration, at);
            changed |= time_row(ui, "End", &mut cue.end_ms, duration, at);
            ui.horizontal_wrapped(|ui| {
                ui.label("Line");
                changed |= ui
                    .add(DragValue::new(&mut cue.line).range(0..=100).suffix("%"))
                    .changed();
                let before = cue.anchor;
                ComboBox::from_id_salt("cue anchor")
                    .width(76.)
                    .selected_text(cue.anchor.name())
                    .show_ui(ui, |ui| {
                        for anchor in [Anchor::Start, Anchor::Center, Anchor::End] {
                            ui.selectable_value(&mut cue.anchor, anchor, anchor.name());
                        }
                    });
                changed |= before != cue.anchor;
                if ui
                    .button("Move clear")
                    .on_hover_text("Place the bottom edge 2% above the control bar")
                    .clicked()
                {
                    cue.lift(self.track.controls);
                    changed = true;
                }
            });
        });
        if changed {
            self.dirty = true;
            self.reviews[self.selected] = Review::new(cue, duration);
            self.rebuild();
        }
        let review = &self.reviews[self.selected];
        if let Some(problem) = review.problem {
            ui.colored_label(t.danger, problem);
        }
        if review.covered {
            ui.colored_label(t.warning, "Controls may cover this cue. Try Move clear.");
        }
        if review.clipped {
            ui.colored_label(
                t.warning,
                "Cue may extend outside the picture. Shorten it or adjust its line.",
            );
        }
        remove
    }

    pub(super) fn overlay(&self, ui: &Ui, rect: Rect, now: i64) {
        let paint = ui.painter_at(rect);
        let band = self.track.controls;
        let active = |cue: &Cue| cue.start_ms <= now && now < cue.end_ms;
        let current = self
            .track
            .cues
            .get(self.selected)
            .filter(|c| active(c))
            .or_else(|| {
                self.track
                    .cues
                    .iter()
                    .filter(|c| active(c))
                    .max_by_key(|c| c.start_ms)
            });
        let mut warning = false;
        if let Some(cue) = current
            && !cue.text.is_empty()
        {
            let text = paint.layout(
                cue.text.clone(),
                FontId::proportional((rect.height() * 0.046).max(8.)),
                Color32::WHITE,
                rect.width() * 0.86,
            );
            let padded = text.size() + vec2(8., rect.height() * 0.018);
            let placement = cue.place(padded.y / rect.height(), band);
            let center = pos2(
                rect.center().x,
                rect.top() + (placement.top + placement.bottom) * 0.5 * rect.height(),
            );
            let bounds = Rect::from_center_size(center, padded);
            warning = placement.covered;
            paint.rect_filled(bounds, 3, Color32::from_black_alpha(210));
            paint.galley(center - text.size() / 2., text, Color32::WHITE);
        }
        if band == 0 {
            return;
        }
        let mut controls = rect;
        controls.min.y = rect.bottom() - rect.height() * band as f32 / 100.;
        let (color, label) = if warning {
            (Color32::from_rgb(255, 166, 88), "Occlusion risk")
        } else {
            (Color32::from_rgb(93, 195, 246), "Controls")
        };
        paint.rect_filled(controls, 0, color.gamma_multiply(0.33));
        paint.hline(
            controls.x_range(),
            controls.top(),
            Stroke::new(1_f32, color),
        );
        if controls.height() > 14. {
            paint.text(
                controls.left_top() + vec2(4., 1.),
                Align2::LEFT_TOP,
                label,
                kit::bold(11.),
                color,
            );
        }
    }
}

fn time_row(ui: &mut Ui, title: &str, value: &mut i64, duration: i64, at: i64) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.label(title);
        let response = ui
            .add(
                DragValue::new(value)
                    .range(0..=duration)
                    .clamp_existing_to_range(false)
                    .speed(10.)
                    .custom_formatter(|n, _| clock(n.round() as i64))
                    .custom_parser(|s| parse_clock(s).map(|ms| ms as f64)),
            )
            .on_hover_text("Drag to adjust or type HH:MM:SS.mmm");
        if ui.small_button("Use playhead").clicked() {
            *value = at;
            return true;
        }
        response.changed()
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_hits_keep_their_seek_time_and_position_changes_survive_reflow() {
        let video: Video = serde_json::from_value(serde_json::json!({
            "id": 1, "path": "clip.mp4", "size": 10, "modified": 123, "language": "",
            "step_ms": 1000, "duration": 12 * SECOND, "samples": 0, "readable": 0, "chapters": 0
        }))
        .unwrap();
        let mut track = Track::new(Source::Manual);
        let mut title = Cue::new(120, 950, "A title".into());
        title.lift(20);
        let mut caption = Cue::new(3070, 5070, "Start here for the second demonstration".into());
        caption.line = 74;
        caption.anchor = Anchor::Start;
        track.cues.extend([title, caption]);
        let mut editor = Editor::new(video, track, false, false);
        editor.query = "the   SECOND".into();
        editor.filter();
        assert_eq!(editor.visible, [1]);
        editor.selected = editor.visible[0];
        assert_eq!(editor.selected_pts(), Some(3070 * TICKS_PER_MS));
        assert_eq!(editor.risks, 0);
        editor.set_size((720, 1280));
        assert_eq!(editor.risks, 1);
        editor.lift_covered();
        assert_eq!(editor.risks, 0);
        assert_eq!(editor.track.cues[0].line, 78);
        assert_eq!(editor.selected_pts(), Some(3070 * TICKS_PER_MS));
        editor.add(11999);
        assert!(editor.has_errors());
        editor.delete(editor.selected);
        assert!(!editor.has_errors());
    }
}
