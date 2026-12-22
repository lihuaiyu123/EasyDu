mod app;
mod display;
mod input;

use app::{App, UpdateResult};
use display::canvas::{Canvas, FontSet};
use display::fbink::Framebuffer;
use input::evdev::EvdevInput;

const LATIN_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/Bookerly-Regular.ttf",
    "/usr/java/lib/fonts/Amazon-Ember-Regular.ttf",
    "/usr/java/lib/fonts/Caecilia_LT_65_Medium.ttf",
];

const CJK_FONTS: &[&str] = &[
    "/usr/java/lib/fonts/STHeitiMedium.ttf",
    "/usr/java/lib/fonts/STSongMedium.ttf",
];

fn run() -> Result<(), String> {
    let mut fb = Framebuffer::open()?;
    let width = fb.width();
    let height = fb.height();
    eprintln!("[easydu] framebuffer ready: {width}x{height}");

    let fonts = FontSet::from_system_paths(LATIN_FONTS, CJK_FONTS)?;
    let mut input = EvdevInput::open(width as i32, height as i32)?;

    let mut canvas = Canvas::new(width, height);
    let mut app = App::new(width as i32, height as i32);

    // Initial full flashing draw
    app.render(&mut canvas, &fonts);
    fb.draw_y8(&canvas.pixels, width, height, true)?;

    loop {
        let ev = input.next_event()?;
        match app.handle_event(ev) {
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
