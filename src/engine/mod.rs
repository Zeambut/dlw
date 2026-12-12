pub mod d3d_shader;
pub mod dlw_engine;
pub mod image_backend;
pub mod mpv_backend;
pub mod sw_fallback;

use crate::engine::dlw_engine::DlwEngine;
use crate::engine::image_backend::ImageBackend;
use crate::engine::mpv_backend::{resolve_mpv_binary, MpvBackend};
use crate::engine::sw_fallback::SwFallbackEngine;
use crate::model::{
    AppConfig, EngineSnapshot, MonitorTarget, PlaybackState, TaskbarStyle, WallpaperCustomization,
    WallpaperItem,
};
use crate::storage;
use crate::telemetry::TelemetryHandle;
use crate::thumbnail;
use crate::windows_desktop;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

enum ActiveBackend {
    Dlw(DlwEngine),
    Image(ImageBackend),
    SwFallback(SwFallbackEngine),
    Mpv(MpvBackend),
}

impl ActiveBackend {
    fn set_paused(&self, paused: bool) {
        match self {
            ActiveBackend::Dlw(b) => b.set_paused(paused),
            ActiveBackend::Image(b) => b.set_paused(paused),
            ActiveBackend::SwFallback(b) => b.set_paused(paused),
            ActiveBackend::Mpv(b) => b.set_paused(paused),
        }
    }

    fn set_muted(&self, muted: bool) {
        match self {
            ActiveBackend::Dlw(b) => b.set_muted(muted),
            ActiveBackend::Image(_) => {}
            ActiveBackend::SwFallback(_) => {}
            ActiveBackend::Mpv(b) => b.set_muted(muted),
        }
    }

    fn set_volume(&self, volume: u8) {
        match self {
            ActiveBackend::Dlw(b) => b.set_volume(volume),
            ActiveBackend::Image(_) => {}
            ActiveBackend::SwFallback(_) => {}
            ActiveBackend::Mpv(b) => b.set_volume(volume),
        }
    }

    fn update_customization(&self, custom: WallpaperCustomization) {
        match self {
            ActiveBackend::Dlw(b) => b.update_customization(custom),
            ActiveBackend::Image(b) => b.update_customization(custom),
            ActiveBackend::SwFallback(b) => b.update_customization(custom),
            ActiveBackend::Mpv(b) => b.update_customization(custom),
        }
    }

    fn stop(&mut self) {
        match self {
            ActiveBackend::Dlw(b) => b.stop(),
            ActiveBackend::Image(b) => b.stop(),
            ActiveBackend::SwFallback(b) => b.stop(),
            ActiveBackend::Mpv(b) => b.stop(),
        }
    }
}

pub struct WallpaperEngine {
    pub config: AppConfig,
    pub telemetry: Arc<TelemetryHandle>,
    pub selected_display: usize,
    active_backends: Vec<(usize, WallpaperItem, ActiveBackend)>,
    state: PlaybackState,
    last_error: Option<String>,
    last_playlist_switch: Instant,
    auto_pause_ticks: u8,
}

impl WallpaperEngine {
    pub fn new(config: AppConfig) -> Self {
        let telemetry = Arc::new(TelemetryHandle::spawn(true));

        if config.behavior.taskbar_style != TaskbarStyle::Default {
            windows_desktop::apply_taskbar_style(config.behavior.taskbar_style);
        }

        Self {
            config,
            telemetry,
            selected_display: 0,
            active_backends: Vec::new(),
            state: PlaybackState::Stopped,
            last_error: None,
            last_playlist_switch: Instant::now(),
            auto_pause_ticks: 0,
        }
    }

    pub fn mpv_available(&self) -> bool {
        resolve_mpv_binary(&self.config.mpv_path).is_some()
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let active_wp = self
            .active_backends
            .iter()
            .find(|(slot, _, _)| *slot == self.selected_display)
            .or_else(|| self.active_backends.first())
            .map(|(_, wp, _)| wp.clone());

        EngineSnapshot {
            active_wallpaper: active_wp,
            state: self.state,
            last_error: self.last_error.clone(),
            mpv_available: self.mpv_available(),
            active_displays: self.active_backends.len(),
        }
    }

    pub fn save(&self) {
        if let Err(e) = storage::save_config(&self.config) {
            log::error!("Failed to save config: {e}");
        }
    }

