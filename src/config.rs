//! Persistent application configuration (p3_config.json).

use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const CONFIG_FILE: &str = "p3_config.json";
/// Shown in the title bar. APP_VERSION comes from the git release tag (see build.rs).
pub const VERSION: &str = concat!("WR9R ", env!("APP_VERSION"), " (Rust)");

#[derive(Serialize, Deserialize, Clone)]
pub struct AppConfig {
    pub video_source: u32,
    pub comm_port: String,
    pub comm_rate: u32,
    pub stay_on_top: bool,
    pub dark_mode: bool,
    #[serde(default = "default_true")]
    pub show_meters: bool,
    // A P3 panadapter (video capture) is fitted. Without one the video area shows a
    // K3-style LCD display instead, and the P3-only controls are hidden.
    #[serde(default = "default_true")]
    pub p3_present: bool,
    // With a P3: what the bottom deck shows. Unset in older configs, where the
    // show_meters checkbox decides (see deck_view).
    #[serde(default)]
    pub p3_deck: Option<DeckView>,
    // Last mic input / speaker count sent to the K3 from this app (None: never sent). The
    // K3 cannot report these over CAT, so this is not necessarily what the radio is set to.
    #[serde(default)]
    pub mic_line_in: Option<bool>,
    #[serde(default)]
    pub two_speakers: Option<bool>,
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
    // Optional Hamlib-compatible (rigctld) network server for WSJT-X, loggers, etc.
    #[serde(default)]
    pub hamlib_enabled: bool,
    #[serde(default = "default_hamlib_port")]
    pub hamlib_port: u16,
    #[serde(default)]
    pub hamlib_allow_lan: bool,
    // Optional link to N3FJP's TCP API (N3FJP is the server; this app connects to it).
    #[serde(default)]
    pub n3fjp_enabled: bool,
    #[serde(default = "default_n3fjp_host")]
    pub n3fjp_host: String,
    #[serde(default = "default_n3fjp_port")]
    pub n3fjp_port: u16,
    // DX spot flags on the panadapter (spots come over the N3FJP link).
    #[serde(default = "default_true")]
    pub spots_show: bool,
    #[serde(default = "default_spot_age_min")]
    pub spots_max_age_min: u32,
}

fn default_true() -> bool {
    true
}

fn default_hamlib_port() -> u16 {
    4532
}

fn default_n3fjp_host() -> String {
    "127.0.0.1".to_string()
}

fn default_n3fjp_port() -> u16 {
    1100
}

fn default_spot_age_min() -> u32 {
    15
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
            p3_present: true,
            p3_deck: None,
            mic_line_in: None,
            two_speakers: None,
            cw_decode_enabled: false,
            window_x: 100.0,
            window_y: 100.0,
            window_width: 920.0,
            window_height: 780.0,
            ref_slider: -117.0,
            scale_slider: 60.0,
            band: "20 M".to_string(),
            mode: "USB".to_string(),
            hamlib_enabled: false,
            hamlib_port: default_hamlib_port(),
            hamlib_allow_lan: false,
            n3fjp_enabled: false,
            n3fjp_host: default_n3fjp_host(),
            n3fjp_port: default_n3fjp_port(),
            spots_show: true,
            spots_max_age_min: default_spot_age_min(),
        }
    }
}

/// What the bottom deck shows when a P3 is fitted.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeckView {
    None,
    Meters,
    Lcd,
}

impl DeckView {
    pub fn label(self) -> &'static str {
        match self {
            DeckView::None => "None",
            DeckView::Meters => "K3 Meters",
            DeckView::Lcd => "K3 LCD",
        }
    }
}

impl AppConfig {
    /// The bottom-deck choice (P3 fitted), falling back to the older meters checkbox.
    pub fn deck_view(&self) -> DeckView {
        self.p3_deck.unwrap_or(if self.show_meters {
            DeckView::Meters
        } else {
            DeckView::None
        })
    }

    /// The K3 LCD is on screen: in place of the P3, or in the deck beside it.
    pub fn lcd_shown(&self) -> bool {
        !self.p3_present || self.deck_view() == DeckView::Lcd
    }

    /// Rig meter readings (BG; / SW;) are needed: by the meters or by the LCD bargraph.
    pub fn meters_polled(&self) -> bool {
        if self.p3_present {
            self.deck_view() != DeckView::None
        } else {
            true
        }
    }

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
