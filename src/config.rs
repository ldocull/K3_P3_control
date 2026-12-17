//! Persistent application configuration (p3_config.json).

use serde::{Deserialize, Serialize};
use std::fs;

pub const CONFIG_FILE: &str = "p3_config.json";
/// Shown in the title bar. APP_VERSION comes from the git release tag (see build.rs).
pub const VERSION: &str = env!("APP_VERSION");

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
    // With no panadapter: what fills the window (None polls no meters at all). Unset in
    // older configs, where the LCD shows, with the meters if show_meters is on.
    #[serde(default)]
    pub bare_deck: Option<DeckView>,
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
    // How this app reaches the radio: its COM port, or a Hamlib rigctld server that has it
    #[serde(default)]
    pub cat_link: CatLink,
    #[serde(default = "default_rigctld_host")]
    pub rigctld_host: String,
    #[serde(default = "default_hamlib_port")]
    pub rigctld_port: u16,
    // Xiegu GPA100 amplifier over Bluetooth: follows VFO A's band while amp_enabled (the
    // AMP button), and keys with the radio over Bluetooth if amp_ptt_ble
    #[serde(default)]
    pub amp_enabled: bool,
    #[serde(default)]
    pub amp_address: Option<String>,
    #[serde(default)]
    pub amp_ptt_ble: bool,
    // Optional link to N3FJP's TCP API (N3FJP is the server; this app connects to it).
    #[serde(default)]
    pub n3fjp_enabled: bool,
    #[serde(default = "default_n3fjp_host")]
    pub n3fjp_host: String,
    #[serde(default = "default_n3fjp_port")]
    pub n3fjp_port: u16,
    // DX spot flags on the panadapter. `spots_show` is the N3FJP feed (its spots come
    // over the N3FJP link); the cluster and POTA feeds have their own switches below.
    #[serde(default = "default_true")]
    pub spots_show: bool,
    #[serde(default = "default_spot_age_min")]
    pub spots_max_age_min: u32,
    // DX cluster node (DXSpider / AR-Cluster / CC Cluster) over telnet.
    #[serde(default)]
    pub cluster_enabled: bool,
    #[serde(default)]
    pub cluster_host: String,
    #[serde(default = "default_cluster_port")]
    pub cluster_port: u16,
    #[serde(default)]
    pub cluster_call: String,
    // Only for nodes that ask for one. Kept in p3_config.json as plain text.
    #[serde(default)]
    pub cluster_password: String,
    // Sent after login, one per line.
    #[serde(default = "default_cluster_cmds")]
    pub cluster_login_cmds: String,
    // POTA activator spots from api.pota.app.
    #[serde(default)]
    pub pota_enabled: bool,
    #[serde(default = "default_pota_poll")]
    pub pota_poll_secs: u32,
    // Spot filters (applied to the flags on the panadapter).
    // Bands to hide (band ids, see comms::band_list).
    #[serde(default)]
    pub spot_hidden_bands: Vec<u8>,
    // Continents of the spotted station to hide ("NA", "EU", ...).
    #[serde(default)]
    pub spot_hidden_continents: Vec<String>,
    // Which feeds the continent filter applies to (N3FJP, cluster, POTA).
    #[serde(default = "default_cont_filter_feeds")]
    pub spot_continent_filter_feeds: [bool; 3],
    #[serde(default)]
    pub spot_hide_skimmers: bool,
    // Clicking a digital-mode spot (FT8, RTTY, ...) puts the K3 in USB, for an external
    // modem / sound card, instead of the K3's DATA mode.
    #[serde(default = "default_true")]
    pub spot_digital_usb: bool,
    // Lightning alert (NOAA GOES GLM flashes near the station).
    #[serde(default)]
    pub lightning_enabled: bool,
    // 4- or 6-character Maidenhead grid square of the station, e.g. "EM69wx".
    #[serde(default)]
    pub lightning_grid: String,
    #[serde(default = "default_lightning_radius")]
    pub lightning_radius_mi: f32,
    // While lightning keeps coming, warn again after this many minutes.
    #[serde(default = "default_lightning_repeat")]
    pub lightning_repeat_min: u32,
    // Sound "QRN" in Morse with the warning.
    #[serde(default = "default_true")]
    pub lightning_sound: bool,
    // CW messages sent with the K3's keyer (KY): F1-F10, and the station call for {MYCALL}.
    #[serde(default)]
    pub cw_my_call: String,
    #[serde(default = "crate::cw::default_macros")]
    pub cw_macros: Vec<crate::cw::CwMacro>,
    // F-keys pressed in N3FJP's window send these messages too.
    #[serde(default = "default_true")]
    pub cw_n3fjp_fkeys: bool,
    // Contest serial number sent for {NR}: the number for the current QSO. Follows N3FJP's
    // own when it reports one, else goes up by one per QSO logged in N3FJP.
    #[serde(default = "default_serial")]
    pub cw_serial: u32,
    // Pad {NR} to this many digits (0 = as is), and send cut numbers (T = 0, N = 9).
    #[serde(default = "default_serial_digits")]
    pub cw_serial_digits: u8,
    #[serde(default)]
    pub cw_serial_cut: bool,
    // Enter (with no text box focused) logs the QSO in N3FJP, in any mode.
    #[serde(default, alias = "cw_enter_logs")]
    pub enter_logs: bool,
    // The log line under the panadapter / meters: N3FJP's entry boxes, while linked.
    #[serde(default = "default_true")]
    pub log_line_shown: bool,
    // The N3FJP boxes the log line's three EXCH columns fill (they depend on the contest).
    #[serde(default = "default_exch_boxes")]
    pub log_exch_boxes: [String; 3],
    // PstRotatorAz (UDP control port) for the compass: antenna and target headings.
    #[serde(default)]
    pub rotator_enabled: bool,
    #[serde(default = "default_rotator_host")]
    pub rotator_host: String,
    #[serde(default = "default_rotator_port")]
    pub rotator_port: u16,
    // Rotator AUTO (turn to each new bearing N3FJP looks up) or MAN (only on GO).
    #[serde(default)]
    pub rotator_auto: bool,
    // Bands (K3 band codes) with a rotatable antenna: on any other the compass is hidden
    // and nothing turns.
    #[serde(default = "default_rotator_bands")]
    pub rotator_bands: Vec<u8>,
    // Which Elecraft radio is on the COM port: the KX3 takes the same CAT commands as the
    // K3 but has different switch codes, menus and meter readings.
    #[serde(default)]
    pub radio: Radio,
    // The other make's connection and panadapter, kept while this one is in use
    #[serde(default)]
    pub other_make: Option<MakeSetup>,
    // Frames of the FT-710's scope averaged into each waterfall line
    #[serde(default = "default_scope_avg")]
    pub scope_avg: u32,
    // The radio also covers 2 m (a KX3-2M or K144XV module, or a transverter)
    #[serde(default)]
    pub has_2m: bool,
    // I/Q panadapter (no P3): spectrum and waterfall from the radio's I/Q output through a
    // stereo sound-card input. Used only when p3_present is off.
    #[serde(default)]
    pub iq_pan: bool,
    // Sound-card input name ("" = the default input)
    #[serde(default)]
    pub iq_device: String,
    // Sample rate, Hz (0 = the device's own rate)
    #[serde(default)]
    pub iq_rate: u32,
    #[serde(default)]
    pub iq_swap: bool,
    // Automatic image rejection (per frequency)
    #[serde(default = "default_true")]
    pub iq_auto: bool,
    // The learned image correction: (sample rate, curve coefficients); see iq::ImageCoef
    #[serde(default)]
    pub iq_image: Option<(u32, Vec<[f32; 2]>)>,
    // Q gain relative to I, and phase trim in degrees (image balance)
    #[serde(default = "default_one")]
    pub iq_gain: f32,
    #[serde(default)]
    pub iq_phase_deg: f32,
    // Where the I/Q zero sits relative to VFO A, Hz: per mode ("CW", "USB", ...), since the
    // radio may move its oscillator by the CW pitch or the SSB passband. iq_offset_hz is the
    // value for modes not yet set.
    #[serde(default)]
    pub iq_offset_hz: i32,
    #[serde(default)]
    pub iq_offsets: std::collections::BTreeMap<String, i32>,
    // Display: top level (dBFS) and range (dB), and half the span (Hz)
    #[serde(default = "default_iq_ref")]
    pub iq_ref_db: f32,
    #[serde(default = "default_iq_range")]
    pub iq_range_db: f32,
    #[serde(default = "default_iq_span")]
    pub iq_span_hz: i64,
    // Share of the I/Q display's height given to the spectrum (the waterfall gets the
    // rest); set by dragging the line between them
    #[serde(default = "default_iq_spectrum_frac")]
    pub iq_spectrum_frac: f32,
    // Where the I/Q panadapter's samples come from: a sound card, or an RTL-SDR on the
    // K3's IF output (through rtl_tcp)
    #[serde(default)]
    pub iq_source: IqSource,
    // rtl_tcp address (host:port)
    #[serde(default = "default_rtl_addr")]
    pub rtl_addr: String,
    // The radio's IF centre, Hz (K3: 8.215 MHz), with any fine-tune folded in
    #[serde(default = "default_rtl_if")]
    pub rtl_if_hz: u32,
    // Direct sampling: 0 off (the tuner, e.g. an RTL-SDR Blog V4), 1 I branch, 2 Q branch
    // (the V3 on HF)
    #[serde(default = "default_rtl_direct")]
    pub rtl_direct: u8,
    // The RTL2832's own AGC
    #[serde(default = "default_true")]
    pub rtl_agc: bool,
    // Mirror the spectrum (the IF may be inverted)
    #[serde(default)]
    pub rtl_swap: bool,
    // Per-mode centre offsets for the RTL-SDR source (as iq_offsets)
    #[serde(default)]
    pub rtl_offsets: std::collections::BTreeMap<String, i32>,
    // Start rtl_tcp when it is not running (this PC only), and where it is ("" = look in an
    // rtl-sdr folder beside the program, then beside the program)
    #[serde(default = "default_true")]
    pub rtl_autostart: bool,
    #[serde(default)]
    pub rtl_tcp_path: String,
}