    fn spawn_backend_for(
        &self,
        item: &WallpaperItem,
        target: MonitorTarget,
    ) -> anyhow::Result<ActiveBackend> {
        let custom = self.config.wallpaper_custom.clone();

        // Primary: Built-in DLW Engine (Zero-Copy GPU video engine, anti-FFmpeg, anti-WebView2, 1 standalone exe)
        // Optional override: if user explicitly configured a custom mpv.exe path in Settings, use mpv.
        if !self.config.mpv_path.trim().is_empty() {
            if let Some(mpv_bin) = resolve_mpv_binary(&self.config.mpv_path) {
                return MpvBackend::start(
                    mpv_bin,
                    item.source.clone(),
                    self.config.muted,
                    self.config.volume,
                    custom,
                    target,
                )
                .map(ActiveBackend::Mpv);
            }
        }

        if item.kind == crate::model::WallpaperKind::Image
            || crate::model::WallpaperKind::is_supported_image(std::path::Path::new(&item.source))
        {
            return ImageBackend::start(item.source.clone(), custom, target)
                .map(ActiveBackend::Image);
        }

        match DlwEngine::start(
            item.source.clone(),
            self.config.muted,
            self.config.volume,
            custom.clone(),
            target,
        ) {
            Ok(b) => Ok(ActiveBackend::Dlw(b)),
            Err(dlw_err) => {
                log::warn!("DLW Engine GPU path failed ({dlw_err}); trying anti-FFmpeg software fallback (openh264)...");
                match SwFallbackEngine::start(item.source.clone(), custom.clone(), target) {
                    Ok(sw) => Ok(ActiveBackend::SwFallback(sw)),
                    Err(sw_err) => {
                        if let Some(mpv_bin) = resolve_mpv_binary(&self.config.mpv_path) {
                            log::warn!("DLW software fallback failed ({sw_err}); falling back to mpv.");
                            MpvBackend::start(
                                mpv_bin,
                                item.source.clone(),
                                self.config.muted,
                                self.config.volume,
                                custom,
                                target,
                            )
                            .map(ActiveBackend::Mpv)
                        } else {
                            Err(dlw_err)
                        }
                    }
                }
            }
        }
    }

    pub fn apply_wallpaper(&mut self, item: WallpaperItem) {
        self.last_error = None;
        let mode = self.config.behavior.monitor_target;

        match mode {
            MonitorTarget::Duplicate => {
                self.stop();
                let monitors = windows_desktop::enumerate_monitors();
                let mut started = 0usize;
                for m in monitors {
                    match self.spawn_backend_for(&item, MonitorTarget::Display(m.index)) {
                        Ok(b) => {
                            self.active_backends.push((m.index, item.clone(), b));
                            started += 1;
                        }
                        Err(e) => {
                            self.last_error = Some(e.to_string());
                        }
                    }
                }
                if started > 0 {
                    self.config.active_wallpaper_id = Some(item.id.clone());
                    self.state = PlaybackState::Playing;
                    self.last_playlist_switch = Instant::now();
                    self.save();
                } else {
                    self.state = PlaybackState::Stopped;
                }
            }
            MonitorTarget::Independent => {
                let slot = self.selected_display;
                if let Some(pos) = self.active_backends.iter().position(|(s, _, _)| *s == slot) {
                    let (_, _, mut old) = self.active_backends.remove(pos);
                    old.stop();
                }
                match self.spawn_backend_for(&item, MonitorTarget::Display(slot)) {
                    Ok(b) => {
                        self.active_backends.push((slot, item.clone(), b));
                        self.config
                            .behavior
                            .per_monitor_wallpapers
                            .insert(slot, item.id.clone());
                        self.config.active_wallpaper_id = Some(item.id.clone());
                        self.state = PlaybackState::Playing;
                        self.last_playlist_switch = Instant::now();
                        self.save();
                    }
                    Err(e) => {
                        self.last_error = Some(e.to_string());
                        if self.active_backends.is_empty() {
                            self.state = PlaybackState::Stopped;
                        }
                    }
                }
            }
            single_target => {
                self.stop();
                match self.spawn_backend_for(&item, single_target) {
                    Ok(b) => {
                        self.active_backends.push((0, item.clone(), b));
                        self.config.active_wallpaper_id = Some(item.id.clone());
                        self.state = PlaybackState::Playing;
                        self.last_playlist_switch = Instant::now();
                        self.save();
                    }
                    Err(e) => {
                        log::error!("Failed to start video wallpaper: {e}");
                        self.last_error = Some(e.to_string());
                        self.state = PlaybackState::Stopped;
                    }
                }
            }
        }
    }

