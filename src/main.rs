#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod jobs;
mod player;

fn main() {
    pulse_ui::run("Frame", app::Frame::new);
}