/// The I/Q panadapter's input.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum IqSource {
    #[default]
    Sound,
    Rtl,
    /// The FT-710's own scope, over USB
    Scope,
}

/// Starting RTL-SDR offset for a mode, before "Centre on carrier": the K3's IF sits 1.5 kHz
/// off VFO A in the sideband modes (DATA follows USB, DATA-R follows LSB), and on it in CW,
/// AM and FM.
pub fn rtl_default_offset(mode: &str) -> i32 {
    match mode {
        "USB" | "DATA" => 1_500,
        "LSB" | "DATA-R" => -1_500,
        _ => 0,
    }
}

fn default_rtl_addr() -> String {
    "127.0.0.1:1234".into()
}

fn default_rtl_if() -> u32 {
    8_215_000
}

fn default_rtl_direct() -> u8 {
    2
}

fn default_serial() -> u32 {
    1
}

fn default_serial_digits() -> u8 {
    3
}

fn default_lightning_radius() -> f32 {
    15.0
}

fn default_lightning_repeat() -> u32 {
    10
}

fn default_cluster_port() -> u16 {
    7300
}

fn default_cluster_cmds() -> String {
    "sh/dx 30".to_string()
}

fn default_pota_poll() -> u32 {
    60
}

fn default_cont_filter_feeds() -> [bool; 3] {
    // DX feeds yes; POTA (often in-country activators you want) no
    [true, true, false]
}

