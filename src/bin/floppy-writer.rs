#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> eframe::Result {
    let paths = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect();
    designer1_tools::floppy_writer::run_with_paths(paths)
}
