//! 桌面端外观偏好。文件很小，只保存当前用户的选择；读写失败时回退到跟随系统。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" | "跟随系统" | "系统" => Some(Self::System),
            "light" | "浅色" | "明亮" => Some(Self::Light),
            "dark" | "深色" | "暗色" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn preference(self) -> eframe::egui::ThemePreference {
        match self {
            Self::System => eframe::egui::ThemePreference::System,
            Self::Light => eframe::egui::ThemePreference::Light,
            Self::Dark => eframe::egui::ThemePreference::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    theme: ThemeMode,
}

pub fn load() -> ThemeMode {
    load_settings().theme
}

pub fn save_theme(mode: ThemeMode) -> Result<(), String> {
    let mut settings = load_settings();
    settings.theme = mode;
    let path = config_path().ok_or_else(|| "无法确定当前用户的配置目录".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建配置目录 {} 失败：{e}", parent.display()))?;
    }
    let data =
        serde_json::to_vec_pretty(&settings).map_err(|e| format!("序列化外观设置失败：{e}"))?;
    std::fs::write(&path, data).map_err(|e| format!("写入 {} 失败：{e}", path.display()))
}

fn load_settings() -> Settings {
    let Some(path) = config_path() else {
        return Settings::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

#[cfg(windows)]
fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))?;
    Some(base.join("JianYue").join("settings.json"))
}

#[cfg(not(windows))]
fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("jian-yue").join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_uses_lowercase_json_names() {
        let dark = Settings {
            theme: ThemeMode::Dark,
        };
        assert_eq!(serde_json::to_string(&dark).unwrap(), r#"{"theme":"dark"}"#);
        assert_eq!(
            serde_json::from_str::<Settings>(r#"{"theme":"light"}"#)
                .unwrap()
                .theme,
            ThemeMode::Light
        );
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap().theme,
            ThemeMode::System
        );
    }

    #[test]
    fn theme_mode_accepts_cli_spelling() {
        assert_eq!(ThemeMode::parse("SYSTEM"), Some(ThemeMode::System));
        assert_eq!(ThemeMode::parse("dark"), Some(ThemeMode::Dark));
        assert_eq!(ThemeMode::parse("浅色"), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse("unknown"), None);
    }
}