fn default_true() -> bool {
    true
}

fn default_rigctld_host() -> String {
    "127.0.0.1".to_string()
}

fn default_hamlib_port() -> u16 {
    4532
}

fn default_rotator_host() -> String {
    "127.0.0.1".to_string()
}

fn default_rotator_port() -> u16 {
    12000
}

fn default_scope_avg() -> u32 {
    4
}

/// 20, 15 and 10 M
fn default_rotator_bands() -> Vec<u8> {
    vec![5, 7, 9]
}

fn default_exch_boxes() -> [String; 3] {
    crate::logline::DEFAULT_EXCH_BOXES.map(|b| b.to_string())
}

fn default_n3fjp_host() -> String {
    "127.0.0.1".to_string()
}

fn default_n3fjp_port() -> u16 {
    1100
}

fn default_one() -> f32 {
    1.0
}

fn default_iq_ref() -> f32 {
    -50.0
}

fn default_iq_range() -> f32 {
    70.0
}

fn default_iq_spectrum_frac() -> f32 {
    crate::iq::SPECTRUM_FRAC
}

fn default_iq_span() -> i64 {
    10_000
}

fn default_spot_age_min() -> u32 {
    15
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            video_source: 0,
            comm_port: crate::platform::default_serial_port(),
            comm_rate: 38400,
            stay_on_top: false,
            dark_mode: true,
            show_meters: true,
            p3_present: true,
            p3_deck: None,
            bare_deck: None,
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
            cat_link: CatLink::default(),
            rigctld_host: default_rigctld_host(),
            rigctld_port: default_hamlib_port(),
            amp_enabled: false,
            amp_address: None,
            amp_ptt_ble: false,
            n3fjp_enabled: false,
            n3fjp_host: default_n3fjp_host(),
            n3fjp_port: default_n3fjp_port(),
            spots_show: true,
            spots_max_age_min: default_spot_age_min(),
            cluster_enabled: false,
            cluster_host: String::new(),
            cluster_port: default_cluster_port(),
            cluster_call: String::new(),
            cluster_password: String::new(),
            cluster_login_cmds: default_cluster_cmds(),
            pota_enabled: false,
            pota_poll_secs: default_pota_poll(),
            spot_hidden_bands: Vec::new(),
            spot_hidden_continents: Vec::new(),
            spot_continent_filter_feeds: default_cont_filter_feeds(),
            spot_hide_skimmers: false,
            spot_digital_usb: true,
            lightning_enabled: false,
            lightning_grid: String::new(),
            lightning_radius_mi: default_lightning_radius(),
            lightning_repeat_min: default_lightning_repeat(),
            lightning_sound: true,
            cw_my_call: String::new(),
            cw_macros: crate::cw::default_macros(),
            cw_n3fjp_fkeys: true,
            cw_serial: default_serial(),
            cw_serial_digits: default_serial_digits(),
            cw_serial_cut: false,
            enter_logs: false,
            log_line_shown: true,
            log_exch_boxes: default_exch_boxes(),
            rotator_enabled: false,
            rotator_host: default_rotator_host(),
            rotator_port: default_rotator_port(),
            rotator_auto: false,
            rotator_bands: default_rotator_bands(),
            other_make: None,
            scope_avg: default_scope_avg(),
            has_2m: false,
            radio: Radio::K3,
            iq_pan: false,
            iq_device: String::new(),
            iq_rate: 0,
            iq_swap: false,
            iq_auto: true,
            iq_image: None,
            iq_gain: 1.0,
            iq_phase_deg: 0.0,
            iq_offset_hz: 0,
            iq_offsets: Default::default(),
            iq_ref_db: default_iq_ref(),
            iq_range_db: default_iq_range(),
            iq_spectrum_frac: default_iq_spectrum_frac(),
            iq_span_hz: default_iq_span(),
            iq_source: IqSource::Sound,
            rtl_addr: default_rtl_addr(),
            rtl_if_hz: default_rtl_if(),
            rtl_direct: default_rtl_direct(),
            rtl_agc: true,
            rtl_swap: false,
            rtl_offsets: Default::default(),
            rtl_autostart: true,
            rtl_tcp_path: String::new(),
        }
    }
}

