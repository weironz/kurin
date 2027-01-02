fn main() {
    #[cfg(all(feature = "desktop", not(feature = "web")))]
    {
        use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
        let window = WindowBuilder::new()
            .with_title("kurin 控制台")
            .with_inner_size(LogicalSize::new(1440.0, 900.0));
        let cfg = Config::new().with_window(window);
        dioxus::LaunchBuilder::desktop()
            .with_cfg(cfg)
            .launch(kurin_ui::app::App);
    }

    #[cfg(feature = "web")]
    {
        dioxus::launch(kurin_ui::app::App);
    }

    #[cfg(not(any(feature = "web", feature = "desktop")))]
    {
        eprintln!("Please build kurin-ui with --features web or --features desktop.");
    }
}
