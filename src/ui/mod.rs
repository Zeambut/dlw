pub mod icons;

use crate::engine::WallpaperEngine;
use crate::model::{
    CardDensity, MonitorTarget, PlaybackState, ScalingMode, TaskbarStyle, ThemePreset,
    UiCustomization, WallpaperItem, WallpaperKind,
};
use crate::thumbnail;
use crate::windows_desktop;
use gpui::{
    div, img, prelude::*, px, rgb, rgba, svg, Context, ExternalPaths, FontWeight, ObjectFit,
    SharedString, Window,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

const STATUS_LIVE: u32 = 0x22c55e;
const STATUS_PAUSED: u32 = 0xeab308;
const STATUS_ERROR: u32 = 0xef4444;

#[derive(Debug, Clone, Copy)]
struct ThemePalette {
    canvas: u32,
    tile: u32,
    elevated: u32,
    hover: u32,
    border: u32,
    border_active: u32,
    text: u32,
    text_sec: u32,
    text_muted: u32,
    accent_bg: u32,
    accent_fg: u32,
}

impl ThemePalette {
    fn from_ui(ui: &UiCustomization) -> Self {
        let mut p = match ui.theme {
            ThemePreset::Obsidian => Self {
                canvas: 0x0e0f12,
                tile: 0x131519,
                elevated: 0x1b1e24,
                hover: 0x22262e,
                border: 0x232730,
                border_active: 0x3b4252,
                text: 0xf1f3f5,
                text_sec: 0xa1a7b3,
                text_muted: 0x6b7280,
                accent_bg: 0xe5e7eb,
                accent_fg: 0x0e0f12,
            },
            ThemePreset::Zinc => Self {
                canvas: 0x121215,
                tile: 0x18181b,
                elevated: 0x202024,
                hover: 0x27272a,
                border: 0x27272a,
                border_active: 0x52525b,
                text: 0xfafafa,
                text_sec: 0xa1a1aa,
                text_muted: 0x71717a,
                accent_bg: 0xfafafa,
                accent_fg: 0x121215,
            },
            ThemePreset::Nord => Self {
                canvas: 0x1e222a,
                tile: 0x242933,
                elevated: 0x2e3440,
                hover: 0x3b4252,
                border: 0x343b48,
                border_active: 0x4c566a,
                text: 0xeceff4,
                text_sec: 0xa5b1c2,
                text_muted: 0x6f7c91,
                accent_bg: 0xeceff4,
                accent_fg: 0x1e222a,
            },
            ThemePreset::Light => Self {
                canvas: 0xf4f4f6,
                tile: 0xffffff,
                elevated: 0xf0f0f3,
                hover: 0xe4e4e7,
                border: 0xe4e4e7,
                border_active: 0xa1a1aa,
                text: 0x09090b,
                text_sec: 0x52525b,
                text_muted: 0x8e8e93,
                accent_bg: 0x09090b,
                accent_fg: 0xfafafa,
            },
        };

        if ui.accent_hex != 0 {
            p.accent_bg = ui.accent_hex;
            p.accent_fg = 0x09090b;
        }
        p
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Overview,
    Customize,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibraryFilter {
    All,
    Favorites,
}

impl LibraryFilter {
    fn label(&self) -> &'static str {
        match self {
            LibraryFilter::All => "All",
            LibraryFilter::Favorites => "Favorites",
        }
    }

    fn matches(&self, item: &WallpaperItem) -> bool {
        match self {
            LibraryFilter::All => true,
            LibraryFilter::Favorites => item.favorite,
        }
    }
}

fn icon(path: &'static str, size_px: f32, color: u32) -> impl IntoElement {
    svg().path(path).size(px(size_px)).text_color(rgb(color))
}

pub struct DlwAppView {
    engine: Arc<Mutex<WallpaperEngine>>,
    page: ActivePage,
    filter: LibraryFilter,
    editing_id: Option<String>,
    toast: Option<String>,
}

impl DlwAppView {
    pub fn new(engine: Arc<Mutex<WallpaperEngine>>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            if windows_desktop::is_manager_hidden() {
                continue;
            }
            let alive = this
                .update(cx, |_view, cx| {
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();

        Self {
            engine,
            page: ActivePage::Overview,
            filter: LibraryFilter::All,
            editing_id: None,
            toast: None,
        }
    }

    fn current_palette(&self) -> (ThemePalette, CardDensity) {
        if let Ok(eng) = self.engine.lock() {
            (
                ThemePalette::from_ui(&eng.config.ui_custom),
                eng.config.ui_custom.card_density,
            )
        } else {
            (
                ThemePalette::from_ui(&UiCustomization::default()),
                CardDensity::Normal,
            )
        }
    }

    fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut items = Vec::new();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let Some(kind) = WallpaperKind::detect(&path) else {
                continue;
            };
            let source = path.to_string_lossy().to_string();
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Untitled Wallpaper")
                .to_string();

            items.push(WallpaperItem {
                id: Uuid::new_v4().to_string(),
                title,
                subtitle: source.clone(),
                author: String::new(),
                kind,
                source,
                accent_color: 0x27272a,
                favorite: false,
                thumbnail: None,
            });
        }

        if items.is_empty() {
            self.toast = Some(
                "Supported files: Video (.mp4, .mkv, .webm, .mov, .avi) and Image/Anim (.png, .jpg, .bmp, .gif, .webp)."
                    .into(),
            );
            cx.notify();
            return;
        }

        let first_title = items[0].title.clone();
        self.toast = Some(format!("Importing {first_title}..."));
        self.page = ActivePage::Overview;
        cx.notify();

        let engine = Arc::clone(&self.engine);
        cx.spawn(async move |this, cx| {
            let last_item = items.last().cloned();
            cx.background_executor()
                .spawn(async move {
                    if let Ok(mut eng) = engine.lock() {
                        for it in items {
                            eng.add_wallpaper(it);
                        }
                        if let Some(last) = last_item {
                            eng.apply_wallpaper(last);
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.toast = Some(format!("Active: {first_title}"));
                cx.notify();
            });
        })
        .detach();
    }

    fn import_video_file(&mut self, cx: &mut Context<Self>) {
        self.toast = Some("Opening video picker...".into());
        cx.notify();

        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("dlw-file-picker".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Import Video / Image / GIF / WebP Wallpaper")
                    .add_filter(
                        "All Supported Media",
                        &[
                            "mp4", "mkv", "webm", "mov", "avi", "m4v", "png", "jpg", "jpeg",
                            "bmp", "gif", "webp",
                        ],
                    )
                    .add_filter("Video Files", &["mp4", "mkv", "webm", "mov", "avi", "m4v"])
                    .add_filter(
                        "Images & Animations",
                        &["png", "jpg", "jpeg", "bmp", "gif", "webp"],
                    )
                    .pick_files();
                let _ = tx.send(picked);
            })
            .ok();

        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;

            let _ = this.update(cx, |view, cx| {
                if let Some(paths) = picked {
                    view.import_paths(paths, cx);
                } else {
                    view.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn pick_custom_thumbnail(&mut self, wp_id: String, cx: &mut Context<Self>) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("dlw-thumb-picker".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Choose Custom Cover")
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp", "bmp"])
                    .pick_file();
                let _ = tx.send(picked);
            })
            .ok();

        let engine = Arc::clone(&self.engine);
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;

            if let Some(path) = picked {
                let p_str = path.to_string_lossy().to_string();
                if let Ok(mut eng) = engine.lock() {
                    eng.update_metadata(&wp_id, None, None, Some(Some(p_str)));
                }
                let _ = this.update(cx, |view, cx| {
                    view.toast = Some("Custom cover updated".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn add_pause_rule_app(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("dlw-rule-picker".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Select Application to Auto-Pause On")
                    .add_filter("Executable", &["exe"])
                    .pick_file();
                let _ = tx.send(picked);
            })
            .ok();

        let engine = Arc::clone(&self.engine);
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;

            if let Some(path) = picked {
                if let Some(exe_name) = path.file_name().and_then(|s| s.to_str()) {
                    let name = exe_name.to_string();
                    if let Ok(mut eng) = engine.lock() {
                        if !eng
                            .config
                            .behavior
                            .pause_rules
                            .iter()
                            .any(|r| r.eq_ignore_ascii_case(&name))
                        {
                            eng.config.behavior.pause_rules.push(name.clone());
                            eng.save();
                        }
                    }
                    let _ = this.update(cx, |view, cx| {
                        view.toast = Some(format!("Added pause rule: {name}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn browse_mpv_binary(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("dlw-mpv-picker".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Locate mpv.exe")
                    .add_filter("Executable", &["exe"])
                    .pick_file();
                let _ = tx.send(picked);
            })
            .ok();

        let engine = Arc::clone(&self.engine);
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;

            if let Some(path) = picked {
                let p_str = path.to_string_lossy().to_string();
                if let Ok(mut eng) = engine.lock() {
                    eng.config.mpv_path = p_str.clone();
                    eng.save();
                }
                let _ = this.update(cx, |view, cx| {
                    view.toast = Some("mpv.exe path updated".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn render_sidebar(&self, p: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let (tel, total_count, fav_count) = match self.engine.lock() {
            Ok(eng) => (
                eng.telemetry.current(),
                eng.config.wallpapers.len(),
                eng.config.wallpapers.iter().filter(|w| w.favorite).count(),
            ),
            Err(_) => (Default::default(), 0, 0),
        };

        let nav_item = |id: &'static str,
                        label: &'static str,
                        icon_path: &'static str,
                        badge: Option<String>,
                        target: ActivePage,
                        cx: &mut Context<Self>| {
            let active = self.page == target;
            div()
                .id(id)
                .w_full()
                .h(px(34.0))
                .px_2p5()
                .rounded_md()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .bg(if active {
                    rgb(p.elevated)
                } else {
                    rgb(p.tile)
                })
                .border_l_2()
                .border_color(if active {
                    rgb(p.accent_bg)
                } else {
                    rgb(p.tile)
                })
                .hover(move |s| s.bg(rgb(p.elevated)))
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.page = target;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(icon(
                            icon_path,
                            14.0,
                            if active { p.text } else { p.text_muted },
                        ))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active { rgb(p.text) } else { rgb(p.text_sec) })
                                .child(label),
                        ),
                )
                .when_some(badge, |el, b| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .child(b),
                    )
                })
        };

        let filter_item = |id: &'static str,
                           label: &'static str,
                           count_str: String,
                           target: LibraryFilter,
                           cx: &mut Context<Self>| {
            let active = self.page == ActivePage::Overview && self.filter == target;
            div()
                .id(id)
                .w_full()
                .h(px(30.0))
                .px_2p5()
                .rounded_md()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .bg(if active {
                    rgb(p.elevated)
                } else {
                    rgb(p.tile)
                })
                .hover(move |s| s.bg(rgb(p.elevated)))
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.page = ActivePage::Overview;
                    this.filter = target;
                    cx.notify();
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(if active { rgb(p.text) } else { rgb(p.text_sec) })
                        .child(label),
                )
                .child(div().text_xs().text_color(rgb(p.text_muted)).child(count_str))
        };

        div()
            .w(px(210.0))
            .h_full()
            .bg(rgb(p.tile))
            .border_r_1()
            .border_color(rgb(p.border))
            .p_3()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .px_1p5()
                            .py_1()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded_md()
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .child(
                                        img("icons/dlw-logo.png")
                                            .size(px(28.0))
                                            .object_fit(ObjectFit::Cover),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(p.text))
                                            .child("DLW"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(p.text_muted))
                                            .child("Desktop Live Wallpaper"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(nav_item(
                                "nav-library",
                                "Library",
                                "icons/grid.svg",
                                Some(format!("{total_count}")),
                                ActivePage::Overview,
                                cx,
                            ))
                            .child(nav_item(
                                "nav-effects",
                                "Effects & Display",
                                "icons/palette.svg",
                                None,
                                ActivePage::Customize,
                                cx,
                            ))
                            .child(nav_item(
                                "nav-prefs",
                                "Preferences",
                                "icons/sliders.svg",
                                None,
                                ActivePage::Settings,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .pt_3()
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .px_2p5()
                                    .pb_1()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text_muted))
                                    .child("COLLECTIONS"),
                            )
                            .child(filter_item(
                                "flt-all-side",
                                "All Media",
                                format!("{total_count}"),
                                LibraryFilter::All,
                                cx,
                            ))
                            .child(filter_item(
                                "flt-fav-side",
                                "Favorites",
                                format!("{fav_count}"),
                                LibraryFilter::Favorites,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(p.text_muted))
                    .child(format!("CPU {:.0}%", tel.cpu_percent))
                    .child(format!("RAM {:.0}%", tel.ram_percent)),
            )
    }

    fn render_page_toolbar(&self, p: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.page {
            ActivePage::Overview => match self.filter {
                LibraryFilter::All => "Library",
                LibraryFilter::Favorites => "Favorites",
            },
            ActivePage::Customize => "Effects & Display",
            ActivePage::Settings => "Preferences",
        };

        div()
            .h(px(48.0))
            .w_full()
            .px_6()
            .border_b_1()
            .border_color(rgb(p.border))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child(title),
                    )
                    .when_some(self.toast.clone(), |el, msg| {
                        el.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(rgb(p.elevated))
                                .border_1()
                                .border_color(rgb(p.border))
                                .text_xs()
                                .text_color(rgb(p.text_sec))
                                .child(msg),
                        )
                    }),
            )
            .child(
                div()
                    .id("top-import")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(p.elevated))
                    .border_1()
                    .border_color(rgb(p.border_active))
                    .hover(move |s| s.bg(rgb(p.hover)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.import_video_file(cx);
                    }))
                    .child(icon("icons/plus.svg", 13.0, p.text_sec))
                    .child("Add Media"),
            )
    }

    fn render_transport_dock(&self, p: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let (active_wp, state, muted, volume, active_displays) = match self.engine.lock() {
            Ok(eng) => {
                let snap = eng.snapshot();
                (
                    snap.active_wallpaper,
                    snap.state,
                    eng.config.muted,
                    eng.config.volume,
                    snap.active_displays,
                )
            }
            Err(_) => (None, PlaybackState::Stopped, true, 50, 0),
        };

        let is_running = state != PlaybackState::Stopped;
        let is_paused = matches!(
            state,
            PlaybackState::PausedByUser
                | PlaybackState::PausedByFullscreen
                | PlaybackState::PausedByMaximized
                | PlaybackState::PausedByBattery
                | PlaybackState::PausedByLock
                | PlaybackState::PausedByRdp
                | PlaybackState::PausedByAppRule
        );
        let status_dot_color = match state {
            PlaybackState::Playing => STATUS_LIVE,
            PlaybackState::Stopped => p.text_muted,
            _ => STATUS_PAUSED,
        };
        let thumb_path = active_wp.as_ref().and_then(thumbnail::resolve_thumbnail);
        let active_title = active_wp
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_else(|| "No Active Wallpaper".into());

        div()
            .h(px(56.0))
            .w_full()
            .px_4()
            .bg(rgb(p.tile))
            .border_t_1()
            .border_color(rgb(p.border))
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .w(px(300.0))
                    .child(
                        div()
                            .w(px(52.0))
                            .h(px(32.0))
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if let Some(tp) = thumb_path {
                                img(tp)
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else {
                                icon("icons/film.svg", 13.0, p.text_muted).into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .truncate()
                                    .child(active_title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .bg(rgb(status_dot_color)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(p.text_muted))
                                            .child(format!(
                                                "{} · {} display",
                                                state.label(),
                                                active_displays.max(1)
                                            )),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id("dock-toggle-pause")
                            .h(px(30.0))
                            .px_3()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if is_running {
                                rgb(p.accent_bg)
                            } else {
                                rgb(p.elevated)
                            })
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_running {
                                rgb(p.accent_fg)
                            } else {
                                rgb(p.text_muted)
                            })
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.toggle_user_pause();
                                }
                                cx.notify();
                            }))
                            .child(icon(
                                if is_paused || !is_running {
                                    "icons/play.svg"
                                } else {
                                    "icons/pause.svg"
                                },
                                11.0,
                                if is_running { p.accent_fg } else { p.text_muted },
                            ))
                            .child(if !is_running {
                                "Idle"
                            } else if is_paused {
                                "Resume"
                            } else {
                                "Pause"
                            }),
                    )
                    .when(is_running, |el| {
                        el.child(
                            div()
                                .id("dock-stop")
                                .size(px(30.0))
                                .rounded_md()
                                .cursor_pointer()
                                .bg(rgb(p.elevated))
                                .border_1()
                                .border_color(rgb(p.border))
                                .hover(move |s| s.bg(rgb(p.hover)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|this, _ev, _win, cx| {
                                    let engine = Arc::clone(&this.engine);
                                    cx.spawn(async move |view, cx| {
                                        cx.background_executor()
                                            .spawn(async move {
                                                if let Ok(mut eng) = engine.lock() {
                                                    eng.stop();
                                                }
                                            })
                                            .await;
                                        let _ = view.update(cx, |v, cx| {
                                            v.toast = Some("Wallpaper stopped".into());
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                }))
                                .child(icon("icons/stop.svg", 11.0, p.text_sec)),
                        )
                    })
                    .child(
                        div()
                            .id("dock-next")
                            .size(px(30.0))
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .hover(move |s| s.bg(rgb(p.hover)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                let engine = Arc::clone(&this.engine);
                                this.toast = Some("Switching wallpaper...".into());
                                cx.notify();
                                cx.spawn(async move |view, cx| {
                                    let next_title = cx
                                        .background_executor()
                                        .spawn(async move {
                                            engine
                                                .lock()
                                                .ok()
                                                .and_then(|mut e| e.next_wallpaper())
                                        })
                                        .await;
                                    let _ = view.update(cx, |v, cx| {
                                        v.toast = next_title.map(|t| format!("Active: {t}"));
                                        cx.notify();
                                    });
                                })
                                .detach();
                            }))
                            .child(icon("icons/skip-forward.svg", 12.0, p.text_sec)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_0p5()
                    .rounded_md()
                    .bg(rgb(p.elevated))
                    .border_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .id("dock-mute")
                            .size(px(24.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgb(p.hover)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    let next = !eng.config.muted;
                                    eng.set_muted(next);
                                }
                                cx.notify();
                            }))
                            .child(icon(
                                if muted {
                                    "icons/volume-x.svg"
                                } else {
                                    "icons/volume.svg"
                                },
                                13.0,
                                if muted { p.text_muted } else { p.text },
                            )),
                    )
                    .child(
                        div()
                            .id("dock-vol-down")
                            .px_1p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .hover(move |s| s.bg(rgb(p.hover)).text_color(rgb(p.text)))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    let next = eng.config.volume.saturating_sub(10);
                                    eng.set_volume(next);
                                }
                                cx.notify();
                            }))
                            .child("-"),
                    )
                    .child(
                        div()
                            .w(px(34.0))
                            .text_center()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .child(format!("{volume}%")),
                    )
                    .child(
                        div()
                            .id("dock-vol-up")
                            .px_1p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .hover(move |s| s.bg(rgb(p.hover)).text_color(rgb(p.text)))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    let next = (eng.config.volume + 10).min(100);
                                    eng.set_volume(next);
                                }
                                cx.notify();
                            }))
                            .child("+"),
                    ),
            )
    }

    fn render_overview_bento(
        &self,
        p: ThemePalette,
        density: CardDensity,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            wallpapers,
            active_wp,
            state,
            last_error,
            muted,
            volume,
            auto_pause,
            mpv_ok,
            mon_mode,
            sel_disp,
            active_displays,
        ) = match self.engine.lock() {
            Ok(eng) => {
                let snap = eng.snapshot();
                (
                    eng.config.wallpapers.clone(),
                    snap.active_wallpaper,
                    snap.state,
                    snap.last_error,
                    eng.config.muted,
                    eng.config.volume,
                    eng.config.auto_pause_fullscreen,
                    snap.mpv_available,
                    eng.config.behavior.monitor_target,
                    eng.selected_display,
                    snap.active_displays,
                )
            }
            Err(_) => (
                vec![],
                None,
                PlaybackState::Stopped,
                None,
                true,
                50,
                true,
                false,
                MonitorTarget::Primary,
                0,
                0,
            ),
        };

        let monitors = windows_desktop::enumerate_monitors();
        let is_running = state != PlaybackState::Stopped;
        let is_paused = matches!(
            state,
            PlaybackState::PausedByUser
                | PlaybackState::PausedByFullscreen
                | PlaybackState::PausedByMaximized
                | PlaybackState::PausedByBattery
                | PlaybackState::PausedByLock
                | PlaybackState::PausedByRdp
                | PlaybackState::PausedByAppRule
        );
        let active_id = active_wp.as_ref().map(|w| w.id.clone());

        let status_dot_color = match state {
            PlaybackState::Playing => STATUS_LIVE,
            PlaybackState::Stopped => p.text_muted,
            _ => STATUS_PAUSED,
        };

        let active_title = active_wp
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_else(|| "No Active Wallpaper".into());

        let active_meta = active_wp
            .as_ref()
            .map(|w| {
                let file = Path::new(&w.source)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&w.source);
                format!("VIDEO  /  {file}  /  {} display(s)", active_displays.max(1))
            })
            .unwrap_or_else(|| {
                self.toast
                    .clone()
                    .unwrap_or_else(|| "Drop .mp4 video files anywhere or select a card below".into())
            });

        let now_playing_tile = div()
            .flex_1()
            .min_w_0()
            .h(px(192.0))
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(rgb(status_dot_color)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text_sec))
                                    .child(state.label()),
                            ),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .child(icon("icons/film.svg", 12.0, p.text_sec))
                            .child("MP4"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .truncate()
                            .child(active_title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .truncate()
                            .child(active_meta),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("hero-play-pause")
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(if is_running {
                                        rgb(p.accent_bg)
                                    } else {
                                        rgb(p.elevated)
                                    })
                                    .text_color(if is_running {
                                        rgb(p.accent_fg)
                                    } else {
                                        rgb(p.text_muted)
                                    })
                                    .when(is_running, |el| {
                                        el.on_click(cx.listener(|this, _ev, _win, cx| {
                                            if let Ok(mut eng) = this.engine.lock() {
                                                eng.toggle_user_pause();
                                            }
                                            cx.notify();
                                        }))
                                    })
                                    .child(icon(
                                        if is_paused || !is_running {
                                            "icons/play.svg"
                                        } else {
                                            "icons/pause.svg"
                                        },
                                        12.0,
                                        if is_running { p.accent_fg } else { p.text_muted },
                                    ))
                                    .child(if !is_running {
                                        "Idle"
                                    } else if is_paused {
                                        "Resume"
                                    } else {
                                        "Pause"
                                    }),
                            )
                            .when(is_running, |el| {
                                el.child(
                                    div()
                                        .id("hero-stop")
                                        .size(px(30.0))
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .bg(rgb(p.elevated))
                                        .border_1()
                                        .border_color(rgb(p.border))
                                        .hover(move |s| s.bg(rgb(p.hover)))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(|this, _ev, _win, cx| {
                                            let engine = Arc::clone(&this.engine);
                                            cx.spawn(async move |view, cx| {
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        if let Ok(mut eng) = engine.lock() {
                                                            eng.stop();
                                                        }
                                                    })
                                                    .await;
                                                let _ = view.update(cx, |v, cx| {
                                                    v.toast = Some("Wallpaper stopped".into());
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        }))
                                        .child(icon("icons/stop.svg", 11.0, p.text_sec)),
                                )
                            })
                            .child(
                                div()
                                    .id("hero-next")
                                    .size(px(30.0))
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        let engine = Arc::clone(&this.engine);
                                        this.toast = Some("Switching video...".into());
                                        cx.notify();
                                        cx.spawn(async move |view, cx| {
                                            let next_title = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    engine
                                                        .lock()
                                                        .ok()
                                                        .and_then(|mut e| e.next_wallpaper())
                                                })
                                                .await;
                                            let _ = view.update(cx, |v, cx| {
                                                v.toast = next_title.map(|t| format!("Active: {t}"));
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }))
                                    .child(icon("icons/skip-forward.svg", 13.0, p.text_sec)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .p_1()
                            .rounded_lg()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .child(
                                div()
                                    .id("hero-mute")
                                    .size(px(24.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            let next = !eng.config.muted;
                                            eng.set_muted(next);
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        if muted {
                                            "icons/volume-x.svg"
                                        } else {
                                            "icons/volume.svg"
                                        },
                                        13.0,
                                        if muted { p.text_muted } else { p.text },
                                    )),
                            )
                            .child(
                                div()
                                    .id("hero-vol-down")
                                    .px_1p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(rgb(p.text_sec))
                                    .hover(move |s| s.bg(rgb(p.hover)).text_color(rgb(p.text)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            let next = eng.config.volume.saturating_sub(10);
                                            eng.set_volume(next);
                                        }
                                        cx.notify();
                                    }))
                                    .child("-"),
                            )
                            .child(
                                div()
                                    .w(px(34.0))
                                    .text_center()
                                    .text_xs()
                                    .text_color(rgb(p.text_sec))
                                    .child(format!("{volume}%")),
                            )
                            .child(
                                div()
                                    .id("hero-vol-up")
                                    .px_1p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(rgb(p.text_sec))
                                    .hover(move |s| s.bg(rgb(p.hover)).text_color(rgb(p.text)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            let next = (eng.config.volume + 10).min(100);
                                            eng.set_volume(next);
                                        }
                                        cx.notify();
                                    }))
                                    .child("+"),
                            ),
                    ),
            );

        let right_bento_column = div()
            .w(px(320.0))
            .h(px(192.0))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("bento-import-file")
                    .flex_1()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(p.tile))
                    .border_1()
                    .border_color(rgb(p.border))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(p.elevated)).border_color(rgb(p.border_active)))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.import_video_file(cx);
                    }))
                    .child(icon("icons/plus.svg", 16.0, p.text))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child("Import or Drop Video"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.text_muted))
                                    .child(".mp4, .mkv, .webm, .mov"),
                            ),
                    ),
            )
            .child(
                div()
                    .h(px(68.0))
                    .px_4()
                    .rounded_lg()
                    .bg(rgb(p.tile))
                    .border_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("bento-autopause-toggle")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.auto_pause_fullscreen =
                                        !eng.config.auto_pause_fullscreen;
                                    eng.save();
                                }
                                cx.notify();
                            }))
                            .child(icon("icons/monitor.svg", 15.0, p.text_sec))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(p.text))
                                            .child("Auto-Pause"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if auto_pause {
                                                rgb(STATUS_LIVE)
                                            } else {
                                                rgb(p.text_muted)
                                            })
                                            .child(if auto_pause { "Enabled" } else { "Off" }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("bento-engine-badge")
                            .px_2p5()
                            .py_1()
                            .rounded_lg()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .cursor_pointer()
                            .hover(move |s| s.border_color(rgb(p.border_active)))
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                this.page = ActivePage::Settings;
                                cx.notify();
                            }))
                            .child(if mpv_ok { "DLW Engine" } else { "DLW Engine" }),
                    ),
            );

        let editor_bar = self.editing_id.as_ref().and_then(|eid| {
            wallpapers.iter().find(|w| &w.id == eid).map(|item| {
                let id_title = item.id.clone();
                let id_author = item.id.clone();
                let id_thumb = item.id.clone();
                let id_clear_thumb = item.id.clone();
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(p.elevated))
                    .border_1()
                    .border_color(rgb(p.border_active))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child(format!("Editing: {}", item.title)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.text_muted))
                                    .child(if item.author.is_empty() {
                                        "Copy text to clipboard to rename Title/Author, or pick a custom cover image.".to_string()
                                    } else {
                                        format!("Author: {}", item.author)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("edit-paste-title")
                                    .px_2p5()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.tile))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .text_xs()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                                        if let Some(txt) =
                                            cx.read_from_clipboard().and_then(|c| c.text())
                                        {
                                            if let Ok(mut eng) = this.engine.lock() {
                                                eng.update_metadata(
                                                    &id_title,
                                                    Some(txt),
                                                    None,
                                                    None,
                                                );
                                            }
                                            this.toast = Some("Title updated".into());
                                            cx.notify();
                                        }
                                    }))
                                    .child("Paste Title"),
                            )
                            .child(
                                div()
                                    .id("edit-paste-author")
                                    .px_2p5()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.tile))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .text_xs()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                                        if let Some(txt) =
                                            cx.read_from_clipboard().and_then(|c| c.text())
                                        {
                                            if let Ok(mut eng) = this.engine.lock() {
                                                eng.update_metadata(
                                                    &id_author,
                                                    None,
                                                    Some(txt),
                                                    None,
                                                );
                                            }
                                            this.toast = Some("Author updated".into());
                                            cx.notify();
                                        }
                                    }))
                                    .child("Paste Author"),
                            )
                            .child(
                                div()
                                    .id("edit-pick-thumb")
                                    .px_2p5()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.accent_bg))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.accent_fg))
                                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                                        this.pick_custom_thumbnail(id_thumb.clone(), cx);
                                    }))
                                    .child("Custom Cover"),
                            )
                            .child(
                                div()
                                    .id("edit-reset-thumb")
                                    .px_2()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.tile))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_xs()
                                    .text_color(rgb(p.text_sec))
                                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            eng.update_metadata(
                                                &id_clear_thumb,
                                                None,
                                                None,
                                                Some(None),
                                            );
                                        }
                                        cx.notify();
                                    }))
                                    .child("Reset"),
                            )
                            .child(
                                div()
                                    .id("edit-close")
                                    .px_2()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(rgb(p.text_muted))
                                    .hover(move |s| s.text_color(rgb(p.text)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        this.editing_id = None;
                                        cx.notify();
                                    }))
                                    .child("Done"),
                            ),
                    )
            })
        });

        let indep_bar = if mon_mode == MonitorTarget::Independent {
            let row = div()
                .px_4()
                .py_2p5()
                .rounded_xl()
                .bg(rgb(p.tile))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text_sec))
                        .child("Independent Multi-Monitor — Assigning to:"),
                );
            let mut pills = div().flex().items_center().gap_1p5();
            for m in &monitors {
                let active = sel_disp == m.index;
                let idx = m.index;
                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("indep-disp-{idx}")))
                        .px_2p5()
                        .py_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .bg(if active {
                            rgb(p.accent_bg)
                        } else {
                            rgb(p.elevated)
                        })
                        .text_color(if active {
                            rgb(p.accent_fg)
                        } else {
                            rgb(p.text_sec)
                        })
                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.selected_display = idx;
                            }
                            cx.notify();
                        }))
                        .child(format!("Display {} ({}x{})", idx + 1, m.width, m.height)),
                );
            }
            Some(row.child(pills))
        } else {
            None
        };

        let filters = [LibraryFilter::All, LibraryFilter::Favorites];
        let filtered: Vec<WallpaperItem> = wallpapers
            .into_iter()
            .filter(|w| self.filter.matches(w))
            .collect();
        let count = filtered.len();

        let mut filter_pills = div().flex().items_center().gap_1();
        for f in filters {
            let selected = self.filter == f;
            filter_pills = filter_pills.child(
                div()
                    .id(SharedString::from(format!("flt-{}", f.label())))
                    .px_2p5()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if selected {
                        rgb(p.hover)
                    } else {
                        rgba(0x00000000)
                    })
                    .text_color(if selected { rgb(p.text) } else { rgb(p.text_sec) })
                    .hover(move |s| s.text_color(rgb(p.text)))
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        this.filter = f;
                        cx.notify();
                    }))
                    .child(f.label()),
            );
        }

        let card_w = density.card_width();
        let mut bento_grid = div().flex().flex_wrap().items_start().gap_3();
        for item in filtered {
            let is_active = active_id.as_deref() == Some(item.id.as_str());
            let is_fav = item.favorite;
            let is_local_file = Path::new(&item.source).exists();
            let thumb_path = thumbnail::resolve_thumbnail(&item);
            let apply_item = item.clone();
            let fav_id = item.id.clone();
            let edit_id = item.id.clone();
            let reveal_src = item.source.clone();
            let remove_id = item.id.clone();

            let meta_line = if !item.author.is_empty() {
                item.author.clone()
            } else {
                Path::new(&item.source)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&item.source)
                    .to_string()
            };

            let thumb_content = if let Some(tp) = thumb_path {
                img(tp)
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("icons/film.svg", 24.0, p.text_muted))
                    .into_any_element()
            };

            let kind_badge = match item.kind {
                WallpaperKind::Image => "IMAGE",
                WallpaperKind::Video => "VIDEO",
            };
            let subtitle_text = if !item.author.is_empty() {
                item.author.clone()
            } else if is_active {
                "Active on desktop".into()
            } else {
                match item.kind {
                    WallpaperKind::Image => "Image / Animation".into(),
                    WallpaperKind::Video => "Live Video".into(),
                }
            };

            let thumb_h = (card_w * 0.5625).round();
            let card_h = thumb_h + 68.0;
            let tile = div()
                .w(px(card_w))
                .h(px(card_h))
                .rounded_lg()
                .overflow_hidden()
                .bg(rgb(p.tile))
                .border_1()
                .border_color(if is_active {
                    rgb(p.accent_bg)
                } else {
                    rgb(p.border)
                })
                .flex()
                .flex_col()
                // Clickable 16:9 Thumbnail with crisp overlay badge
                .child(
                    div()
                        .id(SharedString::from(format!("apply-{}", item.id)))
                        .relative()
                        .w_full()
                        .h(px(thumb_h))
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(rgb(p.elevated))
                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                            let engine = Arc::clone(&this.engine);
                            let item_clone = apply_item.clone();
                            this.toast = Some(if is_active {
                                "Stopping...".into()
                            } else {
                                format!("Applying {}...", item_clone.title)
                            });
                            cx.notify();

                            cx.spawn(async move |view, cx| {
                                let title = item_clone.title.clone();
                                cx.background_executor()
                                    .spawn(async move {
                                        if let Ok(mut eng) = engine.lock() {
                                            if is_active {
                                                eng.stop();
                                            } else {
                                                eng.apply_wallpaper(item_clone);
                                            }
                                        }
                                    })
                                    .await;

                                let _ = view.update(cx, |v, cx| {
                                    v.toast = Some(if is_active {
                                        "Stopped".into()
                                    } else {
                                        format!("Active: {title}")
                                    });
                                    cx.notify();
                                });
                            })
                            .detach();
                        }))
                        .child(thumb_content)
                        .child(
                            div()
                                .absolute()
                                .top_2()
                                .left_2()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(rgba(0x0b0c10cc))
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(is_active, |el| {
                                    el.child(
                                        div()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .bg(rgb(STATUS_LIVE)),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xf1f3f5))
                                        .child(if is_active { "ACTIVE" } else { kind_badge }),
                                ),
                        ),
                )
                // Clean 2-row footer: full-width Title on row 1, subtitle + actions on row 2
                .child(
                    div()
                        .px_3()
                        .py_2p5()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .truncate()
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(if is_active {
                                            rgb(STATUS_LIVE)
                                        } else {
                                            rgb(p.text_muted)
                                        })
                                        .truncate()
                                        .child(subtitle_text),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("fav-{}", item.id)))
                                                .size(px(22.0))
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(rgb(p.elevated)))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(move |this, _ev, _win, cx| {
                                                    if let Ok(mut eng) = this.engine.lock() {
                                                        eng.toggle_favorite(&fav_id);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(icon(
                                                    if is_fav {
                                                        "icons/star-filled.svg"
                                                    } else {
                                                        "icons/star.svg"
                                                    },
                                                    11.5,
                                                    if is_fav {
                                                        STATUS_PAUSED
                                                    } else {
                                                        p.text_muted
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("edit-{}", item.id)))
                                                .size(px(22.0))
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(rgb(p.elevated)))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(move |this, _ev, _win, cx| {
                                                    this.editing_id = Some(edit_id.clone());
                                                    cx.notify();
                                                }))
                                                .child(icon("icons/edit.svg", 11.5, p.text_muted)),
                                        )
                                        .when(is_local_file, |el| {
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "open-{}",
                                                        item.id
                                                    )))
                                                    .size(px(22.0))
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(rgb(p.elevated)))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(
                                                        move |_this, _ev, _win, _cx| {
                                                            windows_desktop::reveal_in_explorer(
                                                                &reveal_src,
                                                            );
                                                        },
                                                    ))
                                                    .child(icon(
                                                        "icons/external-link.svg",
                                                        11.5,
                                                        p.text_muted,
                                                    )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("del-{}", item.id)))
                                                .size(px(22.0))
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(rgb(p.elevated)))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(move |this, _ev, _win, cx| {
                                                    if let Ok(mut eng) = this.engine.lock() {
                                                        eng.remove_wallpaper(&remove_id);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(icon("icons/trash.svg", 11.5, p.text_muted)),
                                        ),
                                ),
                        ),
                );

            bento_grid = bento_grid.child(tile);
        }

        if count > 0 {
            let add_h = (card_w * 0.5625).round() + 68.0;
            bento_grid = bento_grid.child(
                div()
                    .id("grid-add-media")
                    .w(px(card_w))
                    .h(px(add_h))
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(rgb(p.canvas))
                    .border_1()
                    .border_color(rgb(p.border))
                    .hover(move |s| s.bg(rgb(p.tile)).border_color(rgb(p.border_active)))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.import_video_file(cx);
                    }))
                    .child(icon("icons/plus.svg", 20.0, p.text_muted))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text_sec))
                            .child("Add Media"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(p.text_muted))
                            .child("Video, Image, GIF, WebP"),
                    ),
            );
        }

        let library_content = if count == 0 {
            div()
                .w_full()
                .py_12()
                .px_6()
                .rounded_lg()
                .bg(rgb(p.tile))
                .border_1()
                .border_color(rgb(p.border))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2p5()
                .child(icon("icons/film.svg", 22.0, p.text_muted))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child("Your library is empty"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text_muted))
                        .child("Drag & drop video, image, GIF, or WebP files anywhere in this window."),
                )
                .child(
                    div()
                        .id("empty-import-btn")
                        .mt_1()
                        .px_3p5()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgb(p.elevated))
                        .border_1()
                        .border_color(rgb(p.border_active))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.import_video_file(cx);
                        }))
                        .child("Add Media"),
                )
                .into_any_element()
        } else {
            bento_grid.into_any_element()
        };

        let _ = (now_playing_tile, right_bento_column, filter_pills);

        div()
            .flex()
            .flex_col()
            .gap_4()
            .when_some(last_error, |el, err| {
                el.child(
                    div()
                        .px_3p5()
                        .py_2p5()
                        .rounded_md()
                        .bg(rgb(0x1c1113))
                        .border_1()
                        .border_color(rgb(0x451a1d))
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(rgb(STATUS_ERROR))
                        .child(err),
                )
            })
            .when_some(indep_bar, |el, bar| el.child(bar))
            .when_some(editor_bar, |el, bar| el.child(bar))
            .child(library_content)
    }

    fn render_customize_bento(&self, p: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let (wc, ui_c, playlist, mon_target, taskbar_style) = match self.engine.lock() {
            Ok(eng) => (
                eng.config.wallpaper_custom.clone(),
                eng.config.ui_custom.clone(),
                eng.config.playlist.clone(),
                eng.config.behavior.monitor_target,
                eng.config.behavior.taskbar_style,
            ),
            Err(_) => (
                Default::default(),
                UiCustomization::default(),
                Default::default(),
                MonitorTarget::Primary,
                TaskbarStyle::Default,
            ),
        };
        let monitors = windows_desktop::enumerate_monitors();

        let stepper_row = |id_prefix: &'static str,
                           label: &'static str,
                           value_text: String,
                           on_dec: Box<dyn Fn(&mut DlwAppView, &mut Context<DlwAppView>)>,
                           on_inc: Box<dyn Fn(&mut DlwAppView, &mut Context<DlwAppView>)>,
                           cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .py_1()
                .child(div().text_xs().text_color(rgb(p.text_sec)).child(label))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .p_0p5()
                        .rounded_lg()
                        .bg(rgb(p.elevated))
                        .border_1()
                        .border_color(rgb(p.border))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-dec")))
                                .w(px(24.0))
                                .h(px(22.0))
                                .rounded_md()
                                .cursor_pointer()
                                .hover(move |s| s.bg(rgb(p.hover)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(move |this, _ev, _win, cx| {
                                    on_dec(this, cx);
                                }))
                                .child("-"),
                        )
                        .child(
                            div()
                                .w(px(52.0))
                                .text_center()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(value_text),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-inc")))
                                .w(px(24.0))
                                .h(px(22.0))
                                .rounded_md()
                                .cursor_pointer()
                                .hover(move |s| s.bg(rgb(p.hover)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(move |this, _ev, _win, cx| {
                                    on_inc(this, cx);
                                }))
                                .child("+"),
                        ),
                )
        };

        let mini_toggle = |id: &'static str,
                           label: &'static str,
                           on: bool,
                           cb: Box<dyn Fn(&mut DlwAppView, &mut Context<DlwAppView>)>,
                           cx: &mut Context<Self>| {
            div()
                .id(id)
                .px_2p5()
                .py_1()
                .rounded_lg()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .bg(if on {
                    rgb(p.accent_bg)
                } else {
                    rgb(p.elevated)
                })
                .border_1()
                .border_color(if on {
                    rgb(p.accent_bg)
                } else {
                    rgb(p.border)
                })
                .text_color(if on {
                    rgb(p.accent_fg)
                } else {
                    rgb(p.text_sec)
                })
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    cb(this, cx);
                }))
                .child(label)
        };

        // --- TILE 1: VIDEO GRADING ---
        let mut scaling_group = div().flex().items_center().gap_1();
        for mode in [ScalingMode::Fill, ScalingMode::Fit, ScalingMode::Stretch] {
            let active = wc.scaling == mode;
            scaling_group = scaling_group.child(
                div()
                    .id(SharedString::from(format!("scale-{}", mode.label())))
                    .px_2p5()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.update_wallpaper_customization(|c| c.scaling = mode);
                        }
                        cx.notify();
                    }))
                    .child(mode.label()),
            );
        }

        let media_tile = div()
            .flex_1()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("icons/film.svg", 16.0, p.text_sec))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child("Video Grading"),
                            ),
                    )
                    .child(
                        div()
                            .id("cust-reset-wp")
                            .px_2()
                            .py_1()
                            .rounded_lg()
                            .cursor_pointer()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .hover(move |s| s.bg(rgb(p.hover)))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.reset_wallpaper_customization();
                                }
                                cx.notify();
                            }))
                            .child(icon("icons/rotate-ccw.svg", 11.0, p.text_sec))
                            .child("Reset"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .py_1()
                    .child(div().text_xs().text_color(rgb(p.text_sec)).child("Scaling"))
                    .child(scaling_group),
            )
            .child(stepper_row(
                "wp-speed",
                "Playback Speed",
                format!("{:.2}x", wc.playback_speed),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.playback_speed = (c.playback_speed - 0.25).clamp(0.25, 2.0);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.playback_speed = (c.playback_speed + 0.25).clamp(0.25, 2.0);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ))
            .child(stepper_row(
                "wp-bright",
                "Brightness",
                format!("{}%", (wc.brightness * 100.0).round() as i32),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.brightness = (c.brightness - 0.1).clamp(0.2, 2.0);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.brightness = (c.brightness + 0.1).clamp(0.2, 2.0);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ))
            .child(stepper_row(
                "wp-contrast",
                "Contrast",
                format!("{}%", (wc.contrast * 100.0).round() as i32),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.contrast = (c.contrast - 0.1).clamp(0.2, 2.0);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.contrast = (c.contrast + 0.1).clamp(0.2, 2.0);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ))
            .child(stepper_row(
                "wp-sat",
                "Saturation",
                format!("{}%", (wc.saturation * 100.0).round() as i32),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.saturation = (c.saturation - 0.1).clamp(0.0, 2.0);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.saturation = (c.saturation + 0.1).clamp(0.0, 2.0);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ))
            .child(stepper_row(
                "wp-blur",
                "Gaussian Blur",
                format!("{}px", wc.blur_px),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.blur_px = c.blur_px.saturating_sub(2);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.blur_px = (c.blur_px + 2).min(20);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ))
            .child(stepper_row(
                "wp-hue",
                "Hue Shift",
                format!("{}°", wc.hue_deg),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.hue_deg = (c.hue_deg - 15).clamp(-180, 180);
                        });
                    }
                    cx.notify();
                }),
                Box::new(|this, cx| {
                    if let Ok(mut eng) = this.engine.lock() {
                        eng.update_wallpaper_customization(|c| {
                            c.hue_deg = (c.hue_deg + 15).clamp(-180, 180);
                        });
                    }
                    cx.notify();
                }),
                cx,
            ));

        // --- TILE 1B: MOTION, AUDIO-REACTIVE & APPLY ANYWHERE ---
        let effects_tile = div()
            .flex_1()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pb_2()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .child(icon("icons/shader.svg", 16.0, p.text_sec))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child("Motion & Reactive Effects"),
                            ),
                    )
                    .child(stepper_row(
                        "wp-vignette",
                        "Vignette",
                        format!("{}%", (wc.vignette * 100.0).round() as i32),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.vignette = (c.vignette - 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.vignette = (c.vignette + 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(stepper_row(
                        "wp-parallax",
                        "Mouse Parallax 3D",
                        format!("{}%", (wc.parallax * 100.0).round() as i32),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.parallax = (c.parallax - 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.parallax = (c.parallax + 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(stepper_row(
                        "wp-audio-reactive",
                        "Audio Reactive (WASAPI)",
                        format!("{}%", (wc.audio_reactive * 100.0).round() as i32),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.audio_reactive = (c.audio_reactive - 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                eng.update_wallpaper_customization(|c| {
                                    c.audio_reactive = (c.audio_reactive + 0.1).clamp(0.0, 1.0);
                                });
                            }
                            cx.notify();
                        }),
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .py_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.text_sec))
                                    .child("Ken Burns (Zoom & Pan)"),
                            )
                            .child(
                                div()
                                    .id("toggle-ken-burns")
                                    .px_3()
                                    .py_1()
                                    .rounded_lg()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .bg(rgb(if wc.ken_burns { p.accent_bg } else { p.elevated }))
                                    .border_1()
                                    .border_color(rgb(if wc.ken_burns { p.accent_bg } else { p.border }))
                                    .text_color(rgb(if wc.ken_burns { p.accent_fg } else { p.text }))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            eng.update_wallpaper_customization(|c| {
                                                c.ken_burns = !c.ken_burns;
                                            });
                                        }
                                        cx.notify();
                                    }))
                                    .child(if wc.ken_burns { "Enabled" } else { "Off" }),
                            ),
                    ),
            )
            .child(
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_muted))
                            .child("APPLY ANYWHERE"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .id("apply-lock-screen")
                                    .flex_1()
                                    .py_1p5()
                                    .rounded_lg()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_center()
                                    .cursor_pointer()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text))
                                    .hover(move |s| s.bg(rgb(p.accent_bg)).text_color(rgb(p.accent_fg)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        let wp = this
                                            .engine
                                            .lock()
                                            .ok()
                                            .and_then(|e| e.current_or_first_wallpaper());
                                        let Some(wp) = wp else {
                                            this.toast = Some("No wallpaper selected or in library.".into());
                                            cx.notify();
                                            return;
                                        };
                                        this.toast = Some("Applying to Windows Lock Screen...".into());
                                        cx.notify();
                                        let (tx, rx) = crossbeam_channel::bounded(1);
                                        std::thread::Builder::new()
                                            .name("dlw-apply-lock".into())
                                            .spawn(move || {
                                                let _ = tx.send(WallpaperEngine::apply_wallpaper_to_lock_screen(&wp));
                                            })
                                            .ok();
                                        cx.spawn(async move |view, cx| {
                                            let res = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    rx.recv().unwrap_or_else(|_| Err(anyhow::anyhow!("Worker cancelled")))
                                                })
                                                .await;
                                            let _ = view.update(cx, |v, cx| {
                                                v.toast = Some(match res {
                                                    Ok(msg) => msg,
                                                    Err(e) => format!("Lock Screen error: {e}"),
                                                });
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }))
                                    .child("Lock Screen"),
                            )
                            .child(
                                div()
                                    .id("apply-static-desktop")
                                    .flex_1()
                                    .py_1p5()
                                    .rounded_lg()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_center()
                                    .cursor_pointer()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text))
                                    .hover(move |s| s.bg(rgb(p.accent_bg)).text_color(rgb(p.accent_fg)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        let wp = this
                                            .engine
                                            .lock()
                                            .ok()
                                            .and_then(|e| e.current_or_first_wallpaper());
                                        let Some(wp) = wp else {
                                            this.toast = Some("No wallpaper selected or in library.".into());
                                            cx.notify();
                                            return;
                                        };
                                        this.toast = Some("Applying to Windows Static Desktop...".into());
                                        cx.notify();
                                        let (tx, rx) = crossbeam_channel::bounded(1);
                                        std::thread::Builder::new()
                                            .name("dlw-apply-desktop".into())
                                            .spawn(move || {
                                                let _ = tx.send(WallpaperEngine::apply_wallpaper_to_static_desktop(&wp));
                                            })
                                            .ok();
                                        cx.spawn(async move |view, cx| {
                                            let res = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    rx.recv().unwrap_or_else(|_| Err(anyhow::anyhow!("Worker cancelled")))
                                                })
                                                .await;
                                            let _ = view.update(cx, |v, cx| {
                                                v.toast = Some(match res {
                                                    Ok(msg) => msg,
                                                    Err(e) => format!("Static Desktop error: {e}"),
                                                });
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }))
                                    .child("Static Desktop"),
                            )
                            .child(
                                div()
                                    .id("apply-screensaver")
                                    .flex_1()
                                    .py_1p5()
                                    .rounded_lg()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_center()
                                    .cursor_pointer()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text))
                                    .hover(move |s| s.bg(rgb(p.accent_bg)).text_color(rgb(p.accent_fg)))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        let data = this.engine.lock().ok().and_then(|e| {
                                            e.current_or_first_wallpaper()
                                                .map(|wp| (wp, e.config.wallpaper_custom.clone()))
                                        });
                                        let Some((wp, custom)) = data else {
                                            this.toast = Some("No wallpaper selected or in library.".into());
                                            cx.notify();
                                            return;
                                        };
                                        this.toast = Some("Starting Screensaver preview...".into());
                                        cx.notify();
                                        let (tx, rx) = crossbeam_channel::bounded(1);
                                        std::thread::Builder::new()
                                            .name("dlw-apply-screensaver".into())
                                            .spawn(move || {
                                                let _ = tx.send(WallpaperEngine::preview_wallpaper_screensaver(&wp, custom));
                                            })
                                            .ok();
                                        cx.spawn(async move |view, cx| {
                                            let res = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    rx.recv().unwrap_or_else(|_| Err(anyhow::anyhow!("Worker cancelled")))
                                                })
                                                .await;
                                            let _ = view.update(cx, |v, cx| {
                                                v.toast = Some(match res {
                                                    Ok(msg) => msg,
                                                    Err(e) => format!("Screensaver error: {e}"),
                                                });
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }))
                                    .child("Screensaver"),
                            ),
                    ),
            );

        // --- TILE 2: DISPLAYS, PLAYLIST & TASKBAR ---
        let mut monitor_pills = div().flex().flex_wrap().items_center().gap_1p5();
        let mut monitor_choices: Vec<(String, MonitorTarget)> = vec![
            ("Primary".into(), MonitorTarget::Primary),
            ("Span All".into(), MonitorTarget::SpanAll),
            ("Duplicate".into(), MonitorTarget::Duplicate),
            ("Independent".into(), MonitorTarget::Independent),
        ];
        for m in &monitors {
            monitor_choices.push((
                format!("Display {}", m.index + 1),
                MonitorTarget::Display(m.index),
            ));
        }

        for (label, target) in monitor_choices {
            let active = mon_target == target;
            monitor_pills = monitor_pills.child(
                div()
                    .id(SharedString::from(format!("mon-{label}")))
                    .px_2p5()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        let engine = Arc::clone(&this.engine);
                        this.toast = Some("Updating display layout...".into());
                        cx.notify();
                        cx.spawn(async move |view, cx| {
                            cx.background_executor()
                                .spawn(async move {
                                    if let Ok(mut eng) = engine.lock() {
                                        eng.set_monitor_target(target);
                                    }
                                })
                                .await;
                            let _ = view.update(cx, |v, cx| {
                                v.toast = Some("Display layout updated".into());
                                cx.notify();
                            });
                        })
                        .detach();
                    }))
                    .child(label),
            );
        }

        let mut interval_group = div()
            .w_full()
            .flex()
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded_lg()
            .bg(rgb(p.elevated))
            .border_1()
            .border_color(rgb(p.border));
        for mins in [5u32, 15, 30, 60] {
            let active = playlist.interval_minutes == mins;
            interval_group = interval_group.child(
                div()
                    .id(SharedString::from(format!("pl-int-{mins}")))
                    .flex_1()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config.playlist.interval_minutes = mins;
                            eng.save();
                        }
                        cx.notify();
                    }))
                    .child(format!("{mins}m")),
            );
        }

        let mut taskbar_group = div()
            .w_full()
            .flex()
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded_lg()
            .bg(rgb(p.elevated))
            .border_1()
            .border_color(rgb(p.border));
        for st in [
            TaskbarStyle::Default,
            TaskbarStyle::Clear,
            TaskbarStyle::Blur,
            TaskbarStyle::Acrylic,
        ] {
            let active = taskbar_style == st;
            taskbar_group = taskbar_group.child(
                div()
                    .id(SharedString::from(format!("tb-{}", st.label())))
                    .flex_1()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.set_taskbar_style(st);
                        }
                        cx.notify();
                    }))
                    .child(st.label()),
            );
        }

        let desktop_tile = div()
            .flex_1()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_3p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(icon("icons/layers.svg", 16.0, p.text_sec))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child("Displays, Playlist & Taskbar"),
                    ),
            )
            // Section 1: Monitor Layout
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_muted))
                            .child("MONITOR LAYOUT"),
                    )
                    .child(monitor_pills),
            )
            // Section 2: Auto Playlist
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text_muted))
                                    .child("AUTO PLAYLIST"),
                            )
                            .child(mini_toggle(
                                "pl-enable",
                                if playlist.enabled { "Enabled" } else { "Off" },
                                playlist.enabled,
                                Box::new(|this, cx| {
                                    if let Ok(mut eng) = this.engine.lock() {
                                        eng.config.playlist.enabled = !eng.config.playlist.enabled;
                                        eng.save();
                                    }
                                    cx.notify();
                                }),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(p.text_sec)).child("Interval"))
                            .child(interval_group),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(p.text_sec)).child("Order"))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_0p5()
                                    .p_0p5()
                                    .rounded_lg()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .child(
                                        div()
                                            .id("pl-shuffle")
                                            .flex_1()
                                            .py_1()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_center()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .bg(if playlist.shuffle {
                                                rgb(p.accent_bg)
                                            } else {
                                                rgb(p.elevated)
                                            })
                                            .text_color(if playlist.shuffle {
                                                rgb(p.accent_fg)
                                            } else {
                                                rgb(p.text_sec)
                                            })
                                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                                if let Ok(mut eng) = this.engine.lock() {
                                                    eng.config.playlist.shuffle =
                                                        !eng.config.playlist.shuffle;
                                                    eng.save();
                                                }
                                                cx.notify();
                                            }))
                                            .child("Shuffle"),
                                    )
                                    .child(
                                        div()
                                            .id("pl-favonly")
                                            .flex_1()
                                            .py_1()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_center()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .bg(if playlist.favorites_only {
                                                rgb(p.accent_bg)
                                            } else {
                                                rgb(p.elevated)
                                            })
                                            .text_color(if playlist.favorites_only {
                                                rgb(p.accent_fg)
                                            } else {
                                                rgb(p.text_sec)
                                            })
                                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                                if let Ok(mut eng) = this.engine.lock() {
                                                    eng.config.playlist.favorites_only =
                                                        !eng.config.playlist.favorites_only;
                                                    eng.save();
                                                }
                                                cx.notify();
                                            }))
                                            .child("Favorites Only"),
                                    ),
                            ),
                    ),
            )
            // Section 3: Windows Taskbar
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text_muted))
                            .child("WINDOWS TASKBAR"),
                    )
                    .child(taskbar_group),
            );

        // --- TILE 3: INTERFACE APPEARANCE ---
        let mut theme_group = div().flex().items_center().gap_1p5();
        for preset in [
            ThemePreset::Obsidian,
            ThemePreset::Zinc,
            ThemePreset::Nord,
            ThemePreset::Light,
        ] {
            let active = ui_c.theme == preset;
            theme_group = theme_group.child(
                div()
                    .id(SharedString::from(format!("theme-{}", preset.label())))
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .border_1()
                    .border_color(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.border)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config.ui_custom.theme = preset;
                            eng.save();
                        }
                        cx.notify();
                    }))
                    .child(preset.label()),
            );
        }

        let accent_swatches: [(&str, u32, u32); 6] = [
            ("Mono", 0, p.text),
            ("Sky", 0x38bdf8, 0x38bdf8),
            ("Emerald", 0x34d399, 0x34d399),
            ("Violet", 0xa78bfa, 0xa78bfa),
            ("Amber", 0xfbbf24, 0xfbbf24),
            ("Rose", 0xfb7185, 0xfb7185),
        ];

        let mut accent_row = div().flex().items_center().gap_2();
        for (name, val, preview) in accent_swatches {
            let active = ui_c.accent_hex == val;
            accent_row = accent_row.child(
                div()
                    .id(SharedString::from(format!("acc-{name}")))
                    .size(px(22.0))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(rgb(preview))
                    .border_2()
                    .border_color(if active {
                        rgb(p.border_active)
                    } else {
                        rgba(0x00000000)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config.ui_custom.accent_hex = val;
                            eng.save();
                        }
                        cx.notify();
                    })),
            );
        }

        let mut density_group = div().flex().items_center().gap_1();
        for d in [CardDensity::Compact, CardDensity::Normal, CardDensity::Large] {
            let active = ui_c.card_density == d;
            density_group = density_group.child(
                div()
                    .id(SharedString::from(format!("dens-{}", d.label())))
                    .px_2p5()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(if active {
                        rgb(p.accent_bg)
                    } else {
                        rgb(p.elevated)
                    })
                    .text_color(if active {
                        rgb(p.accent_fg)
                    } else {
                        rgb(p.text_sec)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config.ui_custom.card_density = d;
                            eng.save();
                        }
                        cx.notify();
                    }))
                    .child(d.label()),
            );
        }

        let appearance_tile = div()
            .flex_1()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(icon("icons/palette.svg", 16.0, p.text_sec))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child("Interface Appearance"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(rgb(p.text_sec)).child("Theme Preset"))
                    .child(theme_group),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(rgb(p.text_sec)).child("Accent Swatch"))
                    .child(accent_row),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .child("Card Density"),
                    )
                    .child(density_group),
            );

        div()
            .w_full()
            .max_w(px(1080.0))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().flex().gap_4().child(media_tile).child(effects_tile))
            .child(div().flex().gap_4().child(desktop_tile).child(appearance_tile))
    }

    fn render_settings_bento(&self, p: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            auto_pause,
            pause_max,
            pause_rdp,
            pause_battery,
            pause_lock,
            pause_rules,
            muted,
            volume,
            mpv_path,
            mpv_ready,
            startup,
            min_tray,
        ) = match self.engine.lock() {
            Ok(eng) => (
                eng.config.auto_pause_fullscreen,
                eng.config.behavior.pause_on_maximized,
                eng.config.behavior.pause_on_rdp,
                eng.config.behavior.pause_on_battery,
                eng.config.behavior.pause_on_lock,
                eng.config.behavior.pause_rules.clone(),
                eng.config.muted,
                eng.config.volume,
                eng.config.mpv_path.clone(),
                eng.mpv_available(),
                eng.config.behavior.startup_with_windows,
                eng.config.behavior.minimize_to_tray,
            ),
            Err(_) => (
                true,
                false,
                true,
                false,
                true,
                vec![],
                true,
                50,
                String::new(),
                false,
                false,
                true,
            ),
        };
        let on_battery_now = windows_desktop::is_on_battery();

        let switch_pill = |id: &'static str,
                           on: bool,
                           handler: Box<dyn Fn(&mut DlwAppView, &mut Context<DlwAppView>)>| {
            div()
                .id(id)
                .w(px(40.0))
                .h(px(22.0))
                .p_0p5()
                .rounded_full()
                .cursor_pointer()
                .bg(if on { rgb(p.accent_bg) } else { rgb(p.hover) })
                .border_1()
                .border_color(if on {
                    rgb(p.accent_bg)
                } else {
                    rgb(p.border_active)
                })
                .flex()
                .items_center()
                .justify_end()
                .when(!on, |el| el.justify_start())
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    handler(this, cx);
                }))
                .child(
                    div()
                        .size(px(16.0))
                        .rounded_full()
                        .bg(if on {
                            rgb(p.accent_fg)
                        } else {
                            rgb(p.text_sec)
                        }),
                )
        };

        let mut rule_chips = div().flex().flex_wrap().items_center().gap_1p5();
        for rule in pause_rules {
            let r_del = rule.clone();
            rule_chips = rule_chips.child(
                div()
                    .id(SharedString::from(format!("rule-{rule}")))
                    .px_2p5()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(rgb(p.elevated))
                    .border_1()
                    .border_color(rgb(p.border))
                    .hover(move |s| s.border_color(rgb(STATUS_ERROR)))
                    .text_xs()
                    .text_color(rgb(p.text_sec))
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config
                                .behavior
                                .pause_rules
                                .retain(|x| !x.eq_ignore_ascii_case(&r_del));
                            eng.save();
                        }
                        cx.notify();
                    }))
                    .child(format!("{rule}  ×")),
            );
        }

        let setting_row = |title: &'static str,
                           desc: &'static str,
                           control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .py_1()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(title),
                        )
                        .child(div().text_xs().text_color(rgb(p.text_muted)).child(desc)),
                )
                .child(control)
        };

        let auto_pause_card = div()
            .flex_1()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb_2()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(icon("icons/shield.svg", 16.0, p.text_sec))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child("Auto-Pause Rules"),
                                    ),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(rgb(p.elevated))
                                    .text_xs()
                                    .text_color(rgb(p.text_muted))
                                    .child(if on_battery_now {
                                        "On Battery"
                                    } else {
                                        "AC Power"
                                    }),
                            ),
                    )
                    .child(setting_row(
                        "Fullscreen Apps & Games",
                        "Pause automatically when a fullscreen window is active",
                        switch_pill(
                            "cfg-autopause",
                            auto_pause,
                            Box::new(|this, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.auto_pause_fullscreen =
                                        !eng.config.auto_pause_fullscreen;
                                    eng.save();
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ))
                    .child(setting_row(
                        "Maximized Windows",
                        "Pause when any foreground window is maximized",
                        switch_pill(
                            "cfg-maxpause",
                            pause_max,
                            Box::new(|this, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.behavior.pause_on_maximized =
                                        !eng.config.behavior.pause_on_maximized;
                                    eng.save();
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ))
                    .child(setting_row(
                        "Remote Desktop (RDP)",
                        "Pause playback during remote sessions",
                        switch_pill(
                            "cfg-rdppause",
                            pause_rdp,
                            Box::new(|this, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.behavior.pause_on_rdp =
                                        !eng.config.behavior.pause_on_rdp;
                                    eng.save();
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ))
                    .child(setting_row(
                        "Battery Power",
                        "Pause live wallpaper when running on laptop battery",
                        switch_pill(
                            "cfg-battery",
                            pause_battery,
                            Box::new(|this, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.behavior.pause_on_battery =
                                        !eng.config.behavior.pause_on_battery;
                                    eng.save();
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ))
                    .child(setting_row(
                        "Windows Lock Screen",
                        "Pause playback while the workstation is locked",
                        switch_pill(
                            "cfg-lockpause",
                            pause_lock,
                            Box::new(|this, cx| {
                                if let Ok(mut eng) = this.engine.lock() {
                                    eng.config.behavior.pause_on_lock =
                                        !eng.config.behavior.pause_on_lock;
                                    eng.save();
                                }
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    )),
            )
            .child(
                div()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text_muted))
                                    .child("PER-APP PAUSE RULES"),
                            )
                            .child(
                                div()
                                    .id("cfg-add-rule")
                                    .px_2p5()
                                    .py_1()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .bg(rgb(p.elevated))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .hover(move |s| {
                                        s.bg(rgb(p.hover)).border_color(rgb(p.border_active))
                                    })
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        this.add_pause_rule_app(cx);
                                    }))
                                    .child("+ Add App"),
                            ),
                    )
                    .child(rule_chips),
            );

        let system_card = div()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(icon("icons/power.svg", 16.0, p.text_sec))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child("System & Startup"),
                    ),
            )
            .child(setting_row(
                "Start with Windows",
                "Launch DLW automatically when you sign in",
                switch_pill(
                    "cfg-startup",
                    startup,
                    Box::new(|this, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            let next = !eng.config.behavior.startup_with_windows;
                            if windows_desktop::set_windows_startup(next).is_ok() {
                                eng.config.behavior.startup_with_windows = next;
                                eng.save();
                            }
                        }
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ))
            .child(setting_row(
                "Minimize to System Tray",
                "Keep wallpaper running in the background on close",
                switch_pill(
                    "cfg-mintray",
                    min_tray,
                    Box::new(|this, cx| {
                        if let Ok(mut eng) = this.engine.lock() {
                            eng.config.behavior.minimize_to_tray =
                                !eng.config.behavior.minimize_to_tray;
                            eng.save();
                        }
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ))
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(p.elevated))
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .child("Ctrl+Alt+P  Pause"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(p.elevated))
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .child("Ctrl+Alt+N  Next"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(p.elevated))
                            .text_xs()
                            .text_color(rgb(p.text_muted))
                            .child("Ctrl+Alt+M  Mute"),
                    ),
            );

        let audio_card = div()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(
                                if muted {
                                    "icons/volume-x.svg"
                                } else {
                                    "icons/volume.svg"
                                },
                                16.0,
                                p.text_sec,
                            ))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child("Audio Output"),
                            ),
                    )
                    .child(switch_pill(
                        "cfg-mute",
                        !muted,
                        Box::new(|this, cx| {
                            if let Ok(mut eng) = this.engine.lock() {
                                let next = !eng.config.muted;
                                eng.set_muted(next);
                            }
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text_sec))
                            .child("Wallpaper Volume"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .p_0p5()
                            .rounded_lg()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .child(
                                div()
                                    .id("cfg-vol-down")
                                    .w(px(24.0))
                                    .h(px(22.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            let next = eng.config.volume.saturating_sub(10);
                                            eng.set_volume(next);
                                        }
                                        cx.notify();
                                    }))
                                    .child("-"),
                            )
                            .child(
                                div()
                                    .w(px(54.0))
                                    .text_center()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text))
                                    .child(if muted {
                                        "Muted".into()
                                    } else {
                                        format!("{volume}%")
                                    }),
                            )
                            .child(
                                div()
                                    .id("cfg-vol-up")
                                    .w(px(24.0))
                                    .h(px(22.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(|this, _ev, _win, cx| {
                                        if let Ok(mut eng) = this.engine.lock() {
                                            let next = (eng.config.volume + 10).min(100);
                                            eng.set_volume(next);
                                        }
                                        cx.notify();
                                    }))
                                    .child("+"),
                            ),
                    ),
            );

        let engine_card = div()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.tile))
            .border_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("icons/film.svg", 16.0, p.text_sec))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child("Playback Engine"),
                            ),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(p.elevated))
                            .text_xs()
                            .text_color(if mpv_path.is_empty() {
                                rgb(STATUS_LIVE)
                            } else if mpv_ready {
                                rgb(STATUS_PAUSED)
                            } else {
                                rgb(STATUS_ERROR)
                            })
                            .child(if mpv_path.is_empty() {
                                "Native GPU Active"
                            } else {
                                "mpv Override"
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text_muted))
                    .truncate()
                    .child(if mpv_path.is_empty() {
                        "Direct3D 11 + Windows Media Foundation (No FFmpeg, No WebView2)".to_string()
                    } else {
                        mpv_path.clone()
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cfg-browse-mpv")
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .bg(rgb(p.elevated))
                            .border_1()
                            .border_color(rgb(p.border))
                            .hover(move |s| {
                                s.bg(rgb(p.hover)).border_color(rgb(p.border_active))
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                this.browse_mpv_binary(cx);
                            }))
                            .child(icon("icons/folder.svg", 13.0, p.text_sec))
                            .child("Override mpv.exe"),
                    )
                    .when(!mpv_path.is_empty(), |el| {
                        el.child(
                            div()
                                .id("cfg-reset-dlw-engine")
                                .px_3()
                                .py_1p5()
                                .rounded_lg()
                                .cursor_pointer()
                                .bg(rgb(p.elevated))
                                .border_1()
                                .border_color(rgb(p.border))
                                .hover(move |s| {
                                    s.bg(rgb(p.hover)).border_color(rgb(p.border_active))
                                })
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text_sec))
                                .on_click(cx.listener(|this, _ev, _win, cx| {
                                    if let Ok(mut eng) = this.engine.lock() {
                                        eng.config.mpv_path.clear();
                                        eng.save();
                                    }
                                    this.toast = Some("Switched back to DLW Engine".into());
                                    cx.notify();
                                }))
                                .child("Use DLW Engine"),
                        )
                    }),
            );

        div()
            .w_full()
            .max_w(px(1080.0))
            .mx_auto()
            .flex()
            .gap_4()
            .child(auto_pause_card)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(system_card)
                    .child(audio_card)
                    .child(engine_card),
            )
    }
}

impl Render for DlwAppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, density) = self.current_palette();
        let body = match self.page {
            ActivePage::Overview => self.render_overview_bento(p, density, cx).into_any_element(),
            ActivePage::Customize => self.render_customize_bento(p, cx).into_any_element(),
            ActivePage::Settings => self.render_settings_bento(p, cx).into_any_element(),
        };

        div()
            .id("dlw-root")
            .size_full()
            .bg(rgb(p.canvas))
            .text_color(rgb(p.text))
            .flex()
            .flex_col()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _win, cx| {
                this.import_paths(paths.paths().to_vec(), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(self.render_sidebar(p, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_page_toolbar(p, cx))
                            .child(
                                div()
                                    .id("bento-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_6()
                                    .child(body),
                            ),
                    ),
            )
            .child(self.render_transport_dock(p, cx))
    }
}
