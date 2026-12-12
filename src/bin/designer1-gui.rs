fn main() -> eframe::Result {
    let initial_path = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    designer1_tools::gui::run_with_path(initial_path)
}