    pub fn restore_saved_wallpapers(&mut self) {
        if self.config.behavior.monitor_target == MonitorTarget::Independent
            && !self.config.behavior.per_monitor_wallpapers.is_empty()
        {
            let map = self.config.behavior.per_monitor_wallpapers.clone();
            for (slot, wp_id) in map {
                if let Some(item) = self
                    .config
                    .wallpapers
                    .iter()
                    .find(|w| w.id == wp_id)
                    .cloned()
                {
                    self.selected_display = slot;
                    self.apply_wallpaper(item);
                }
            }
            self.selected_display = 0;
        } else if let Some(active_id) = self.config.active_wallpaper_id.clone() {
            if let Some(item) = self
                .config
                .wallpapers
                .iter()
                .find(|w| w.id == active_id)
                .cloned()
            {
                self.apply_wallpaper(item);
            }
        }
    }

    pub fn stop(&mut self) {
        for (_, _, mut backend) in self.active_backends.drain(..) {
            backend.stop();
        }
        self.state = PlaybackState::Stopped;
        self.config.active_wallpaper_id = None;
        self.save();
    }

    pub fn next_wallpaper(&mut self) -> Option<String> {
        let pool: Vec<WallpaperItem> = if self.config.playlist.favorites_only {
            let favs: Vec<_> = self
                .config
                .wallpapers
                .iter()
                .filter(|w| w.favorite)
                .cloned()
                .collect();
            if favs.is_empty() {
                self.config.wallpapers.clone()
            } else {
                favs
            }
        } else {
            self.config.wallpapers.clone()
        };

        if pool.is_empty() {
            return None;
        }

        let current_id = self
            .active_backends
            .first()
            .map(|(_, w, _)| w.id.as_str());
        let chosen = if pool.len() == 1 {
            pool[0].clone()
        } else if self.config.playlist.shuffle {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as usize)
                .unwrap_or(0);
            let candidates: Vec<_> = pool
                .into_iter()
                .filter(|w| Some(w.id.as_str()) != current_id)
                .collect();
            candidates[nanos % candidates.len()].clone()
        } else {
            let idx = current_id
                .and_then(|cid| pool.iter().position(|w| w.id == cid))
                .map(|i| (i + 1) % pool.len())
                .unwrap_or(0);
            pool[idx].clone()
        };

