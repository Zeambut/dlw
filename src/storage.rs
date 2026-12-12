use crate::model::{AppConfig, WallpaperKind};
use crate::thumbnail;
use directories::ProjectDirs;
use std::fs;
use std::path::{Path, PathBuf};

pub fn app_data_dir() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("com", "dlw", "DLW") {
        let dir = proj.config_dir().to_path_buf();
        let _ = fs::create_dir_all(&dir);
        dir
    } else {
        let dir = PathBuf::from(".dlw_data");
        let _ = fs::create_dir_all(&dir);
        dir
    }
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn load_config() -> AppConfig {
    let path = config_path();
    let mut cfg = if let Ok(data) = fs::read_to_string(&path) {
        serde_json::from_str::<AppConfig>(&data).unwrap_or_default()
    } else {
        AppConfig::default()
    };

    // Keep only local video files (strip any legacy web/youtube/preset entries)
    let before = cfg.wallpapers.len();
    cfg.wallpapers.retain(|w| {
        !w.id.starts_with("preset-")
            && !w.source.starts_with("http://")
            && !w.source.starts_with("https://")
            && WallpaperKind::is_supported_video(Path::new(&w.source))
    });

    let valid_ids: std::collections::HashSet<&str> =
        cfg.wallpapers.iter().map(|w| w.id.as_str()).collect();
    if let Some(aid) = &cfg.active_wallpaper_id {
        if !valid_ids.contains(aid.as_str()) {
            cfg.active_wallpaper_id = None;
        }
    }
    cfg.behavior
        .per_monitor_wallpapers
        .retain(|_, id| valid_ids.contains(id.as_str()));

    if cfg.wallpapers.len() != before {
        let _ = save_config(&cfg);
    }

    for item in &cfg.wallpapers {
        thumbnail::ensure_thumbnail_async(item.clone());
    }

    cfg
}

pub fn save_config(cfg: &AppConfig) -> anyhow::Result<()> {
    let path = config_path();
    let json = serde_json::to_string_pretty(cfg)?;
    fs::write(path, json)?;
    Ok(())
}
