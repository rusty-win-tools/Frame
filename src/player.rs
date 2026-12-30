use crate::jobs::Task;
use ::frame::{
    catalog::{Hit, Video, fit},
    media::{Runtime, SECOND},
};
use anyhow::Result;
use image::imageops;
use pulse_ui::{Latest, egui::*};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Rendered {
    pts: i64,
    image: ColorImage,
    size: (u32, u32),
}

fn render(
    video: &Video,
    pts: i64,
    play: bool,
    output: &Latest<Rendered>,
    flag: &AtomicBool,
) -> Result<()> {
    let cancelled = || flag.load(Ordering::Acquire);
    video.check_source()?;
    let runtime = Runtime::start()?;
    let mut decoder = runtime.open(&video.path)?;
    let start = decoder.seek(pts, cancelled)?;
    let now = Instant::now();
    let mut current = start;
    while !cancelled() {
        let image = decoder.image()?;
        let size = image.dimensions();
        let (w, h) = fit(&image, 1280, 800);
        let image = if (w, h) == size {
            image
        } else {
            imageops::resize(&image, w, h, imageops::FilterType::Nearest)
        };
        let image = ColorImage::from_rgb([w as usize, h as usize], image.as_raw());
        let when = Duration::from_secs_f64((current - start) as f64 / SECOND as f64);
        if when > now.elapsed() {
            thread::park_timeout(when.saturating_sub(now.elapsed()));
        }
        output.post(Rendered {
            pts: current,
            image,
            size,
        });
        if !play {
            break;
        }
        // Keep the silent preview on the original timeline; skip rendering excess frames.
        let elapsed = (now.elapsed().as_secs_f64() * SECOND as f64) as i64;
        let next = current
            .saturating_add(SECOND / 12)
            .max(start.saturating_add(elapsed));
        while !cancelled() {
            let Some(pts) = decoder.advance()? else {
                return Ok(());
            };
            if pts >= next {
                current = pts;
                break;
            }
        }
    }
    Ok(())
}

pub struct Player {
    pub video: Video,
    pub origin: Hit,
    pub pts: i64,
    // The frame covering a paused cue may start just before its exact requested timestamp.
    pub position: i64,
    pub scrub: Option<f64>,
    pub playing: bool,
    pub error: String,
    pub image: Option<TextureHandle>,
    pub size: (u32, u32),
    frames: Arc<Latest<Rendered>>,
    worker: Option<Task<()>>,
}

impl Player {
    pub fn open(ctx: &Context, video: Video, origin: Hit) -> Self {
        let mut player = Self {
            video,
            pts: origin.pts,
            position: origin.pts,
            origin,
            scrub: None,
            playing: false,
            error: String::new(),
            image: None,
            size: (0, 0),
            frames: Latest::new(ctx),
            worker: None,
        };
        player.seek(ctx, player.pts, false);
        player
    }

    pub fn seek(&mut self, ctx: &Context, pts: i64, play: bool) {
        self.worker = None;
        self.frames = Latest::new(ctx);
        let requested = pts.clamp(0, self.video.duration - 1);
        if requested != self.pts {
            self.image = None;
        }
        self.pts = requested;
        self.position = requested;
        self.scrub = None;
        self.playing = play;
        self.error.clear();
        let (at, video, output) = (self.pts, self.video.clone(), self.frames.clone());
        match Task::start(ctx, "Decode preview", move |flag| {
            render(&video, at, play, &output, flag)
        }) {
            Ok(task) => self.worker = Some(task),
            Err(e) => {
                self.error = format!("Cannot start preview: {e}");
                self.playing = false;
            }
        }
    }

    pub fn pause(&mut self, ctx: &Context) {
        if self.playing {
            self.worker = None;
            self.frames.take();
            self.playing = false;
            if self.image.is_none() {
                self.seek(ctx, self.pts, false);
            }
        }
    }

    pub fn toggle(&mut self, ctx: &Context) {
        if self.playing {
            self.pause(ctx);
        } else {
            let next = if self.position.saturating_add(SECOND / 12) >= self.video.duration {
                0
            } else {
                self.position
            };
            self.seek(ctx, next, true);
        }
    }

    pub fn poll(&mut self, ctx: &Context) {
        let result = Task::poll(&mut self.worker, ctx);
        if self.worker.is_some() || result.is_some() {
            if let Some(frame) = self.frames.take() {
                self.pts = frame.pts;
                if self.playing {
                    self.position = self.position.max(self.pts);
                }
                self.size = frame.size;
                self.image =
                    Some(ctx.load_texture("video frame", frame.image, TextureOptions::LINEAR));
            }
            if let Some(result) = result {
                self.playing = false;
                if let Err(e) = result {
                    self.error = format!("{e:#}");
                }
            }
        }
    }
}
