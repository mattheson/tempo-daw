mod app;
mod arrangement;
mod gpu;
mod jobs;
#[cfg(target_os = "macos")]
mod macos;
mod png;
mod quad;
mod text;
mod transport;
mod ui;
mod viewport;
mod waveform;

use app::AppState;
use arrangement::build_arrangement_ui;

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--screenshot") {
        let out_path = args
            .next()
            .unwrap_or_else(|| "tempo-screenshot.png".to_string());
        let state = AppState::demo_offline();
        let scale = 2.0;
        let mut root = build_arrangement_ui(&state, scale);
        gpu::render_offscreen_png(
            &mut root,
            1280,
            760,
            scale,
            std::path::Path::new(&out_path),
        )
        .expect("failed to render screenshot");
        println!("saved screenshot to {out_path}");
        return;
    }

    #[cfg(target_os = "macos")]
    macos::run();

    #[cfg(not(target_os = "macos"))]
    compile_error!("Tempo currently requires macOS for its native AppKit window backend");
}
