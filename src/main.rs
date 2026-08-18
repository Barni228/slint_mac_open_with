// Suppress the console window on Windows release builds (a GUI app doesn't
// want a terminal popping up behind it). Kept in debug builds so `cargo run`
// still shows stdout/println output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

#[cfg(target_os = "macos")]
mod macos_open;

fn main() {
    #[cfg(target_os = "macos")]
    let open_doc_rx = {
        macos_open::log_line("[main] process started");
        macos_open::take_receiver()
    };

    let ui = AppWindow::new().unwrap();

    #[cfg(target_os = "macos")]
    {
        macos_open::log_line("[main] AppWindow created");
        // Must come after AppWindow::new(), since it needs winit to have
        // already created NSApplication and set its own delegate -- we're
        // adding a method to that existing delegate's class, not replacing
        // the delegate itself (see macos_open.rs for why).
        macos_open::install_open_urls_swizzle();
    }

    // Handle files passed as command-line arguments (used on Windows and for manual testing).
    // This is not used by MacOS "Open With"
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
    }

    #[cfg(target_os = "macos")]
    macos_open::log_line("[main] entering event loop");

    ui.run().unwrap();
}
