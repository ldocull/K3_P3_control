//! WR9R station accessories, shown in a pop-out window:
//!   * WR9R remote antenna selector (HTTP)
//!   * Elecraft KAT500 tuner remote (TCP)
//!
//! Ported from the standalone StationControl app. The network threads are only
//! started the first time the window is opened, and they stop when the main app exits.

use eframe::egui;
use regex::Regex;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

// =====================================================================
// CONFIGURATION & CONSTANTS
// =====================================================================
// Same file name / format as the standalone StationControl app, so existing IPs carry over.
const CONFIG_FILE: &str = "station_config.json";

const DEFAULT_SWITCH_IP: &str = "192.168.1.201";
const ANTENNA_ENDPOINTS: [&str; 5] = ["ONE", "TWO", "THREE", "FOUR", "FIVE"];
const SWITCH_HTTP_METHOD: &str = "POST"; // Change to "GET" if switch expects GET

const DEFAULT_KAT500_IP: &str = "192.168.1.67";
const KAT500_PORT: u16 = 4627;
const KAT500_USER: &str = "admin";
const KAT500_PASS: &str = "admin";

const SWITCH_POLL_SEC: u64 = 3;
const TUNE_FAILSAFE_SEC: u64 = 6;

#[derive(Serialize, Deserialize, Clone)]
struct StationConfig {
    switch_ip: String,
    kat500_ip: String,
    // Not used here (the theme follows the main app) but kept so the standalone
    // StationControl app can still read the file.
    #[serde(default = "default_theme")]
    theme: String,
}

fn default_theme() -> String {
    "dark".to_string()
}

impl Default for StationConfig {
    fn default() -> Self {
        Self {
            switch_ip: DEFAULT_SWITCH_IP.to_string(),
            kat500_ip: DEFAULT_KAT500_IP.to_string(),
            theme: default_theme(),
        }
    }
}

impl StationConfig {
    fn load() -> Self {
        if let Ok(content) = fs::read_to_string(CONFIG_FILE) {
            if let Ok(mut cfg) = serde_json::from_str::<StationConfig>(&content) {
                cfg.switch_ip = cfg.switch_ip.trim().to_string();
                cfg.kat500_ip = cfg.kat500_ip.trim().to_string();
                if cfg.theme != "dark" && cfg.theme != "light" {
                    cfg.theme = default_theme();
                }
                return cfg;
            }
        }
        Self::default()
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(CONFIG_FILE, json);
        }
    }
}

// =====================================================================
// SHARED THREAD STATE
// =====================================================================
struct SharedState {
    // Switch state
    switch_ip: String,
    button_labels: HashMap<String, String>,
    active_endpoint: Option<String>,
    switch_status: String,

    // KAT500 state
    kat500_ip: String,
    kat_reconnect_flag: bool,
    kat_tx_queue: Vec<String>,
    vswr: String,
    vswr_num: Option<f64>,
    mode: String,
    antenna: String,
    is_tuning: bool,
    tune_started_at: Option<Instant>,
    kat_conn_status: String,
}

impl SharedState {
    fn new(cfg: &StationConfig) -> Self {
        let mut button_labels = HashMap::new();
        for (i, ep) in ANTENNA_ENDPOINTS.iter().enumerate() {
            button_labels.insert(ep.to_string(), format!("ANT {} ({})", i + 1, ep));
        }

        Self {
            switch_ip: cfg.switch_ip.clone(),
            button_labels,
            active_endpoint: None,
            switch_status: "Switch Status: Polling...".to_string(),

            kat500_ip: cfg.kat500_ip.clone(),
            kat_reconnect_flag: false,
            kat_tx_queue: Vec::new(),
            vswr: "--".to_string(),
            vswr_num: None,
            mode: "--".to_string(),
            antenna: "--".to_string(),
            is_tuning: false,
            tune_started_at: None,
            kat_conn_status: "KAT500 Link: Connecting...".to_string(),
        }
    }

    fn get_switch_base_url(&self) -> String {
        let ip = self.switch_ip.trim();
        if ip.starts_with("http://") || ip.starts_with("https://") {
            ip.trim_end_matches('/').to_string()
        } else {
            format!("http://{}", ip)
        }
    }
}

