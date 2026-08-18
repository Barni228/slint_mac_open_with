slint::include_modules!();

#[cfg(target_os = "macos")]
mod macos_open;

fn main() {
    #[cfg(target_os = "macos")]
    let open_doc_rx = {
        macos_open::log_line("[main] process started");
        let rx = macos_open::take_receiver();
        // Handles WARM (already running) opens. Doesn't touch AppKit's
        // delegate at all, so it's safe to call this early.
        macos_open::register_ae_handler();
        rx
    };

    let ui = AppWindow::new().unwrap();

    #[cfg(target_os = "macos")]
    {
        macos_open::log_line("[main] AppWindow created");
        // Handles COLD (fresh launch) opens. Must come after AppWindow::new(),
        // since it needs winit to have already created NSApplication and set
        // its own delegate -- we're adding a method to that existing
        // delegate's class, not replacing the delegate itself.
        macos_open::install_open_urls_swizzle();
    }

    // Dev/testing fallback: if launched with a plain CLI argument (e.g. you
    // run the binary directly as `./video-open-template /path/to/file.mp4`),
    // show it immediately. NOTE: this is only a convenience for manual
    // testing. When macOS launches the app via Finder's "Open With" (or via
    // `open -a`), it does NOT go through argv -- it always uses the
    // mechanisms handled above.
    if let Some(path) = std::env::args().nth(1) {
        ui.set_opened_path(path.into());
    }

    #[cfg(target_os = "macos")]
    {
        let ui_weak = ui.as_weak();
        std::thread::spawn(move || {
            while let Ok(path) = open_doc_rx.recv() {
                let ui_weak = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        ui.set_opened_path(path.clone().into());
                    }
                });
            }
        });

        // Re-register the AE handler shortly after the loop is running too,
        // as a hedge for the warm-launch path.
        slint::Timer::single_shot(std::time::Duration::from_millis(500), || {
            macos_open::log_line("[main] 500ms re-registration timer fired");
            macos_open::register_ae_handler();
        });
    }

    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] entering event loop");

    ui.run().unwrap();
}
