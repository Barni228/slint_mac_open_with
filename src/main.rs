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
    // `open -a`), it does NOT go through argv -- it always uses the Apple
    // Event handled below.
    if let Some(path) = std::env::args().nth(1) {
        ui.set_opened_path(path.into());
    }

    #[cfg(target_os = "macos")]
    {
        let rx = macos_open::take_receiver();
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

        // Register once now, right before the loop starts...
        macos_open::register_handler();

        // ...and once more shortly after the loop is actually running, in
        // case AppKit's own default 'odoc' handler gets (re-)installed
        // during its own startup sequence and would otherwise silently
        // override ours. AEInstallEventHandler always makes the most recent
        // registration the active one, so registering again here wins
        // either way.
        slint::Timer::single_shot(std::time::Duration::from_millis(500), || {
            macos_open::log_line("[main] 500ms re-registration timer fired");
            macos_open::register_handler();
        });
    }

    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] entering event loop");

    ui.run().unwrap();
}
