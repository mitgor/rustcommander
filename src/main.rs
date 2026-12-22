fn main() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if !std::env::args().any(|a| a == "--tui") {
        rustcommander::ui::app::run();
        return Ok(());
    }
    rustcommander::tui::run()
}
