use crossbeam_channel::Sender;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG, WM_HOTKEY,
};

const HOTKEY_TOGGLE_PAUSE: i32 = 1;
const HOTKEY_NEXT_WALLPAPER: i32 = 2;
const HOTKEY_TOGGLE_MUTE: i32 = 3;

#[derive(Debug, Clone, Copy)]
pub enum TrayCommand {
    ShowWindow,
    NextWallpaper,
    TogglePause,
    ToggleMute,
    StopWallpaper,
    Quit,
}

fn generate_tray_icon() -> Icon {
    const LOGO_PNG: &[u8] = include_bytes!("../assets/dlw_logo.png");
    if let Ok(img) = image::load_from_memory(LOGO_PNG) {
        let resized = img
            .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        if let Ok(icon) = Icon::from_rgba(resized.into_raw(), 32, 32) {
            return icon;
        }
    }

    let size: u32 = 32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);

    for y in 0..size {
        for x in 0..size {
            let in_outer = x >= 4 && x < 28 && y >= 4 && y < 28;
            let in_inner = x >= 7 && x < 25 && y >= 7 && y < 25;
            if in_outer && !in_inner {
                rgba.extend_from_slice(&[244, 244, 245, 255]);
            } else if in_inner {
                let wave_y = 18.0 + ((x as f32) * 0.45).sin() * 3.0;
                if (y as f32) >= wave_y {
                    rgba.extend_from_slice(&[228, 228, 231, 220]);
                } else {
                    rgba.extend_from_slice(&[17, 17, 19, 255]);
                }
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }

    Icon::from_rgba(rgba, size, size).expect("valid 32x32 RGBA tray icon")
}

pub fn spawn_system_tray(cmd_tx: Sender<TrayCommand>) {
    std::thread::Builder::new()
        .name("dlw-tray".into())
        .spawn(move || {
            let menu = Menu::new();
            let show_item = MenuItem::new("Open DLW", true, None);
            let next_item = MenuItem::new("Next Wallpaper", true, None);
            let toggle_pause = MenuItem::new("Pause / Resume Wallpaper", true, None);
            let stop_item = MenuItem::new("Stop Wallpaper", true, None);
            let quit_item = MenuItem::new("Quit DLW", true, None);

            let show_id = show_item.id().clone();
            let next_id = next_item.id().clone();
            let toggle_id = toggle_pause.id().clone();
            let stop_id = stop_item.id().clone();
            let quit_id = quit_item.id().clone();

            let _ = menu.append(&show_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&next_item);
            let _ = menu.append(&toggle_pause);
            let _ = menu.append(&stop_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit_item);

            let _tray = match TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("DLW — Desktop Live Wallpaper")
                .with_icon(generate_tray_icon())
                .build()
            {
                Ok(t) => t,
                Err(e) => {
                    log::error!("Failed to initialize system tray: {e}");
                    return;
                }
            };

            let menu_rx = MenuEvent::receiver().clone();
            let menu_tx = cmd_tx.clone();
            std::thread::spawn(move || {
                while let Ok(event) = menu_rx.recv() {
                    if event.id == show_id {
                        let _ = menu_tx.send(TrayCommand::ShowWindow);
                    } else if event.id == next_id {
                        let _ = menu_tx.send(TrayCommand::NextWallpaper);
                    } else if event.id == toggle_id {
                        let _ = menu_tx.send(TrayCommand::TogglePause);
                    } else if event.id == stop_id {
                        let _ = menu_tx.send(TrayCommand::StopWallpaper);
                    } else if event.id == quit_id {
                        let _ = menu_tx.send(TrayCommand::Quit);
                        break;
                    }
                }
            });

            // Register global hotkeys: Ctrl+Alt+P (Pause), Ctrl+Alt+N (Next), Ctrl+Alt+M (Mute)
            unsafe {
                let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                let _ = RegisterHotKey(None, HOTKEY_TOGGLE_PAUSE, mods, b'P' as u32);
                let _ = RegisterHotKey(None, HOTKEY_NEXT_WALLPAPER, mods, b'N' as u32);
                let _ = RegisterHotKey(None, HOTKEY_TOGGLE_MUTE, mods, b'M' as u32);

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        match msg.wParam.0 as i32 {
                            HOTKEY_TOGGLE_PAUSE => {
                                let _ = cmd_tx.send(TrayCommand::TogglePause);
                            }
                            HOTKEY_NEXT_WALLPAPER => {
                                let _ = cmd_tx.send(TrayCommand::NextWallpaper);
                            }
                            HOTKEY_TOGGLE_MUTE => {
                                let _ = cmd_tx.send(TrayCommand::ToggleMute);
                            }
                            _ => {}
                        }
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = UnregisterHotKey(None, HOTKEY_TOGGLE_PAUSE);
                let _ = UnregisterHotKey(None, HOTKEY_NEXT_WALLPAPER);
                let _ = UnregisterHotKey(None, HOTKEY_TOGGLE_MUTE);
            }
        })
        .ok();
}
