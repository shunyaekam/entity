//! The shell is a thin native window around `src/` (plain HTML/JS).
//! The page talks to the core over a local websocket. Rust only opens the window
//! and tells the page which socket to use: env `ENTITY_WS`, default ws://127.0.0.1:7878.
use tauri::{WebviewUrl, WebviewWindowBuilder};

pub const DEFAULT_WS: &str = "ws://127.0.0.1:7878";

pub fn ws_url() -> String {
    std::env::var("ENTITY_WS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_WS.into())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let init = format!("window.ENTITY_WS={:?};", ws_url());
            #[allow(unused_mut)]
            let mut b = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("entity")
                .initialization_script(&init)
                .background_color(tauri::window::Color(3, 4, 7, 255));
            #[cfg(desktop)]
            {
                b = b.inner_size(1280.0, 800.0).min_inner_size(360.0, 480.0);
            }
            #[cfg(target_os = "macos")]
            {
                b = b
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true);
            }
            b.build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running entity shell");
}
