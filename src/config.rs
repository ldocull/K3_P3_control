//! Persistent application configuration (p3_config.json).

use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const CONFIG_FILE: &str = "p3_config.json";
pub const VERSION: &str = "WR9R V2.3 (Rust)";

#[derive(Serialize, Deserialize, Clone)]
pub struct AppConfig {
    pub video_source: u32,
    pub comm_port: String,
    pub comm_rate: u32,
    pub stay_on_top: bool,
    pub dark_mode: bool,
    #[serde(default = "default_true")]
    pub show_meters: bool,
    #[serde(default)]
    pub cw_decode_enabled: bool,
    pub window_x: f32,
    pub window_y: f32,
    pub window_width: f32,
    pub window_height: f32,
    pub ref_slider: f32,
    pub scale_slider: f32,
    pub band: String,
    pub mode: String,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            video_source: 0,
            comm_port: "COM4".to_string(),
            comm_rate: 38400,
            stay_on_top: false,
            dark_mode: true,
            show_meters: true,
            cw_decode_enabled: false,
            window_x: 100.0,
            window_y: 100.0,
            window_width: 920.0,
            window_height: 780.0,
            ref_slider: -117.0,
            scale_slider: 60.0,
            band: "20 M".to_string(),
            mode: "USB".to_string(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        if Path::new(CONFIG_FILE).exists() {
            if let Ok(data) = fs::read_to_string(CONFIG_FILE) {
                if let Ok(cfg) = serde_json::from_str(&data) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(CONFIG_FILE, json);
        }
    }
}
