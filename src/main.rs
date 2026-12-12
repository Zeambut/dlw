#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod audio_reactive;
mod engine;
mod model;
mod storage;
mod telemetry;
mod thumbnail;
mod tray;
mod ui;
mod windows_desktop;

use crossbeam_channel::unbounded;
use engine::WallpaperEngine;
use gpui::{px, size, App, AppContext, Application, Bounds, WindowBounds, WindowOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray::TrayCommand;
use ui::DlwAppView;

static ALLOW_QUIT: AtomicBool = AtomicBool::new(false);

fn open_manager_window(engine: Arc<Mutex<WallpaperEngine>>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1100.0), px(740.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("DLW - Desktop Live Wallpaper".into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let _ = cx.open_window(options, move |window, cx| {
        let eng_close = Arc::clone(&engine);
        window.on_window_should_close(cx, move |_window, _cx| {
            if ALLOW_QUIT.load(Ordering::SeqCst) {
                return true;
            }
            let keep_in_tray = eng_close
                .lock()
                .map(|e| e.config.behavior.minimize_to_tray)
                .unwrap_or(true);
            if keep_in_tray {
                windows_desktop::hide_manager_window();
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(250));
                    windows_desktop::trim_process_memory();
                });
                false
            } else {
                true
            }
        });

        let eng = Arc::clone(&engine);
        cx.new(move |cx| DlwAppView::new(eng, cx))
    });
    cx.activate(true);
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let (tray_tx, tray_rx) = unbounded::<TrayCommand>();
    let wake_tx = tray_tx.clone();
    let Some(_single_instance) = windows_desktop::acquire_single_instance(move || {
        let _ = wake_tx.send(TrayCommand::ShowWindow);
    }) else {
        log::info!("Another DLW instance is already running; brought existing window to front.");
        return;
    };

    windows_desktop::disable_background_eco_throttling();

    let config = storage::load_config();
    let engine = Arc::new(Mutex::new(WallpaperEngine::new(config)));

    if let Ok(mut eng) = engine.lock() {
        eng.restore_saved_wallpapers();
    }

    tray::spawn_system_tray(tray_tx);

    {
        let engine_sys = Arc::clone(&engine);
        std::thread::Builder::new()
            .name("dlw-system-monitor".into())
            .spawn(move || loop {
                let is_fs = windows_desktop::is_foreground_fullscreen();
                let is_max = windows_desktop::is_foreground_maximized();
                let on_batt = windows_desktop::is_on_battery();
                let is_locked = windows_desktop::is_workstation_locked();
                let is_rdp = windows_desktop::is_remote_session();

                let rules = engine_sys
                    .lock()
                    .map(|e| e.config.behavior.pause_rules.clone())
                    .unwrap_or_default();
                let app_rule_hit = windows_desktop::is_any_pause_app_running(&rules);

                if let Ok(mut eng) = engine_sys.lock() {
                    eng.handle_system_tick(
                        is_fs,
                        is_max,
                        on_batt,
                        is_locked,
                        is_rdp,
                        app_rule_hit,
                    );
                }
                std::thread::sleep(Duration::from_millis(1500));
            })
            .ok();
    }

    let engine_ui = Arc::clone(&engine);
    Application::new()
        .with_assets(ui::icons::DlwAssets)
        .run(move |cx: &mut App| {
            open_manager_window(Arc::clone(&engine_ui), cx);

            let eng_close = Arc::clone(&engine_ui);
            cx.on_window_closed(move |cx| {
                if cx.windows().is_empty() {
                    let keep_in_tray = eng_close
                        .lock()
                        .map(|e| e.config.behavior.minimize_to_tray)
                        .unwrap_or(false);
                    if !keep_in_tray {
                        if let Ok(mut eng) = eng_close.lock() {
                            eng.stop();
                        }
                        cx.quit();
                    } else {
                        // Auto-trim working set RAM after GPUI releases the dashboard window surfaces
                        std::thread::spawn(|| {
                            std::thread::sleep(Duration::from_millis(350));
                            windows_desktop::trim_process_memory();
                        });
                    }
                }
            })
            .detach();

            let eng_tray = Arc::clone(&engine_ui);
            cx.spawn(async move |cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;

                while let Ok(cmd) = tray_rx.try_recv() {
                    match cmd {
                        TrayCommand::ShowWindow => {
                            let eng = Arc::clone(&eng_tray);
                            windows_desktop::show_manager_window();
                            let _ = cx.update(move |cx| {
                                if cx.windows().is_empty() {
                                    open_manager_window(eng, cx);
                                } else {
                                    cx.activate(true);
                                }
                            });
                        }
                        TrayCommand::NextWallpaper => {
                            let eng = Arc::clone(&eng_tray);
                            std::thread::spawn(move || {
                                if let Ok(mut e) = eng.lock() {
                                    e.next_wallpaper();
                                }
                            });
                        }
                        TrayCommand::TogglePause => {
                            if let Ok(mut eng) = eng_tray.lock() {
                                eng.toggle_user_pause();
                            }
                        }
                        TrayCommand::ToggleMute => {
                            if let Ok(mut eng) = eng_tray.lock() {
                                let muted = !eng.config.muted;
                                eng.set_muted(muted);
                            }
                        }
                        TrayCommand::StopWallpaper => {
                            if let Ok(mut eng) = eng_tray.lock() {
                                eng.stop();
                            }
                        }
                        TrayCommand::Quit => {
                            ALLOW_QUIT.store(true, Ordering::SeqCst);
                            if let Ok(mut eng) = eng_tray.lock() {
                                eng.stop();
                            }
                            let _ = cx.update(|cx| cx.quit());
                            return;
                        }
                    }
                }
            })
            .detach();
        });

    if let Ok(mut eng) = engine.lock() {
        eng.stop();
    }
}