// =====================================================================
// HTML PARSING & FORMATTING HELPERS
// =====================================================================
fn parse_wr9r_html(raw_html: &str) -> (HashMap<String, String>, Option<String>) {
    let mut labels = HashMap::new();
    let mut active_ep = None;

    let anchor_re = Regex::new(r"(?is)<a\b([^>]*)>(.*?)</a>").unwrap();
    let href_re = Regex::new(r#"(?i)\bhref=["']/?([A-Za-z0-9_-]+)["']"#).unwrap();
    let active_re = Regex::new(r#"(?i)\bclass=["'][^"']*\bactive_state\b[^"']*["']"#).unwrap();

    for cap in anchor_re.captures_iter(raw_html) {
        let attrs = &cap[1];
        let inner_text = &cap[2];

        if let Some(href_cap) = href_re.captures(attrs) {
            let ep = href_cap[1].to_uppercase();
            if !ANTENNA_ENDPOINTS.contains(&ep.as_str()) {
                continue;
            }

            let decoded = html_escape::decode_html_entities(inner_text);
            let clean_label: String = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
            if !clean_label.is_empty() {
                labels.insert(ep.clone(), clean_label);
            }

            if active_re.is_match(attrs) {
                active_ep = Some(ep);
            }
        }
    }

    (labels, active_ep)
}

fn parse_and_format_swr(raw_val: &str) -> (String, Option<f64>) {
    match raw_val.trim().parse::<f64>() {
        Ok(num) => {
            if num == 0.0 {
                ("0.00 (Idle)".to_string(), Some(0.0))
            } else if num >= 100.0 {
                let val = num / 100.0;
                (format!("{:.2}", val), Some(val))
            } else if num >= 10.0 {
                let val = num / 10.0;
                (format!("{:.2}", val), Some(val))
            } else {
                (format!("{:.2}", num), Some(num))
            }
        }
        Err(_) => (raw_val.to_string(), None),
    }
}

// =====================================================================
// BACKGROUND NETWORK WORKERS
// =====================================================================
fn fetch_switch_status(state: &Arc<Mutex<SharedState>>, client: &Client) {
    let base_url = { state.lock().unwrap().get_switch_base_url() };

    match client.get(&base_url).send() {
        Ok(resp) => match resp.error_for_status() {
            Ok(ok_resp) => {
                if let Ok(text) = ok_resp.text() {
                    let (labels, active_ep) = parse_wr9r_html(&text);
                    let mut st = state.lock().unwrap();
                    for (k, v) in labels {
                        st.button_labels.insert(k, v);
                    }
                    st.active_endpoint = active_ep.clone();
                    if let Some(ep) = active_ep {
                        let name = st.button_labels.get(&ep).cloned().unwrap_or(ep.clone());
                        st.switch_status = format!("Active Antenna: {} ({})", name, ep);
                    } else {
                        st.switch_status =
                            "Switch Status: Online (No active port detected)".to_string();
                    }
                }
            }
            Err(e) => {
                let mut st = state.lock().unwrap();
                st.switch_status = format!("Switch Offline: {}", e);
            }
        },
        Err(e) => {
            let mut st = state.lock().unwrap();
            st.switch_status = format!("Switch Offline: {}", e);
        }
    }
}

fn spawn_switch_poller(state: Arc<Mutex<SharedState>>, running: Arc<AtomicBool>) {
    thread::spawn(move || {
        let client = Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();

        while running.load(Ordering::SeqCst) {
            fetch_switch_status(&state, &client);
            thread::sleep(Duration::from_secs(SWITCH_POLL_SEC));
        }
    });
}

fn spawn_kat500_worker(state: Arc<Mutex<SharedState>>, running: Arc<AtomicBool>) {
    thread::spawn(move || {
        while running.load(Ordering::SeqCst) {
            let host = {
                let mut st = state.lock().unwrap();
                st.kat_reconnect_flag = false;
                st.kat500_ip.clone()
            };

            let addr_str = format!("{}:{}", host, KAT500_PORT);
            let socket_addr = match addr_str.to_socket_addrs() {
                Ok(mut iter) => iter.next(),
                Err(_) => None,
            };

            let Some(addr) = socket_addr else {
                {
                    let mut st = state.lock().unwrap();
                    st.kat_conn_status = format!("KAT500 Link: Invalid host ({})", host);
                }
                thread::sleep(Duration::from_secs(2));
                continue;
            };

            match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
                Ok(mut stream) => 'session: {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

                    {
                        let mut st = state.lock().unwrap();
                        st.kat_conn_status = format!(
                            "WR9R V1.0 -- KAT500 Link: Connected ({}:{})",
                            host, KAT500_PORT
                        );
                    }

                    let login_cmd = format!("server::login::{}::{}\n", KAT500_USER, KAT500_PASS);
                    if stream.write_all(login_cmd.as_bytes()).is_err() {
                        break 'session;
                    }

                    let read_stream = match stream.try_clone() {
                        Ok(s) => s,
                        Err(_) => break 'session,
                    };
                    let mut reader = BufReader::new(read_stream);
                    let mut line = String::new();

                    while running.load(Ordering::SeqCst) {
                        let (should_reconnect, cmds) = {
                            let mut st = state.lock().unwrap();
                            if st.is_tuning {
                                if let Some(started) = st.tune_started_at {
                                    if started.elapsed() >= Duration::from_secs(TUNE_FAILSAFE_SEC) {
                                        st.is_tuning = false;
                                        st.tune_started_at = None;
                                    }
                                }
                            }
                            let cmds: Vec<String> = st.kat_tx_queue.drain(..).collect();
                            (st.kat_reconnect_flag, cmds)
                        };

                        if should_reconnect {
                            break;
                        }

                        for cmd in cmds {
                            let msg = format!("{}\n", cmd);
                            if stream.write_all(msg.as_bytes()).is_err() {
                                break;
                            }
                        }

                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) => break, // EOF
                            Ok(_) => {
                                let trimmed = line.trim();
                                let parts: Vec<&str> = trimmed.split("::").collect();
                                if parts.len() >= 4 && parts[0] == "tuner" {
                                    let mut st = state.lock().unwrap();
                                    match (parts[1], parts[2]) {
                                        ("meter", "VSWR") => {
                                            let (formatted, numeric) =
                                                parse_and_format_swr(parts[3]);
                                            st.vswr = formatted;
                                            st.vswr_num = numeric;
                                        }
                                        ("dropdown", "Mode") => st.mode = parts[3].to_string(),
                                        ("dropdown", "Antenna") => {
                                            st.antenna = parts[3].to_string()
                                        }
                                        ("button", "Tune") | ("led", "Tune") => {
                                            let val = parts[3].trim();
                                            let active = val == "1"
                                                || val.eq_ignore_ascii_case("true")
                                                || val.eq_ignore_ascii_case("on");
                                            st.is_tuning = active;
                                            st.tune_started_at =
                                                if active { Some(Instant::now()) } else { None };
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(ref e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    || e.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                }
                Err(e) => {
                    let mut st = state.lock().unwrap();
                    st.is_tuning = false;
                    st.tune_started_at = None;
                    st.kat_conn_status = format!("KAT500 Link: Disconnected ({})", e);
                }
            }

            if !running.load(Ordering::SeqCst) {
                break;
            }
            {
                let mut st = state.lock().unwrap();
                st.kat_conn_status = format!("KAT500 Link: Reconnecting to {}...", host);
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

// =====================================================================
// STYLING HELPERS
// =====================================================================
fn swr_status_color(vswr_num: Option<f64>, is_dark: bool) -> egui::Color32 {
    match vswr_num {
        Some(val) if val >= 3.0 => {
            if is_dark {
                egui::Color32::from_rgb(244, 71, 71) // High SWR Red
            } else {
                egui::Color32::from_rgb(197, 15, 31)
            }
        }
        Some(val) if val >= 2.0 => {
            if is_dark {
                egui::Color32::from_rgb(229, 169, 59) // Elevated SWR Amber
            } else {
                egui::Color32::from_rgb(180, 83, 9)
            }
        }
        _ => {
            if is_dark {
                egui::Color32::from_rgb(78, 201, 176) // Normal / Idle Green
            } else {
                egui::Color32::from_rgb(16, 124, 16)
            }
        }
    }
}

fn styled_toggle_button(
    ui: &mut egui::Ui,
    text: &str,
    is_active: bool,
    is_dark: bool,
    width: f32,
) -> egui::Response {
    let (bg, fg, stroke_color) = if is_active {
        if is_dark {
            (
                egui::Color32::from_rgb(27, 58, 47),
                egui::Color32::from_rgb(78, 201, 176),
                egui::Color32::from_rgb(78, 201, 176),
            )
        } else {
            (
                egui::Color32::from_rgb(227, 242, 227),
                egui::Color32::from_rgb(16, 124, 16),
                egui::Color32::from_rgb(16, 124, 16),
            )
        }
    } else if is_dark {
        (
            egui::Color32::from_rgb(45, 45, 48),
            egui::Color32::from_rgb(224, 224, 224),
            egui::Color32::from_rgb(63, 63, 70),
        )
    } else {
        (
            egui::Color32::from_rgb(225, 225, 225),
            egui::Color32::from_rgb(17, 17, 17),
            egui::Color32::from_rgb(204, 204, 204),
        )
    };

    let display_text = if is_active {
        format!("[ {} ]", text)
    } else {
        text.to_string()
    };

    let rich = if is_active {
        egui::RichText::new(display_text).color(fg).strong()
    } else {
        egui::RichText::new(display_text).color(fg)
    };

    let btn = egui::Button::new(rich)
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, stroke_color))
        .min_size(egui::vec2(width, 30.0));

    ui.add(btn)
}

fn styled_tune_button(ui: &mut egui::Ui, is_tuning: bool, is_dark: bool) -> egui::Response {
    let (bg, fg, stroke_color, label) = if is_tuning {
        if is_dark {
            (
                egui::Color32::from_rgb(74, 52, 16),
                egui::Color32::from_rgb(255, 204, 92),
                egui::Color32::from_rgb(255, 204, 92),
                "[ TUNING... ]",
            )
        } else {
            (
                egui::Color32::from_rgb(254, 243, 199),
                egui::Color32::from_rgb(146, 64, 14),
                egui::Color32::from_rgb(180, 83, 9),
                "[ TUNING... ]",
            )
        }
    } else if is_dark {
        (
            egui::Color32::from_rgb(56, 44, 24),
            egui::Color32::from_rgb(229, 169, 59),
            egui::Color32::from_rgb(229, 169, 59),
            "TUNE",
        )
    } else {
        (
            egui::Color32::from_rgb(253, 236, 200),
            egui::Color32::from_rgb(180, 83, 9),
            egui::Color32::from_rgb(180, 83, 9),
            "TUNE",
        )
    };

    let btn = egui::Button::new(egui::RichText::new(label).color(fg).strong())
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, stroke_color))
        .min_size(egui::vec2(96.0, 28.0));

    ui.add(btn)
}

// =====================================================================
// PANEL (the pop-out window)
// =====================================================================
pub struct StationPanel {
    open: bool,
    started: bool,
    config: StationConfig,
    switch_ip_input: String,
    kat500_ip_input: String,
    state: Arc<Mutex<SharedState>>,
    running: Arc<AtomicBool>,
}

impl StationPanel {
    /// `running` is the main app's shutdown flag; the network threads stop when it clears.
    pub fn new(running: Arc<AtomicBool>) -> Self {
        let config = StationConfig::load();
        let state = Arc::new(Mutex::new(SharedState::new(&config)));
        Self {
            open: false,
            started: false,
            switch_ip_input: config.switch_ip.clone(),
            kat500_ip_input: config.kat500_ip.clone(),
            config,
            state,
            running,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// True while a KAT500 tune is in progress.
    pub fn is_tuning(&self) -> bool {
        self.state.lock().map(|st| st.is_tuning).unwrap_or(false)
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.ensure_started();
        }
    }

    /// Start the switch poller and KAT500 link the first time the window is opened.
    fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            spawn_switch_poller(Arc::clone(&self.state), Arc::clone(&self.running));
            spawn_kat500_worker(Arc::clone(&self.state), Arc::clone(&self.running));
        }
    }

    /// Draw the pop-out window (call every frame; does nothing while closed).
    pub fn show(&mut self, ctx: &egui::Context, dark: bool) {
        if !self.open {
            return;
        }
        let mut close = false;

        let builder = egui::ViewportBuilder::default()
            .with_title("WR9R Station: Antenna Selector & KAT500")
            .with_inner_size([640.0, 420.0])
            .with_resizable(false);

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("wr9r_station_window"),
            builder,
            |ctx, class| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                if class == egui::ViewportClass::Immediate {
                    egui::CentralPanel::default().show(ctx, |ui| self.ui(ui, dark));
                } else {
                    // Backend without multi-window support: fall back to an in-window panel
                    let mut open = true;
                    egui::Window::new("WR9R Station")
                        .open(&mut open)
                        .resizable(false)
                        .show(ctx, |ui| self.ui(ui, dark));
                    if !open {
                        close = true;
                    }
                }
            },
        );

        if close {
            self.open = false;
        }
    }

    fn select_antenna_switch(&self, endpoint: &str) {
        let state_clone = Arc::clone(&self.state);
        let ep = endpoint.to_string();

        thread::spawn(move || {
            let client = Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap();

            let base_url = { state_clone.lock().unwrap().get_switch_base_url() };
            let url = format!("{}/{}", base_url, ep);

            let req = if SWITCH_HTTP_METHOD.eq_ignore_ascii_case("GET") {
                client.get(&url)
            } else {
                client.post(&url)
            };

            match req.send() {
                Ok(resp) => match resp.error_for_status() {
                    Ok(ok_resp) => {
                        if let Ok(text) = ok_resp.text() {
                            let (labels, active_ep) = parse_wr9r_html(&text);
                            if !labels.is_empty() || active_ep.is_some() {
                                let mut st = state_clone.lock().unwrap();
                                for (k, v) in labels {
                                    st.button_labels.insert(k, v);
                                }
                                st.active_endpoint = active_ep.clone();
                                if let Some(act) = active_ep {
                                    let name =
                                        st.button_labels.get(&act).cloned().unwrap_or(act.clone());
                                    st.switch_status =
                                        format!("Active Antenna: {} ({})", name, act);
                                }
                            } else {
                                fetch_switch_status(&state_clone, &client);
                            }
                        }
                    }
                    Err(e) => {
                        let mut st = state_clone.lock().unwrap();
                        st.switch_status = format!("Switch Error ({}): {}", ep, e);
                    }
                },
                Err(e) => {
                    let mut st = state_clone.lock().unwrap();
                    st.switch_status = format!("Switch Error ({}): {}", ep, e);
                }
            }
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, is_dark: bool) {
        let accent_blue = if is_dark {
            egui::Color32::from_rgb(86, 156, 214)
        } else {
            egui::Color32::from_rgb(0, 90, 158)
        };

        ui.spacing_mut().item_spacing.x = 6.0;

        // inner_margin(10.0) works across egui versions (f32 -> Margin)
        let section_frame = |ui: &egui::Ui| egui::Frame::group(ui.style()).inner_margin(10.0);

        // ---------------------------------------------------------
        // TOP BAR: NETWORK ADDRESSES
        // ---------------------------------------------------------
        section_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Switch IP:").strong());
                ui.add(egui::TextEdit::singleline(&mut self.switch_ip_input).desired_width(110.0));

                ui.add_space(4.0);
                ui.label(egui::RichText::new("KAT500 IP:").strong());
                ui.add(egui::TextEdit::singleline(&mut self.kat500_ip_input).desired_width(110.0));

                ui.add_space(4.0);
                if ui.button("Save").clicked() {
                    let new_sw = self.switch_ip_input.trim().to_string();
                    let new_kat = self.kat500_ip_input.trim().to_string();

                    if !new_sw.is_empty() {
                        self.config.switch_ip = new_sw.clone();
                        self.state.lock().unwrap().switch_ip = new_sw;
                    }
                    if !new_kat.is_empty() {
                        self.config.kat500_ip = new_kat.clone();
                        let mut st = self.state.lock().unwrap();
                        if st.kat500_ip != new_kat {
                            st.kat500_ip = new_kat;
                            st.kat_reconnect_flag = true;
                        }
                    }
                    self.config.save();

                    let st_clone = Arc::clone(&self.state);
                    thread::spawn(move || {
                        let client = Client::builder()
                            .timeout(Duration::from_secs(2))
                            .build()
                            .unwrap();
                        fetch_switch_status(&st_clone, &client);
                    });
                }
            });
        });

        ui.add_space(8.0);

        // Snapshot shared state for rendering
        let (
            base_url,
            labels,
            active_ep,
            switch_status,
            kat_ip,
            vswr,
            vswr_num,
            mode,
            antenna,
            is_tuning,
            kat_conn_status,
        ) = {
            let st = self.state.lock().unwrap();
            (
                st.get_switch_base_url(),
                st.button_labels.clone(),
                st.active_endpoint.clone(),
                st.switch_status.clone(),
                st.kat500_ip.clone(),
                st.vswr.clone(),
                st.vswr_num,
                st.mode.clone(),
                st.antenna.clone(),
                st.is_tuning,
                st.kat_conn_status.clone(),
            )
        };

        // ---------------------------------------------------------
        // SECTION 1: WR9R REMOTE ANTENNA SELECTOR
        // ---------------------------------------------------------
        section_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(format!("WR9R Antenna Selector ({})", base_url)).strong());
            ui.add_space(6.0);

            let spacing = ui.spacing().item_spacing.x;
            let btn_width = ((ui.available_width() - (4.0 * spacing)) / 5.0).max(40.0);
            ui.horizontal(|ui| {
                for ep in ANTENNA_ENDPOINTS {
                    let label = labels.get(ep).map(|s| s.as_str()).unwrap_or(ep);
                    let is_active = active_ep.as_deref() == Some(ep);
                    if styled_toggle_button(ui, label, is_active, is_dark, btn_width).clicked() {
                        self.select_antenna_switch(ep);
                    }
                }
            });

            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(switch_status)
                    .color(accent_blue)
                    .strong(),
            );
        });

        ui.add_space(8.0);

        // ---------------------------------------------------------
        // SECTION 2: ELECRAFT KAT500 REMOTE
        // ---------------------------------------------------------
        section_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(format!(
                    "Elecraft KAT500 Remote ({}:{})",
                    kat_ip, KAT500_PORT
                ))
                .strong(),
            );
            ui.add_space(6.0);

            // Mode Buttons: Auto, Manual, Bypass
            ui.label(egui::RichText::new("Tuner Mode:").strong());
            let spacing = ui.spacing().item_spacing.x;
            let mode_btn_width = ((ui.available_width() - (2.0 * spacing)) / 3.0).max(60.0);
            ui.horizontal(|ui| {
                for m in ["Auto", "Manual", "Bypass"] {
                    let is_active = mode.trim().eq_ignore_ascii_case(m);
                    if styled_toggle_button(
                        ui,
                        &m.to_uppercase(),
                        is_active,
                        is_dark,
                        mode_btn_width,
                    )
                    .clicked()
                    {
                        let mut st = self.state.lock().unwrap();
                        st.mode = m.to_string();
                        st.kat_tx_queue
                            .push(format!("tuner::dropdown::Mode::{}", m));
                    }
                }
            });

            ui.add_space(6.0);

            // Antenna Port Buttons: One, Two, Three
            ui.label(egui::RichText::new("KAT500 Antenna Port:").strong());
            ui.horizontal(|ui| {
                let ports = [("One", "1"), ("Two", "2"), ("Three", "3")];
                for (name, num) in ports {
                    let cur = antenna.trim();
                    let is_active = cur.eq_ignore_ascii_case(name) || cur == num;
                    let label = format!("PORT {}", name.to_uppercase());
                    if styled_toggle_button(ui, &label, is_active, is_dark, mode_btn_width)
                        .clicked()
                    {
                        let mut st = self.state.lock().unwrap();
                        st.antenna = name.to_string();
                        st.kat_tx_queue
                            .push(format!("tuner::dropdown::Antenna::{}", name));
                    }
                }
            });

            ui.add_space(8.0);

            // Telemetry Box with SWR Threshold Colors & TUNE Button
            let swr_color = swr_status_color(vswr_num, is_dark);
            egui::Frame::group(ui.style())
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("SWR: {}", vswr))
                                .font(egui::FontId::monospace(20.0))
                                .color(swr_color)
                                .strong(),
                        );

                        ui.add_space(10.0);

                        if styled_tune_button(ui, is_tuning, is_dark).clicked() {
                            let mut st = self.state.lock().unwrap();
                            st.is_tuning = true;
                            st.tune_started_at = Some(Instant::now());
                            st.kat_tx_queue.push("tuner::button::Tune::1".to_string());
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("Mode: {}  |  Ant: {}", mode, antenna));
                        });
                    });
                });

            ui.add_space(4.0);
            ui.label(egui::RichText::new(kat_conn_status).small().weak());
        });
    }
}
