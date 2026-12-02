//! Desktop entry point; scanning and persistence remain in the library.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod ui;

fn main() -> anyhow::Result<()> {
    let result = ui::run();
    #[cfg(target_os = "windows")]
    if let Err(error) = &result {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Project Analyzer could not start")
            .set_description(format!("{error:#}"))
            .show();
    }
    result
}
