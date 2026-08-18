slint::include_modules!();

#[cfg(target_os = "macos")]
mod macos_open;

fn main() {
    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] process started");

    let ui = AppWindow::new().unwrap();

    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] AppWindow created");

    // Dev/testing fallback: if launched with a plain CLI argument (e.g. you
    // run the binary directly as `./video-open-template /path/to/file.mp4`),
    // show it immediately. NOTE: this is only a convenience for manual
    // testing. When macOS launches the app via Finder's "Open With" (or via
    // `open -a`), it does NOT go through argv -- it always uses the
    // NSApplicationDelegate mechanism handled below.
    if let Some(path) = std::env::args().nth(1) {
        ui.set_opened_path(path.into());
    }

    #[cfg(target_os = "macos")]
    {
        // Must come after AppWindow::new() (per winit's own documented
        // guidance) and before ui.run().
        let rx = macos_open::install();
        let ui_weak = ui.as_weak();
        std::thread::spawn(move || {
            while let Ok(path) = rx.recv() {
                let ui_weak = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_opened_path(path.clone().into());
                    }
                });
            }
        });
    }

    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] entering event loop");

    ui.run().unwrap();
}