/// The radio on the COM port.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Radio {
    #[default]
    K3,
    KX3,
    FT710,
}

impl Radio {
    pub fn label(self) -> &'static str {
        match self {
            Radio::K3 => "K3 / K3S",
            Radio::KX3 => "KX3",
            Radio::FT710 => "Yaesu FT-710",
        }
    }

    /// A Yaesu radio: reached through yaesu.rs, and without the Elecraft-only controls
    pub fn is_yaesu(self) -> bool {
        self == Radio::FT710
    }

    /// Switch codes for SWT / SWH (K3 Table 7, KX3 Table 8 of the programmer's reference).
    pub fn switches(self) -> Switches {
        match self {
            // (yaesu.rs turns the K3's codes into the radio's own commands)
            Radio::K3 | Radio::FT710 => Switches {
                swap_ab: 11,
                copy_ab: 13,
                split: 13,
                spot: 42,
                tune: 16,
                nr: "SWT34;",
                ntch: "SWT32;",
            },
            Radio::KX3 => Switches {
                swap_ab: 24,
                copy_ab: 25,
                split: 25,
                spot: 28,
                tune: 16,
                nr: "SWH19;",
                ntch: "SWH20;",
            },
        }
    }
}

/// What goes with a make of radio: its COM port and the way its spectrum is shown.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct MakeSetup {
    pub port: String,
    pub rate: u32,
    pub p3_present: bool,
    pub iq_pan: bool,
    pub iq_source: IqSource,
}

