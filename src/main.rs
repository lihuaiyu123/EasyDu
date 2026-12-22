mod app;
mod display;
mod epub;
mod input;
mod reader;
mod state;

use app::{App, UpdateResult};
use display::canvas::{Canvas, FontSet};
use display::fbink::Framebuffer;
use epub::scan_books;
use input::evdev::EvdevInput;
use state::{AppState, DEFAULT_STATE_PATH};
use std::path::PathBuf;

const LATIN_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-Regular.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-Regular.ttf",
    "/usr/java/lib/fonts/Caecilia_LT_65_Medium.ttf",
];

const CJK_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/STHeitiMedium.ttf",
    "/usr/java/lib/fonts/STSongMedium.ttf",
];

const BOOK_DIRS: &[&str] = &["/mnt/us/documents/books", "/mnt/us/documents"];

fn run() -> Result<(), String> {
    let mut fb = Framebuffer::open()?;
    let width = fb.width();
    let height = fb.height();
    eprintln!("[easydu] framebuffer ready: {width}x{height}");

    let fonts = FontSet::from_system_paths(LATIN_FONTS, CJK_FONTS)?;
    let mut input = EvdevInput::open(width as i32, height as i32)?;

    let state_path = PathBuf::from(DEFAULT_STATE_PATH);
    let state = AppState::load(&state_path);
    let books = scan_books(BOOK_DIRS);
    eprintln!("[easydu] scanned {} EPUB book(s)", books.len());

    let mut canvas = Canvas::new(width, height);
    let mut app = App::new(
        width as i32,
        height as i32,
        books,
        state,
        Some(state_path),
    );

    // Initial full flashing draw
    app.render(&mut canvas, &fonts);
    fb.draw_y8(&canvas.pixels, width, height, true)?;

    loop {
        let ev = input.next_event()?;
        match app.handle_event(ev, Some(&fonts)) {
            UpdateResult::None => {}
            UpdateResult::Redraw { flashing } => {
                app.render(&mut canvas, &fonts);
                fb.draw_y8(&canvas.pixels, width, height, flashing)?;
            }
            UpdateResult::Exit => {
                eprintln!("[easydu] exit requested by user");
                break;
            }
        }
    }

    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("[easydu] fatal: {err}");
        std::process::exit(1);
    }
}
