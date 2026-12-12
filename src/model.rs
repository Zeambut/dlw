use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WallpaperKind {
    Image,
    #[default]
    #[serde(other)]
    Video,
}

impl WallpaperKind {
    pub fn is_supported_video(path: &Path) -> bool {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        matches!(ext.as_str(), "mp4" | "webm" | "mkv" | "mov" | "avi" | "m4v")
    }

    pub fn is_supported_image(path: &Path) -> bool {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp")
    }

    pub fn detect(path: &Path) -> Option<Self> {
        if Self::is_supported_video(path) {
            Some(Self::Video)
        } else if Self::is_supported_image(path) {
            Some(Self::Image)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ScalingMode {
    #[default]
    Fill,
    Fit,
    Stretch,
}

impl ScalingMode {
    pub fn label(&self) -> &'static str {
        match self {
            ScalingMode::Fill => "Fill",
            ScalingMode::Fit => "Fit",
            ScalingMode::Stretch => "Stretch",
        }
    }

    pub fn css_object_fit(&self) -> &'static str {
        match self {
            ScalingMode::Fill => "cover",
            ScalingMode::Fit => "contain",
            ScalingMode::Stretch => "fill",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperCustomization {
    pub playback_speed: f32,
    pub scaling: ScalingMode,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub blur_px: u8,
    pub hue_deg: i16,
    pub vignette: f32,
    pub parallax: f32,
    pub ken_burns: bool,
    pub audio_reactive: f32,
}

impl Default for WallpaperCustomization {
    fn default() -> Self {
        Self {
            playback_speed: 1.0,
            scaling: ScalingMode::Fill,
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            blur_px: 0,
            hue_deg: 0,
            vignette: 0.0,
            parallax: 0.0,
            ken_burns: false,
            audio_reactive: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePreset {
    #[default]
    Obsidian,
    Zinc,
    Nord,
    Light,
}

impl ThemePreset {
    pub fn label(&self) -> &'static str {
        match self {
            ThemePreset::Obsidian => "Obsidian",
            ThemePreset::Zinc => "Zinc",
            ThemePreset::Nord => "Nord",
            ThemePreset::Light => "Light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CardDensity {
    Compact,
    #[default]
    Normal,
    Large,
}

impl CardDensity {
    pub fn label(&self) -> &'static str {
        match self {
            CardDensity::Compact => "Compact",
            CardDensity::Normal => "Normal",
            CardDensity::Large => "Large",
        }
    }

    pub fn card_width(&self) -> f32 {
        match self {
            CardDensity::Compact => 240.0,
            CardDensity::Normal => 286.0,
            CardDensity::Large => 348.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiCustomization {
    pub theme: ThemePreset,
    pub accent_hex: u32,
    pub card_density: CardDensity,
}

impl Default for UiCustomization {
    fn default() -> Self {
        Self {
            theme: ThemePreset::Obsidian,
            accent_hex: 0,
            card_density: CardDensity::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MonitorTarget {
    #[default]
    Primary,
    SpanAll,
    Duplicate,
    Independent,
    Display(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TaskbarStyle {
    #[default]
    Default,
    Clear,
    Blur,
    Acrylic,
}

impl TaskbarStyle {
    pub fn label(&self) -> &'static str {
        match self {
            TaskbarStyle::Default => "Default",
            TaskbarStyle::Clear => "Clear",
            TaskbarStyle::Blur => "Blur",
            TaskbarStyle::Acrylic => "Acrylic",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistConfig {
    pub enabled: bool,
    pub interval_minutes: u32,
    pub shuffle: bool,
    pub favorites_only: bool,
}

impl Default for PlaylistConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 15,
            shuffle: true,
            favorites_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    pub startup_with_windows: bool,
    pub minimize_to_tray: bool,
    pub pause_on_battery: bool,
    pub pause_on_lock: bool,
    pub pause_on_maximized: bool,
    pub pause_on_rdp: bool,
    pub pause_rules: Vec<String>,
    pub taskbar_style: TaskbarStyle,
    pub monitor_target: MonitorTarget,
    pub per_monitor_wallpapers: HashMap<usize, String>,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            startup_with_windows: false,
            minimize_to_tray: true,
            pause_on_battery: false,
            pause_on_lock: true,
            pause_on_maximized: false,
            pause_on_rdp: true,
            pause_rules: vec!["Premiere.exe".into(), "blender.exe".into()],
            taskbar_style: TaskbarStyle::Default,
            monitor_target: MonitorTarget::Primary,
            per_monitor_wallpapers: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallpaperItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub kind: WallpaperKind,
    pub source: String,
    #[serde(default)]
    pub accent_color: u32,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub auto_pause_fullscreen: bool,
    pub muted: bool,
    pub volume: u8,
    pub mpv_path: String,
    pub fallback_video_to_webview: bool,
    pub active_wallpaper_id: Option<String>,
    pub wallpapers: Vec<WallpaperItem>,
    pub wallpaper_custom: WallpaperCustomization,
    pub ui_custom: UiCustomization,
    pub behavior: BehaviorConfig,
    pub playlist: PlaylistConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            auto_pause_fullscreen: true,
            muted: true,
            volume: 50,
            mpv_path: String::new(),
            fallback_video_to_webview: true,
            active_wallpaper_id: None,
            wallpapers: Vec::new(),
            wallpaper_custom: WallpaperCustomization::default(),
            ui_custom: UiCustomization::default(),
            behavior: BehaviorConfig::default(),
            playlist: PlaylistConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Playing,
    PausedByUser,
    PausedByFullscreen,
    PausedByMaximized,
    PausedByBattery,
    PausedByLock,
    PausedByRdp,
    PausedByAppRule,
}

impl PlaybackState {
    pub fn label(&self) -> &'static str {
        match self {
            PlaybackState::Stopped => "Stopped",
            PlaybackState::Playing => "Playing",
            PlaybackState::PausedByUser => "Paused",
            PlaybackState::PausedByFullscreen => "Auto-Paused (Fullscreen)",
            PlaybackState::PausedByMaximized => "Auto-Paused (Maximized)",
            PlaybackState::PausedByBattery => "Auto-Paused (Battery)",
            PlaybackState::PausedByLock => "Auto-Paused (Locked)",
            PlaybackState::PausedByRdp => "Auto-Paused (RDP)",
            PlaybackState::PausedByAppRule => "Auto-Paused (App Rule)",
        }
    }

    pub fn is_auto_paused(&self) -> bool {
        matches!(
            self,
            PlaybackState::PausedByFullscreen
                | PlaybackState::PausedByMaximized
                | PlaybackState::PausedByBattery
                | PlaybackState::PausedByLock
                | PlaybackState::PausedByRdp
                | PlaybackState::PausedByAppRule
        )
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTelemetry {
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub active_wallpaper: Option<WallpaperItem>,
    pub state: PlaybackState,
    pub last_error: Option<String>,
    pub mpv_available: bool,
    pub active_displays: usize,
}