/// SWT (tap) / SWH (hold) codes for the buttons this app presses.
#[derive(Clone, Copy, Debug)]
pub struct Switches {
    /// A/B (tap)
    pub swap_ab: u8,
    /// A->B (tap)
    pub copy_ab: u8,
    /// SPLIT (hold)
    pub split: u8,
    /// SPOT (tap)
    pub spot: u8,
    /// TUNE (hold)
    pub tune: u8,
    /// Noise reduction on/off: K3 NR (tap), KX3 PRE (hold)
    pub nr: &'static str,
    /// Notch on/off: K3 NTCH (tap), KX3 APF (hold)
    pub ntch: &'static str,
}

/// What the deck shows: under a panadapter, or filling the window without one.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeckView {
    None,
    Meters,
    Lcd,
    /// The LCD with the meters under it (no panadapter only)
    LcdMeters,
}

impl DeckView {
    pub fn label(self) -> &'static str {
        match self {
            DeckView::None => "None",
            DeckView::Meters => "Meters",
            DeckView::Lcd => "K3 LCD",
            DeckView::LcdMeters => "LCD + Meters",
        }
    }

    pub fn has_lcd(self) -> bool {
        matches!(self, DeckView::Lcd | DeckView::LcdMeters)
    }
}

/// How the app reaches the radio
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum CatLink {
    /// The radio's COM port (this app has the only connection)
    #[default]
    ComPort,
    /// A Hamlib rigctld server that has the radio (model K3 or KX3)
    Hamlib,
}

impl AppConfig {
    /// Change radio. Between an Elecraft and a Yaesu the COM port and panadapter change too:
    /// each make keeps its own. Returns whether they did.
    pub fn set_radio(&mut self, radio: Radio) -> bool {
        let new_make = radio.is_yaesu() != self.radio.is_yaesu();
        self.radio = radio;
        if !new_make {
            return false;
        }
        let now = MakeSetup {
            port: self.comm_port.clone(),
            rate: self.comm_rate,
            p3_present: self.p3_present,
            iq_pan: self.iq_pan,
            iq_source: self.iq_source,
        };
        // First time on a Yaesu: the same port until another is picked, and its own scope
        let to = self.other_make.take().unwrap_or(MakeSetup {
            p3_present: false,
            iq_pan: radio.is_yaesu(),
            iq_source: if radio.is_yaesu() { IqSource::Scope } else { IqSource::Sound },
            ..now.clone()
        });
        self.comm_port = to.port;
        self.comm_rate = to.rate;
        self.p3_present = to.p3_present;
        self.iq_pan = to.iq_pan;
        self.iq_source = to.iq_source;
        self.other_make = Some(now);
        true
    }

    /// Where the CAT worker connects
    pub fn cat_target(&self) -> crate::comms::CatTarget {
        // (The Hamlib link passes K3 commands through, so a Yaesu is always on a COM port)
        let link = if self.radio.is_yaesu() { CatLink::ComPort } else { self.cat_link };
        match link {
            CatLink::ComPort => crate::comms::CatTarget::Serial {
                port: self.comm_port.clone(),
                rate: self.comm_rate,
                yaesu: self.radio.is_yaesu(),
            },
            CatLink::Hamlib => crate::comms::CatTarget::Hamlib {
                host: self.rigctld_host.trim().to_string(),
                port: self.rigctld_port,
            },
        }
    }

    /// The deck choice for the current panadapter setting (each remembers its own),
    /// falling back to the older meters checkbox.
    pub fn deck_view(&self) -> DeckView {
        if self.pan_shown() {
            match self.p3_deck {
                Some(DeckView::LcdMeters) => DeckView::Lcd,
                Some(v) => v,
                None if self.show_meters => DeckView::Meters,
                None => DeckView::None,
            }
        } else {
            self.bare_deck.unwrap_or(if self.show_meters {
                DeckView::LcdMeters
            } else {
                DeckView::Lcd
            })
        }
    }

    /// Set the deck for the current panadapter setting.
    pub fn set_deck_view(&mut self, v: DeckView) {
        if self.pan_shown() {
            self.p3_deck = Some(v);
        } else {
            self.bare_deck = Some(v);
        }
    }