        let title = chosen.title.clone();
        self.apply_wallpaper(chosen);
        Some(title)
    }

    pub fn toggle_user_pause(&mut self) {
        if self.active_backends.is_empty() {
            return;
        }
        match self.state {
            PlaybackState::Playing => {
                for (_, _, b) in &self.active_backends {
                    b.set_paused(true);
                }
                self.state = PlaybackState::PausedByUser;
            }
            PlaybackState::Stopped => {}
            _ => {
                for (_, _, b) in &self.active_backends {
                    b.set_paused(false);
                }
                self.state = PlaybackState::Playing;
            }
        }
    }

    pub fn handle_system_tick(
        &mut self,
        is_fullscreen: bool,
        is_maximized: bool,
        on_battery: bool,
        is_locked: bool,
        is_rdp: bool,
        app_rule_hit: bool,
    ) {
        if self.active_backends.is_empty() || self.state == PlaybackState::PausedByUser {
            return;
        }

        let desired_auto_pause = if self.config.behavior.pause_on_lock && is_locked {
            Some(PlaybackState::PausedByLock)
        } else if self.config.behavior.pause_on_rdp && is_rdp {
            Some(PlaybackState::PausedByRdp)
        } else if app_rule_hit {
            Some(PlaybackState::PausedByAppRule)
        } else if self.config.behavior.pause_on_battery && on_battery {
            Some(PlaybackState::PausedByBattery)
        } else if self.config.auto_pause_fullscreen && is_fullscreen {
            Some(PlaybackState::PausedByFullscreen)
        } else if self.config.behavior.pause_on_maximized && is_maximized {
            Some(PlaybackState::PausedByMaximized)
        } else {
            None
        };

        if let Some(target_state) = desired_auto_pause {
            // Debounce auto-pause by 2 ticks (~1.5s) so brief Alt-Tab / window transitions
            // never thrash Pause/Play on the GPU video decoder.
            self.auto_pause_ticks = self.auto_pause_ticks.saturating_add(1);
            if self.auto_pause_ticks >= 2 && self.state != target_state {
                for (_, _, b) in &self.active_backends {
                    b.set_paused(true);
                }
                self.state = target_state;
            }
            return;
        } else {
            self.auto_pause_ticks = 0;
            if self.state.is_auto_paused() {
                for (_, _, b) in &self.active_backends {
                    b.set_paused(false);
                }
                self.state = PlaybackState::Playing;
            }
        }

        if self.config.playlist.enabled && self.state == PlaybackState::Playing {
            let mins = self.config.playlist.interval_minutes.max(1) as u64;
            if self.last_playlist_switch.elapsed() >= Duration::from_secs(mins * 60) {
                self.next_wallpaper();
            }
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.config.muted = muted;
        for (_, _, b) in &self.active_backends {
            b.set_muted(muted);
        }
        self.save();
    }

    pub fn set_volume(&mut self, volume: u8) {
        let clamped = volume.min(100);
        self.config.volume = clamped;
        for (_, _, b) in &self.active_backends {
            b.set_volume(clamped);
        }
        self.save();
    }

    pub fn update_wallpaper_customization(&mut self, f: impl FnOnce(&mut WallpaperCustomization)) {
        f(&mut self.config.wallpaper_custom);
        let c = self.config.wallpaper_custom.clone();
        for (_, _, b) in &self.active_backends {
            b.update_customization(c.clone());
        }
        self.save();
    }

    pub fn reset_wallpaper_customization(&mut self) {
        self.config.wallpaper_custom = WallpaperCustomization::default();
        let c = self.config.wallpaper_custom.clone();
        for (_, _, b) in &self.active_backends {
            b.update_customization(c.clone());
        }
        self.save();
    }

    pub fn set_taskbar_style(&mut self, style: TaskbarStyle) {
        self.config.behavior.taskbar_style = style;
        windows_desktop::apply_taskbar_style(style);
        self.save();
    }

    pub fn set_monitor_target(&mut self, target: MonitorTarget) {
        self.config.behavior.monitor_target = target;
        self.save();
        if let Some((_, active, _)) = self.active_backends.first() {
            let item = active.clone();
            self.apply_wallpaper(item);
        }
    }

    pub fn update_metadata(
        &mut self,
        id: &str,
        title: Option<String>,
        author: Option<String>,
        thumbnail: Option<Option<String>>,
    ) {
        if let Some(w) = self.config.wallpapers.iter_mut().find(|w| w.id == id) {
            if let Some(t) = title {
                if !t.trim().is_empty() {
                    w.title = t.trim().to_string();
                }
            }
            if let Some(a) = author {
                w.author = a.trim().to_string();
            }
            if let Some(th) = thumbnail {
                w.thumbnail = th;
            }
            self.save();
        }
    }

    pub fn toggle_favorite(&mut self, id: &str) {
        if let Some(w) = self.config.wallpapers.iter_mut().find(|w| w.id == id) {
            w.favorite = !w.favorite;
            self.save();
        }
    }

    pub fn add_wallpaper(&mut self, item: WallpaperItem) {
        thumbnail::ensure_thumbnail_async(item.clone());
        self.config.wallpapers.push(item);
        self.save();
    }

    pub fn remove_wallpaper(&mut self, id: &str) {
        self.active_backends.retain_mut(|(_, wp, _)| wp.id != id);
        if self.active_backends.is_empty() {
            self.state = PlaybackState::Stopped;
            self.config.active_wallpaper_id = None;
        }
        self.config.wallpapers.retain(|w| w.id != id);
        self.save();
    }

    pub fn current_or_first_wallpaper(&self) -> Option<WallpaperItem> {
        self.active_backends
            .iter()
            .find(|(slot, _, _)| *slot == self.selected_display)
            .or_else(|| self.active_backends.first())
            .map(|(_, wp, _)| wp.clone())
            .or_else(|| self.config.wallpapers.first().cloned())
    }

    pub fn apply_wallpaper_to_lock_screen(wp: &WallpaperItem) -> anyhow::Result<String> {
        let still = thumbnail::export_still_frame_png(wp)?;
        windows_desktop::set_windows_lock_screen(&still)?;
        Ok(format!("Applied '{}' to Windows Lock Screen", wp.title))
    }

    pub fn apply_wallpaper_to_static_desktop(wp: &WallpaperItem) -> anyhow::Result<String> {
        let still = thumbnail::export_still_frame_png(wp)?;
        windows_desktop::set_windows_static_wallpaper(&still)?;
        Ok(format!(
            "Applied '{}' as native Windows Desktop wallpaper",
            wp.title
        ))
    }

    pub fn preview_wallpaper_screensaver(
        wp: &WallpaperItem,
        custom: WallpaperCustomization,
    ) -> anyhow::Result<String> {
        let media_path = if crate::model::WallpaperKind::is_supported_image(std::path::Path::new(
            &wp.source,
        )) {
            wp.source.clone()
        } else {
            thumbnail::export_still_frame_png(wp)?
                .to_string_lossy()
                .to_string()
        };
        image_backend::spawn_screensaver_preview(media_path, custom)?;
        Ok(format!(
            "Screensaver preview started for '{}' (move mouse or press any key to exit)",
            wp.title
        ))
    }
}
