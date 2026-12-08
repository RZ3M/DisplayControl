// No console window for the tray app.
#![windows_subsystem = "windows"]

fn main() {
    std::process::exit(display_control::app::run());
}