    /// The deck choices for the current panadapter setting.
    pub fn deck_choices(&self) -> &'static [DeckView] {
        if self.pan_shown() {
            &[DeckView::None, DeckView::Meters, DeckView::Lcd]
        } else {
            &[DeckView::None, DeckView::Meters, DeckView::Lcd, DeckView::LcdMeters]
        }
    }

    /// The K3 LCD is on screen: in the deck, or filling the window with no panadapter.
    pub fn lcd_shown(&self) -> bool {
        self.deck_view().has_lcd()
    }

    /// The I/Q panadapter is in use (no P3).
    pub fn iq_active(&self) -> bool {
        !self.p3_present && self.iq_pan
    }

    /// The I/Q offset for VFO A's mode (each source keeps its own).
    pub fn iq_offset(&self) -> i32 {
        if self.iq_source == IqSource::Scope {
            return 0; // it knows its own frequencies
        }
        if self.iq_source == IqSource::Rtl {
            self.rtl_offsets.get(&self.mode).copied().unwrap_or(rtl_default_offset(&self.mode))
        } else {
            self.iq_offsets.get(&self.mode).copied().unwrap_or(self.iq_offset_hz)
        }
    }

    /// Set the I/Q offset for `mode` (for the source in use).
    pub fn set_iq_offset(&mut self, mode: &str, hz: i32) {
        if self.iq_source == IqSource::Rtl {
            self.rtl_offsets.insert(mode.to_string(), hz);
        } else {
            self.iq_offsets.insert(mode.to_string(), hz);
        }
    }

    /// Swap I/Q (mirror) for the source in use.
    pub fn iq_swap_mut(&mut self) -> &mut bool {
        if self.iq_source == IqSource::Rtl {
            &mut self.rtl_swap
        } else {
            &mut self.iq_swap
        }
    }

    /// A panadapter fills the main area: the P3 picture or the I/Q display.
    pub fn pan_shown(&self) -> bool {
        self.p3_present || self.iq_pan
    }

    /// Rig meter readings (BG; / SW;) are needed: by the meters or by the LCD bargraph.
    /// With Deck: None nothing is, so the radio is polled least.
    pub fn meters_polled(&self) -> bool {
        self.deck_view() != DeckView::None
    }

    /// The panadapter spot filter from these settings.
    pub fn spot_filter(&self) -> crate::spots::SpotFilter {
        crate::spots::SpotFilter {
            show: [self.spots_show, self.cluster_enabled, self.pota_enabled],
            hidden_bands: self.spot_hidden_bands.clone(),
            hidden_continents: self
                .spot_hidden_continents
                .iter()
                .filter_map(|c| crate::dxcc::Continent::from_code(c))
                .collect(),
            continent_filter_on: self.spot_continent_filter_feeds,
            hide_skimmers: self.spot_hide_skimmers,
        }
    }

    pub fn spot_max_age(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.spots_max_age_min.max(1)) * 60)
    }

    pub fn load() -> Self {
        let path = crate::platform::config_read_path(CONFIG_FILE);
        if path.exists() {
            if let Ok(data) = fs::read_to_string(&path) {
                if let Ok(cfg) = serde_json::from_str(&data) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(crate::platform::config_write_path(CONFIG_FILE), json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trying the FT-710 must leave the K3's port and panadapter as they were
    #[test]
    fn each_make_keeps_its_setup() {
        let mut c = AppConfig { comm_port: "COM4".into(), p3_present: true, ..AppConfig::default() };
        assert!(!c.set_radio(Radio::KX3) && c.comm_port == "COM4" && c.p3_present);
        assert!(c.set_radio(Radio::FT710));
        assert!(c.iq_active() && c.iq_source == IqSource::Scope && c.cat_target().is_yaesu());
        c.comm_port = "COM12".into();
        assert!(c.set_radio(Radio::K3));
        assert!(c.comm_port == "COM4" && c.p3_present && !c.iq_active() && !c.cat_target().is_yaesu());
        assert!(c.set_radio(Radio::FT710) && c.comm_port == "COM12" && !c.p3_present);
    }

    #[test]
    fn rotator_bands_default_in_older_configs() {
        let mut v = serde_json::to_value(AppConfig::default()).unwrap();
        v.as_object_mut().unwrap().remove("rotator_bands");
        let cfg: AppConfig = serde_json::from_value(v).unwrap();
        let names: Vec<_> = cfg
            .rotator_bands
            .iter()
            .filter_map(|&b| crate::comms::band_name_of(Some(b)))
            .collect();
        assert_eq!(names, ["20 M", "15 M", "10 M"]);
    }
}
