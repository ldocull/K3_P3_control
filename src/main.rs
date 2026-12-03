/*
    K3 P3 Control Application
    Version: WR9R V2.3 (Rust)
    Nov 30, 2026
    Author: Larry O'Cull c/o copilot
*/
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod comms;
mod config;
mod meters;
mod n3fjp;
mod rigctl;
mod station;
mod video;
mod widgets;

use comms::{serial_worker, RigState, SerialCmd};
use config::{AppConfig, VERSION};
use eframe::egui;
use meters::MeterBallistics;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use video::{detect_cameras, video_worker, VideoFrame, VideoStatus};
use widgets::TuneTarget;

#[derive(PartialEq, Clone, Copy)]
enum ActiveMarker {
    None,
    A,
    B,
}

const PANADAPTER_SPANS: [(&str, i64, u32, &str); 5] = [
    ("2K", 1_000, 20, "#SPN000020;"),
    ("10K", 5_000, 100, "#SPN000100;"),
    ("50K", 25_000, 500, "#SPN000500;"),
    ("100K", 50_000, 1_000, "#SPN001000;"),
    ("200K", 100_000, 2_000, "#SPN002000;"),
];
const PANADAPTER_VFO_TUNE_CORRECTION_HZ: i64 = 0;

/// State of the VFO pop-up (opened by double-clicking a VFO card): type a frequency and/or
/// pick a band and a mode, then OK.
struct FreqDialog {
    target: TuneTarget,
    text: String,
    current_hz: i64,
    current_band: Option<u8>,
    current_mode: Option<u8>,
    pending_band: Option<u8>,
    pending_mode: Option<u8>,
    first_frame: bool,
    error: Option<String>,
}

impl FreqDialog {
    fn new(
        target: TuneTarget,
        current_hz: i64,
        current_band: Option<u8>,
        current_mode: Option<u8>,
    ) -> Self {
        Self {
            target,
            text: String::new(),
            current_hz,
            current_band,
            current_mode,
            pending_band: None,
            pending_mode: None,
            first_frame: true,
            error: None,
        }
    }
}

/// What the user asked for in the pop-up; only the parts they set are applied.
struct VfoChange {
    freq: Option<i64>,
    band: Option<u8>,
    mode: Option<u8>,
}

enum DialogAction {
    Keep,
    Apply(VfoChange),
    Cancel,
}

/// Queue one CAT command; if the previous one changed band, wait for the K3 to settle first.
fn queue_cat(cmds: &mut Vec<SerialCmd>, settle: &mut bool, text: String, changes_band: bool) {
    if *settle {
        cmds.push(SerialCmd::Pause(500));
    }
    *settle = changes_band;
    cmds.push(SerialCmd::Write(text));
}

/// "14074.5" (kHz) -> 14_074_500 (Hz). Accepts "," as the decimal mark.
fn parse_khz(text: &str) -> Result<i64, String> {
    let t = text.trim().replace(',', ".");
    if t.is_empty() {
        return Err("Enter a frequency in kHz".to_string());
    }
    let khz: f64 = t
        .parse()
        .map_err(|_| format!("\"{}\" is not a number", text.trim()))?;
    let hz = (khz * 1000.0).round() as i64;
    if !(100_000..=60_000_000).contains(&hz) {
        return Err("Enter a frequency between 100 and 60000 kHz".to_string());
    }
    Ok(hz)
}

struct ElecraftP3App {
    config: AppConfig,
    rig_state: Arc<Mutex<RigState>>,
    serial_tx: Sender<SerialCmd>,
    video_rx: Receiver<VideoFrame>,
    video_status_rx: Receiver<VideoStatus>,
    video_source_tx: Sender<u32>,
    video_texture: Option<egui::TextureHandle>,
    video_connected: bool,
    video_status_msg: String,

    // UI & Control State
    available_ports: Vec<String>,
    available_cameras: Vec<u32>,
    span_hz: i64,
    active_span_label: String,
    active_marker: ActiveMarker,
    // Which VFO the mouse tunes (click / scroll on the panadapter)
    tune_target: TuneTarget,
    // Click-and-drag tuning on the panadapter
    drag_anchor: Option<i64>,    // P3 centre frequency frozen at drag start
    drag_wanted: Option<i64>,    // latest frequency under the pointer
    drag_last_freq: Option<i64>, // last frequency actually sent
    drag_last_send: Instant,
    // TUNE toggle (SWH16; starts the K3 TUNE carrier, RX; stops it)
    tune_on: bool,
    tune_seen_tx: bool,
    // Frequency entry pop-up (double-click a VFO card)
    freq_dialog: Option<FreqDialog>,
    // Band / mode of VFO B as reported by the rig
    vfo_b_band: Option<u8>,
    vfo_b_mode: Option<u8>,
    // K3 sub receiver state (SB;)
    sub_on: bool,
    // WR9R antenna switch + KAT500 tuner pop-out window
    station: station::StationPanel,
    // Setup window (serial / video settings + optional Hamlib server)
    setup_open: bool,
    rigctl: rigctl::RigctlServer,
    // Optional client link to N3FJP's TCP API
    n3fjp: n3fjp::N3fjpLink,
    cw_decode_active: Arc<AtomicBool>,
    meter_poll_active: Arc<AtomicBool>,

    // Meter Smoothing & Peak-Hold Ballistics
    meters: MeterBallistics,

    // Slider sync flags
    l_slider_ready: bool,
    r_slider_ready: bool,
    ignore_poll_until: Instant,
    hover_freq: Option<i64>,
    running: Arc<AtomicBool>,
}

impl ElecraftP3App {
    fn new(cc: &eframe::CreationContext<'_>, config: AppConfig) -> Self {
        Self::apply_theme(&cc.egui_ctx, config.dark_mode);

        let running = Arc::new(AtomicBool::new(true));
        let cw_decode_active = Arc::new(AtomicBool::new(config.cw_decode_enabled));
        let meter_poll_active = Arc::new(AtomicBool::new(config.show_meters));
        let rig_state = Arc::new(Mutex::new(RigState::default()));
        let (serial_tx, serial_rx) = mpsc::channel::<SerialCmd>();
        let (video_tx, video_rx) = mpsc::channel::<VideoFrame>();
        let (video_status_tx, video_status_rx) = mpsc::channel::<VideoStatus>();
        let (video_source_tx, video_source_rx) = mpsc::channel::<u32>();

        let available_ports: Vec<String> = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.port_name)
            .collect();

        let available_cameras = detect_cameras();

        // Spawn Serial CAT + K3 Meter Background Thread
        let rig_clone = Arc::clone(&rig_state);
        let run_serial = Arc::clone(&running);
        let cw_flag_clone = Arc::clone(&cw_decode_active);
        let meter_poll_clone = Arc::clone(&meter_poll_active);
        let init_port = config.comm_port.clone();
        let init_rate = config.comm_rate;

        thread::spawn(move || {
            serial_worker(
                init_port,
                init_rate,
                serial_rx,
                rig_clone,
                cw_flag_clone,
                meter_poll_clone,
                run_serial,
            );
        });

        // Spawn Video Capture Background Thread with clean stop_stream recovery
        let run_video = Arc::clone(&running);
        let init_cam = config.video_source;
        let video_ctx = cc.egui_ctx.clone();
        thread::spawn(move || {
            video_worker(
                init_cam,
                video_source_rx,
                video_tx,
                video_status_tx,
                run_video,
                video_ctx,
            );
        });

        cc.egui_ctx
            .send_viewport_cmd(egui::ViewportCommand::WindowLevel(if config.stay_on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));

        let mut app = Self {
            config,
            rig_state,
            serial_tx,
            video_rx,
            video_status_rx,
            video_source_tx,
            video_texture: None,
            video_connected: false,
            video_status_msg: "VID: Initializing...".to_string(),
            available_ports,
            available_cameras,
            span_hz: 50_000,
            active_span_label: "100K".to_string(),
            active_marker: ActiveMarker::None,
            tune_target: TuneTarget::A,
            drag_anchor: None,
            drag_wanted: None,
            drag_last_freq: None,
            drag_last_send: Instant::now(),
            tune_on: false,
            tune_seen_tx: false,
            freq_dialog: None,
            vfo_b_band: None,
            vfo_b_mode: None,
            sub_on: false,
            station: station::StationPanel::new(Arc::clone(&running)),
            setup_open: false,
            rigctl: rigctl::RigctlServer::new(),
            n3fjp: n3fjp::N3fjpLink::new(),
            cw_decode_active,
            meter_poll_active,
            meters: MeterBallistics::new(),
            l_slider_ready: false,
            r_slider_ready: false,
            ignore_poll_until: Instant::now(),
            hover_freq: None,
            running,
        };
        if app.config.hamlib_enabled {
            app.start_rigctl();
        }
        if app.config.n3fjp_enabled {
            app.start_n3fjp();
        }
        app
    }

    /// (Re)start the Hamlib-compatible network server with the current settings.
    fn start_rigctl(&mut self) {
        self.rigctl.start(
            self.config.hamlib_port,
            self.config.hamlib_allow_lan,
            Arc::clone(&self.rig_state),
            self.serial_tx.clone(),
            Arc::clone(&self.running),
        );
    }

    /// Stop the network server first on exit so a keyed transmitter is released.
    fn shutdown_rigctl(&mut self) {
        self.rigctl.stop();
    }

    /// (Re)connect the N3FJP API link with the current settings.
    fn start_n3fjp(&mut self) {
        let host = self.config.n3fjp_host.clone();
        self.n3fjp.start(
            &host,
            self.config.n3fjp_port,
            Arc::clone(&self.rig_state),
            self.serial_tx.clone(),
            Arc::clone(&self.running),
        );
    }

    fn shutdown_n3fjp(&mut self) {
        self.n3fjp.stop();
    }

    /// Setup window: radio serial port, video source and the optional Hamlib server.
    fn show_setup_window(&mut self, ctx: &egui::Context) {
        if !self.setup_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Setup")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                // ---- Radio / video ----
                ui.label(egui::RichText::new("Radio and video").strong());
                egui::Grid::new("setup_radio_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Video source:");
                        egui::ComboBox::from_id_salt("vid_combo")
                            .width(70.0)
                            .selected_text(format!("{}", self.config.video_source))
                            .show_ui(ui, |ui| {
                                for &cam in &self.available_cameras {
                                    ui.selectable_value(
                                        &mut self.config.video_source,
                                        cam,
                                        format!("{}", cam),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label("Radio COM port:");
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("port_combo")
                                .width(90.0)
                                .selected_text(&self.config.comm_port)
                                .show_ui(ui, |ui| {
                                    for port in &self.available_ports {
                                        ui.selectable_value(
                                            &mut self.config.comm_port,
                                            port.clone(),
                                            port,
                                        );
                                    }
                                });
                            if ui.button("Rescan").clicked() {
                                self.available_ports = serialport::available_ports()
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|p| p.port_name)
                                    .collect();
                            }
                        });
                        ui.end_row();

                        ui.label("Baud rate:");
                        egui::ComboBox::from_id_salt("baud_combo")
                            .width(90.0)
                            .selected_text(format!("{}", self.config.comm_rate))
                            .show_ui(ui, |ui| {
                                for &rate in &[4800, 9600, 19200, 38400, 57600, 115200] {
                                    ui.selectable_value(
                                        &mut self.config.comm_rate,
                                        rate,
                                        format!("{}", rate),
                                    );
                                }
                            });
                        ui.end_row();
                    });
                ui.add_space(4.0);
                if ui.button("Apply & Save").clicked() {
                    self.config.save();
                    let _ = self.video_source_tx.send(self.config.video_source);
                    let _ = self.serial_tx.send(SerialCmd::Reconnect(
                        self.config.comm_port.clone(),
                        self.config.comm_rate,
                    ));
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                // ---- Hamlib-compatible network server ----
                ui.label(egui::RichText::new("Hamlib network server (optional)").strong());
                ui.label(
                    egui::RichText::new(
                        "Lets WSJT-X, N3FJP and other programs share the radio over TCP. \
                         This app keeps the only serial connection to the K3.",
                    )
                    .small()
                    .weak(),
                );
                ui.add_space(4.0);

                let mut enabled = self.rigctl.is_running();
                if ui
                    .checkbox(&mut enabled, "Enable Hamlib (rigctld-compatible) server")
                    .changed()
                {
                    self.config.hamlib_enabled = enabled;
                    if enabled {
                        self.start_rigctl();
                    } else {
                        self.shutdown_rigctl();
                    }
                    // stays unchecked (and shows the error) if the port could not be opened
                    self.config.hamlib_enabled = self.rigctl.is_running();
                    self.config.save();
                }

                ui.horizontal(|ui| {
                    ui.label("Port:");
                    ui.add(egui::DragValue::new(&mut self.config.hamlib_port).range(1024..=65535));
                    if ui
                        .checkbox(
                            &mut self.config.hamlib_allow_lan,
                            "Allow other computers on the network",
                        )
                        .changed()
                        && self.rigctl.is_running()
                    {
                        self.start_rigctl();
                        self.config.save();
                    }
                });
                if self.rigctl.is_running()
                    && ui.button("Apply port (restarts the server)").clicked()
                {
                    self.start_rigctl();
                    self.config.save();
                }

                ui.add_space(4.0);
                let status = self.rigctl.status();
                let ok = self.rigctl.is_running();
                let color = if ok {
                    egui::Color32::from_rgb(60, 190, 110)
                } else if status.starts_with("Cannot") {
                    egui::Color32::from_rgb(230, 70, 70)
                } else {
                    egui::Color32::GRAY
                };
                ui.horizontal(|ui| {
                    ui.colored_label(color, "●");
                    ui.label(format!(
                        "{}   |   clients: {}",
                        status,
                        self.rigctl.client_count()
                    ));
                });
                ui.label(
                    egui::RichText::new(format!(
                        "WSJT-X: Settings > Radio > Rig = \"Hamlib NET rigctl\", \
                         Network Server = 127.0.0.1:{}, PTT Method = CAT.",
                        self.config.hamlib_port
                    ))
                    .small()
                    .weak(),
                );

                ui.add_space(4.0);
                egui::CollapsingHeader::new("Activity log")
                    .default_open(false)
                    .show(ui, |ui| {
                        if ui.small_button("Clear").clicked() {
                            self.rigctl.clear_log();
                        }
                        egui::ScrollArea::vertical()
                            .max_height(140.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in self.rigctl.log_lines() {
                                    ui.label(egui::RichText::new(line).monospace().size(11.0));
                                }
                            });
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                // ---- N3FJP logger link (N3FJP TCP API) ----
                ui.label(egui::RichText::new("N3FJP logger link (optional)").strong());
                ui.label(
                    egui::RichText::new(
                        "Sends the K3's frequency and mode to N3FJP, and tunes VFO A when you \
                         click a spot in N3FJP. In N3FJP, check \"TCP API Enabled\" and leave \
                         its rig interface set to None.",
                    )
                    .small()
                    .weak(),
                );
                ui.add_space(4.0);

                let mut link_on = self.n3fjp.is_running();
                if ui.checkbox(&mut link_on, "Enable N3FJP link").changed() {
                    self.config.n3fjp_enabled = link_on;
                    if link_on {
                        self.start_n3fjp();
                    } else {
                        self.shutdown_n3fjp();
                    }
                    self.config.save();
                }
                ui.horizontal(|ui| {
                    ui.label("Host:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.config.n3fjp_host)
                            .desired_width(110.0),
                    );
                    ui.label("Port:");
                    ui.add(egui::DragValue::new(&mut self.config.n3fjp_port).range(1..=65535));
                });
                if self.n3fjp.is_running()
                    && ui.button("Apply host / port (reconnects)").clicked()
                {
                    self.start_n3fjp();
                    self.config.save();
                }

                ui.add_space(4.0);
                let n3_color = if self.n3fjp.is_connected() {
                    egui::Color32::from_rgb(60, 190, 110)
                } else if self.n3fjp.is_running() {
                    egui::Color32::from_rgb(230, 170, 40)
                } else {
                    egui::Color32::GRAY
                };
                ui.horizontal(|ui| {
                    ui.colored_label(n3_color, "●");
                    ui.label(self.n3fjp.status());
                });

                ui.add_space(4.0);
                egui::CollapsingHeader::new("N3FJP activity log")
                    .default_open(false)
                    .show(ui, |ui| {
                        if ui.small_button("Clear").clicked() {
                            self.n3fjp.clear_log();
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("n3fjp_log_scroll")
                            .max_height(140.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in self.n3fjp.log_lines() {
                                    ui.label(egui::RichText::new(line).monospace().size(11.0));
                                }
                            });
                    });
            });
        if !open {
            self.setup_open = false;
        }
    }

    fn apply_theme(ctx: &egui::Context, dark_mode: bool) {
        if dark_mode {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = egui::Color32::from_rgb(24, 26, 30);
            visuals.window_fill = egui::Color32::from_rgb(24, 26, 30);
            visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(44, 48, 56);
            visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(62, 68, 80);
            visuals.widgets.active.bg_fill = egui::Color32::from_rgb(0, 120, 215);
            ctx.set_visuals(visuals);
        } else {
            let mut visuals = egui::Visuals::light();
            visuals.panel_fill = egui::Color32::from_rgb(240, 243, 247);
            visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(222, 226, 233);
            visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(202, 209, 220);
            ctx.set_visuals(visuals);
        }
    }

    fn send_cat(&self, cmd: &str) {
        let _ = self.serial_tx.send(SerialCmd::Write(cmd.to_string()));
    }

    /// Never leave the transmitter keyed: if TUNE is on, drop back to receive.
    fn stop_tune_if_active(&mut self) {
        if self.tune_on {
            self.send_cat("RX;");
            self.tune_on = false;
            self.tune_seen_tx = false;
            // give the serial thread a moment to write it before it is shut down
            thread::sleep(Duration::from_millis(150));
        }
    }

    /// (band, mode) ids currently reported for a VFO.
    fn vfo_band_mode(&self, target: TuneTarget) -> (Option<u8>, Option<u8>) {
        match target {
            TuneTarget::A => (
                comms::band_id_of(&self.config.band),
                comms::mode_id_of(&self.config.mode),
            ),
            TuneTarget::B => (self.vfo_b_band, self.vfo_b_mode),
        }
    }

    /// "20 M  ·  USB" for the VFO cards and the pop-up.
    fn vfo_info_text(&self, target: TuneTarget) -> String {
        let (band, mode) = self.vfo_band_mode(target);
        format!(
            "{}  ·  {}",
            comms::band_name_of(band).unwrap_or("--"),
            comms::mode_name_of(mode).unwrap_or("--")
        )
    }

    /// Send the changes chosen in the pop-up. Order matters on the K3: band first, then
    /// frequency, then mode (the K3 recalls the last mode used on a band when the band changes).
    fn apply_vfo_change(&self, target: TuneTarget, ch: &VfoChange) {
        let mut cmds: Vec<SerialCmd> = Vec::new();
        let mut settle = false;
        match target {
            TuneTarget::A => {
                if let Some(b) = ch.band {
                    queue_cat(&mut cmds, &mut settle, format!("BN{:02};", b), true);
                }
                if let Some(f) = ch.freq {
                    queue_cat(&mut cmds, &mut settle, format!("FA000{:08};", f), true);
                }
                if let Some(m) = ch.mode {
                    queue_cat(&mut cmds, &mut settle, format!("MD{};", m), false);
                }
                queue_cat(&mut cmds, &mut settle, "FA;BN;MD;".to_string(), false);
            }
            TuneTarget::B => {
                // The K3 cannot set VFO B's band directly: it follows the frequency. A typed
                // frequency wins; otherwise a picked band moves B to a typical frequency in it.
                let freq = ch.freq.or(ch.band.map(comms::band_default_hz));
                if let Some(f) = freq {
                    queue_cat(&mut cmds, &mut settle, format!("FB000{:08};", f), true);
                }
                if let Some(m) = ch.mode {
                    queue_cat(&mut cmds, &mut settle, format!("MD${};", m), false);
                }
                queue_cat(&mut cmds, &mut settle, "FB;BN$;MD$;".to_string(), false);
            }
        }
        for c in cmds {
            let _ = self.serial_tx.send(c);
        }
    }

    /// Pop-up for a VFO: type a frequency (kHz), pick a band and/or a mode. OK (or Enter) applies
    /// whatever was set, Cancel (or Esc) skips.
    fn show_freq_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.freq_dialog.take() else {
            return;
        };
        let mut action = DialogAction::Keep;
        let mut submit = false;
        let current_info = format!(
            "{}  ·  {}",
            comms::band_name_of(dlg.current_band).unwrap_or("--"),
            comms::mode_name_of(dlg.current_mode).unwrap_or("--")
        );

        egui::Window::new(format!("{}: frequency, band and mode", dlg.target.label()))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "Current: {} MHz   {}",
                    widgets::format_freq(dlg.current_hz),
                    current_info
                ));
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label("Frequency:");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut dlg.text)
                            .desired_width(120.0)
                            .hint_text("e.g. 14074.5"),
                    );
                    ui.label("kHz  (optional)");
                    if dlg.first_frame {
                        resp.request_focus();
                        dlg.first_frame = false;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                });

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Band").strong());
                for row in comms::band_list().chunks(6) {
                    ui.horizontal(|ui| {
                        for &(name, id) in row {
                            let active = dlg.pending_band == Some(id);
                            let resp = widgets::pill_button_w(
                                ui,
                                name,
                                active,
                                64.0,
                                "Click to select (click again to clear)\nDouble-click to apply now",
                            );
                            if resp.double_clicked() {
                                // Double-click = select + OK, for speed
                                dlg.pending_band = Some(id);
                                submit = true;
                            } else if resp.clicked() {
                                dlg.pending_band = if active { None } else { Some(id) };
                            }
                        }
                    });
                }
                if dlg.target == TuneTarget::B {
                    ui.label(
                        egui::RichText::new(
                            "VFO B's band follows its frequency: a band pick moves B to a typical \
                             frequency in that band unless you type one above.",
                        )
                        .small()
                        .weak(),
                    );
                }

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Mode").strong());
                for row in comms::mode_list().chunks(4) {
                    ui.horizontal(|ui| {
                        for &(name, id) in row {
                            let active = dlg.pending_mode == Some(id);
                            let resp = widgets::pill_button_w(
                                ui,
                                name,
                                active,
                                64.0,
                                "Click to select (click again to clear)\nDouble-click to apply now",
                            );
                            if resp.double_clicked() {
                                // Double-click = select + OK, for speed
                                dlg.pending_mode = Some(id);
                                submit = true;
                            } else if resp.clicked() {
                                dlg.pending_mode = if active { None } else { Some(id) };
                            }
                        }
                    });
                }

                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Tip: double-click a band or mode to apply it right away.")
                        .small()
                        .weak(),
                );

                if let Some(err) = &dlg.error {
                    ui.add_space(4.0);
                    ui.colored_label(egui::Color32::from_rgb(230, 70, 70), err);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("   OK   ").clicked() {
                        submit = true;
                    }
                    if ui.button(" Cancel ").clicked() {
                        action = DialogAction::Cancel;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    action = DialogAction::Cancel;
                }
            });

        if submit {
            let typed = dlg.text.trim().to_string();
            let freq = if typed.is_empty() {
                Ok(None)
            } else {
                parse_khz(&typed).map(Some)
            };
            match freq {
                Ok(f) => {
                    if f.is_none() && dlg.pending_band.is_none() && dlg.pending_mode.is_none() {
                        action = DialogAction::Cancel; // nothing was set
                    } else {
                        action = DialogAction::Apply(VfoChange {
                            freq: f,
                            band: dlg.pending_band,
                            mode: dlg.pending_mode,
                        });
                    }
                }
                Err(msg) => dlg.error = Some(msg),
            }
        }

        match action {
            DialogAction::Apply(change) => self.apply_vfo_change(dlg.target, &change),
            DialogAction::Cancel => {}
            DialogAction::Keep => self.freq_dialog = Some(dlg),
        }
    }

    /// Sideband offset for the VFO the mouse is tuning: -1.5 kHz for USB/DATA, +1.5 kHz for
    /// LSB/DATA-R, 0 otherwise. VFO B uses its own mode; VFO A and the markers use VFO A's.
    fn mode_offset_hz(&self) -> i64 {
        let mode_name: &str =
            if self.active_marker == ActiveMarker::None && self.tune_target == TuneTarget::B {
                comms::mode_name_of(self.vfo_b_mode).unwrap_or("")
            } else {
                self.config.mode.as_str()
            };
        match mode_name {
            "USB" | "DATA" => -1_500,
            "LSB" | "DATA-R" => 1_500,
            _ => 0, // CW, CW-R, AM, FM
        }
    }

    /// CAT command that makes the mouse target (marker or selected VFO) go to `freq`.
    /// The P3 is centred on VFO A, so offsets are relative to VFO A either way; only the
    /// thing being set differs.
    /// Step a VFO up or down by one K3 tuning step for each mouse-wheel movement this frame
    /// (UP/DN for VFO A, UPB/DNB for VFO B), then read the new frequency back.
    fn wheel_tune_vfo(&self, ctx: &egui::Context, target: TuneTarget) {
        let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
        match (target, scroll_y > 0.0, scroll_y < 0.0) {
            (TuneTarget::A, true, _) => self.send_cat("UP3;FA;"),
            (TuneTarget::A, _, true) => self.send_cat("DN3;FA;"),
            (TuneTarget::B, true, _) => self.send_cat("UPB3;FB;"),
            (TuneTarget::B, _, true) => self.send_cat("DNB3;FB;"),
            _ => {}
        }
    }

    fn tune_cmd(&self, freq: i64) -> String {
        let freq = if self.active_marker == ActiveMarker::None {
            freq + PANADAPTER_VFO_TUNE_CORRECTION_HZ
        } else {
            freq
        };
        match self.active_marker {
            ActiveMarker::A => format!("#MFA 000{:08};", freq),
            ActiveMarker::B => format!("#MFB 000{:08};", freq),
            ActiveMarker::None => match self.tune_target {
                TuneTarget::A => format!("FA000{:08};FA;", freq),
                TuneTarget::B => format!("FB000{:08};FB;", freq),
            },
        }
    }
}

impl eframe::App for ElecraftP3App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Redraw cadence: the video thread wakes the UI for every new frame by itself.
        // Only the analog meters need smooth animation of their own; otherwise a slow
        // tick is enough to pick up rig state (mouse / keyboard input repaints at once).
        let tick_ms = if self.config.show_meters { 33 } else { 100 };
        ctx.request_repaint_after(Duration::from_millis(tick_ms));

        // Capture live window position & size so they persist reliably on exit
        ctx.input(|i| {
            if let Some(outer) = i.viewport().outer_rect {
                self.config.window_x = outer.min.x;
                self.config.window_y = outer.min.y;
            }
            if let Some(inner) = i.viewport().inner_rect {
                self.config.window_width = inner.width();
                self.config.window_height = inner.height();
            }
        });

        // 1. Ingest latest video frame & status
        let mut latest_frame = None;
        while let Ok(frame) = self.video_rx.try_recv() {
            latest_frame = Some(frame);
        }
        while let Ok(vst) = self.video_status_rx.try_recv() {
            self.video_connected = vst.connected;
            self.video_status_msg = vst.msg;
            if !vst.connected {
                self.video_texture = None;
            }
        }
        if let Some(frame) = latest_frame {
            let color_image = frame.image;
            match &mut self.video_texture {
                Some(tex) => tex.set(color_image, egui::TextureOptions::LINEAR),
                None => {
                    self.video_texture = Some(ctx.load_texture(
                        "p3_video",
                        color_image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }

        // 2. Sync polled rig state into UI controls
        let (freq, freq_b, split, connected, status_msg, is_tx, s_bars, pwr_bars, swr_val, cw_text) = {
            let mut state = self.rig_state.lock().unwrap();
            if Instant::now() >= self.ignore_poll_until {
                if let Some(bid) = state.band_id.take() {
                    if let Some((name, _)) = comms::band_list().iter().find(|&&(_, id)| id == bid) {
                        // Only a real band change invalidates the P3 sliders (per-band SCL/REF);
                        // the fast poll window that follows re-reads #SCL / #REF and re-arms them.
                        if self.config.band != *name {
                            self.config.band = name.to_string();
                            self.l_slider_ready = false;
                            self.r_slider_ready = false;
                        }
                    }
                }
                if let Some(mid) = state.mode_id.take() {
                    if let Some((name, _)) = comms::mode_list().iter().find(|&&(_, id)| id == mid) {
                        self.config.mode = name.to_string();
                    }
                }
                if let Some(span) = state.span_val.take() {
                    if let Some((label, scale_hz)) = PANADAPTER_SPANS
                        .iter()
                        .find(|option| option.2 == span)
                        .map(|option| (option.0, option.1))
                    {
                        self.active_span_label = label.to_string();
                        self.span_hz = scale_hz;
                    }
                }
                if let Some(scl) = state.scale_val.take() {
                    self.config.scale_slider = scl.clamp(10.0, 80.0);
                    self.l_slider_ready = true;
                }
                if let Some(rf) = state.ref_val.take() {
                    self.config.ref_slider = rf.clamp(-170.0, 10.0);
                    self.r_slider_ready = true;
                }
            }
            self.vfo_b_band = state.band_b;
            self.vfo_b_mode = state.mode_b;
            self.sub_on = state.sub_on;
            (
                state.frequency,
                state.frequency_b,
                state.is_split(),
                state.connected,
                state.status_msg.clone(),
                state.is_tx,
                state.s_meter_bars,
                state.pwr_bars,
                state.swr_val,
                state.cw_text.clone(),
            )
        };

        // 3. Update Meter Ballistics & Peak Hold (matching K3 Triple Meter logic)
        let readings = self.meters.update(is_tx, s_bars, pwr_bars, swr_val);

        // If TUNE was ended at the radio, un-highlight the button (only once TX has been seen)
        if self.tune_on {
            if is_tx {
                self.tune_seen_tx = true;
            } else if self.tune_seen_tx {
                self.tune_on = false;
                self.tune_seen_tx = false;
            }
        }

        // 4. Top Header: VFO A / VFO B cards (click one to choose which VFO the mouse
        //    tunes), TX/RX badge, and the A/B, A=B, SPLIT, SPOT controls
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            let dark = self.config.dark_mode;
            ui.add_space(6.0);

            // Row 1: [VFO A] [two rows of buttons] [VFO B], centred in the bar
            let row_size = egui::vec2(ui.available_width(), widgets::VFO_CARD_H);
            ui.allocate_ui_with_layout(
                row_size,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // Centre the whole group: 2 cards + a 3-button-wide column + 2 outer gaps
                    let gap = ui.spacing().item_spacing.x;
                    let group_w = 2.0 * widgets::VFO_CARD_W + 3.0 * widgets::PILL_W + 4.0 * gap;
                    ui.add_space(((ui.available_width() - group_w) / 2.0).max(0.0));

                    // In split, VFO A is the receive VFO and VFO B is the transmit VFO
                    let a_role = if split {
                        Some(("RX", widgets::RX_COLOR))
                    } else {
                        None
                    };
                    let b_role = if split {
                        Some(("TX", widgets::TX_COLOR))
                    } else {
                        None
                    };

                    let a_info = self.vfo_info_text(TuneTarget::A);
                    let b_info = self.vfo_info_text(TuneTarget::B);
                    let a_resp = widgets::vfo_card(
                        ui,
                        dark,
                        "A",
                        freq,
                        self.tune_target == TuneTarget::A,
                        a_role,
                        &a_info,
                    );
                    if a_resp.clicked() {
                        self.tune_target = TuneTarget::A;
                    }
                    if a_resp.double_clicked() {
                        let (band, mode) = self.vfo_band_mode(TuneTarget::A);
                        self.freq_dialog = Some(FreqDialog::new(TuneTarget::A, freq, band, mode));
                    }
                    // Mouse wheel over the card tunes VFO A directly
                    if a_resp.hovered() {
                        self.wheel_tune_vfo(ctx, TuneTarget::A);
                    }

                    // Two rows of buttons between the VFO cards
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;

                        // Row 1: A/B, A=B, SPLIT
                        ui.horizontal(|ui| {
                            if widgets::pill_button(ui, "A/B", false, "Swap VFO A and VFO B")
                                .clicked()
                            {
                                self.send_cat("SWT11;FA;FB;");
                            }
                            if widgets::pill_button(ui, "A=B", false, "Copy VFO A to VFO B")
                                .clicked()
                            {
                                self.send_cat("SWT13;FA;FB;");
                            }
                            if widgets::pill_button(
                                ui,
                                "SPLIT",
                                split,
                                "Toggle split (receive on VFO A, transmit on VFO B)",
                            )
                            .clicked()
                            {
                                self.send_cat("SWH13;FT;FR;");
                            }
                        });

                        // Row 2: SPOT, TUNE, SUB
                        ui.horizontal(|ui| {
                            if widgets::pill_button(ui, "SPOT", false, "Spot tone (SPOT)").clicked()
                            {
                                self.send_cat("SWT42;");
                            }
                            // TUNE is press-and-hold on the K3; here it is click-on / click-off.
                            // It transmits a carrier at the PWR-knob level while on.
                            if widgets::pill_button_colored(
                                ui,
                                "TUNE",
                                self.tune_on,
                                widgets::TX_COLOR,
                                "Click to start TUNE (transmits a carrier), click again to stop",
                            )
                            .clicked()
                            {
                                if self.tune_on {
                                    self.send_cat("RX;");
                                    self.tune_on = false;
                                } else {
                                    self.send_cat("SWH16;");
                                    self.tune_on = true;
                                }
                                self.tune_seen_tx = false;
                            }
                            // Sub receiver on/off (needs the KRX3 sub receiver in the K3)
                            if widgets::pill_button(
                                ui,
                                "SUB",
                                self.sub_on,
                                "Sub receiver on/off (requires the K3 sub receiver)",
                            )
                            .clicked()
                            {
                                self.send_cat(if self.sub_on { "SB0;SB;" } else { "SB1;SB;" });
                            }
                        });
                    });

                    let b_resp = widgets::vfo_card(
                        ui,
                        dark,
                        "B",
                        freq_b,
                        self.tune_target == TuneTarget::B,
                        b_role,
                        &b_info,
                    );
                    if b_resp.clicked() {
                        self.tune_target = TuneTarget::B;
                    }
                    if b_resp.double_clicked() {
                        let (band, mode) = self.vfo_band_mode(TuneTarget::B);
                        self.freq_dialog = Some(FreqDialog::new(TuneTarget::B, freq_b, band, mode));
                    }
                    // Mouse wheel over the card tunes VFO B directly
                    if b_resp.hovered() {
                        self.wheel_tune_vfo(ctx, TuneTarget::B);
                    }
                },
            );

            ui.add_space(2.0);

            // Row 2: what the mouse is tuning, cursor readout, and view toggles
            ui.horizontal(|ui| {
                // TX / RX Indicator Badge
                let (badge_txt, badge_bg) = if is_tx {
                    (" TX ", egui::Color32::from_rgb(210, 45, 45))
                } else {
                    (" RX ", egui::Color32::from_rgb(45, 135, 75))
                };
                ui.label(
                    egui::RichText::new(badge_txt)
                        .strong()
                        .monospace()
                        .size(14.0)
                        .color(egui::Color32::WHITE)
                        .background_color(badge_bg),
                );
                ui.separator();

                let (tgt_label, tgt_color) = match self.active_marker {
                    ActiveMarker::A => ("MKR A", TuneTarget::A.ui_color(dark)),
                    ActiveMarker::B => ("MKR B", TuneTarget::A.ui_color(dark)),
                    ActiveMarker::None => {
                        (self.tune_target.label(), self.tune_target.ui_color(dark))
                    }
                };
                ui.label(
                    egui::RichText::new(format!(
                        "Mouse tunes: {} (click / drag / scroll)",
                        tgt_label
                    ))
                    .small()
                    .strong()
                    .color(tgt_color),
                );

                if let Some(h_freq) = self.hover_freq {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!("Cursor: {}", widgets::format_freq(h_freq)))
                            .monospace()
                            .weak(),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_btn = if self.config.dark_mode {
                        "☀ Light"
                    } else {
                        "🌙 Dark"
                    };
                    if ui.button(theme_btn).clicked() {
                        self.config.dark_mode = !self.config.dark_mode;
                        Self::apply_theme(ctx, self.config.dark_mode);
                        self.config.save();
                    }

                    if ui
                        .checkbox(&mut self.config.stay_on_top, "Stay on Top")
                        .changed()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                            if self.config.stay_on_top {
                                egui::WindowLevel::AlwaysOnTop
                            } else {
                                egui::WindowLevel::Normal
                            },
                        ));
                        self.config.save();
                    }

                    if ui
                        .checkbox(&mut self.config.show_meters, "K3 Meters")
                        .changed()
                    {
                        self.meter_poll_active
                            .store(self.config.show_meters, Ordering::Relaxed);
                        self.config.save();
                    }

                    if ui
                        .selectable_label(self.station.is_open(), " Antennas ")
                        .on_hover_text("WR9R antenna selector and KAT500 tuner (pop-out window)")
                        .clicked()
                    {
                        self.station.toggle();
                    }
                });
            });
            ui.add_space(4.0);
        });

        // 5. Bottom Control Deck: Triple Analog Meters, CW Decode Bar, & Rig Controls
        egui::TopBottomPanel::bottom("control_deck").show(ctx, |ui| {
            ui.add_space(6.0);

            // Optional K3 Triple Analog Meter Row
            if self.config.show_meters {
                meters::draw_meter_row(ui, self.config.dark_mode, &self.meters, &readings);
                ui.add_space(4.0);
            }

            // CW / Data Text Decode Ticker Bar (TB; Command) — strictly bounded inside window width
            ui.horizontal(|ui| {
                let cw_btn = ui.selectable_label(self.config.cw_decode_enabled, "CW Decode");
                if cw_btn.clicked() {
                    self.config.cw_decode_enabled = !self.config.cw_decode_enabled;
                    self.cw_decode_active
                        .store(self.config.cw_decode_enabled, Ordering::SeqCst);
                    if self.config.cw_decode_enabled {
                        // Drain stale K3 buffer on activation
                        self.send_cat("TT0;TB;");
                    } else {
                        // Disable unsolicited K3 terminal streaming (TT0;) when toggled off
                        self.send_cat("TT0;");
                    }
                    self.config.save();
                }

                let clear_btn_width = 52.0;
                let spacing = ui.spacing().item_spacing.x;
                let frame_h_margin = 8.0; // 8.0 left + 8.0 right = 16.0 total

                // Account for the Clear button, spacing before it, and the frame's left/right inner margins
                let ticker_width =
                    (ui.available_width() - clear_btn_width - spacing - (frame_h_margin * 2.0))
                        .max(100.0);

                let ticker_bg = if self.config.dark_mode {
                    egui::Color32::from_rgb(16, 18, 22)
                } else {
                    egui::Color32::from_rgb(230, 234, 240)
                };
                let ticker_fg = if !self.config.cw_decode_enabled {
                    egui::Color32::GRAY
                } else if self.config.dark_mode {
                    egui::Color32::from_rgb(110, 235, 150)
                } else {
                    egui::Color32::from_rgb(15, 100, 45)
                };

                // Dynamically trim tail characters to fit available pixel width (~7.5 px/char)
                let max_chars = (ticker_width / 7.5).max(12.0) as usize;
                let display_cw = if !self.config.cw_decode_enabled && cw_text.is_empty() {
                    "CW / Data text decode OFF".to_string()
                } else if cw_text.is_empty() {
                    "Waiting for decoded CW/Data text (TB;)...".to_string()
                } else {
                    let char_count = cw_text.chars().count();
                    if char_count > max_chars {
                        cw_text.chars().skip(char_count - max_chars).collect()
                    } else {
                        cw_text
                    }
                };

                egui::Frame::none()
                    .fill(ticker_bg)
                    .rounding(4.0)
                    .inner_margin(egui::Margin::symmetric(frame_h_margin, 5.0))
                    .show(ui, |ui| {
                        ui.set_width(ticker_width);
                        ui.set_max_width(ticker_width);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(display_cw)
                                    .monospace()
                                    .size(12.5)
                                    .color(ticker_fg),
                            )
                            .truncate(),
                        );
                    });

                if ui
                    .add_sized([clear_btn_width, 22.0], egui::Button::new("Clear"))
                    .clicked()
                {
                    if let Ok(mut st) = self.rig_state.lock() {
                        st.cw_text.clear();
                    }
                }
            });

            ui.separator();

            // Row 1: Setup button, status lights & Exit
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(self.setup_open, "  Setup...  ")
                    .on_hover_text("Radio COM port, video source and the Hamlib network server")
                    .clicked()
                {
                    self.setup_open = !self.setup_open;
                }
                ui.label(
                    egui::RichText::new(format!(
                        "COM {} @ {}",
                        self.config.comm_port, self.config.comm_rate
                    ))
                    .small()
                    .weak(),
                );
                if self.rigctl.is_running() {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!(
                            "Hamlib :{}  ({} client{})",
                            self.config.hamlib_port,
                            self.rigctl.client_count(),
                            if self.rigctl.client_count() == 1 {
                                ""
                            } else {
                                "s"
                            }
                        ))
                        .small()
                        .color(egui::Color32::from_rgb(60, 190, 110)),
                    );
                }
                if self.n3fjp.is_running() {
                    ui.separator();
                    let (text, color) = if self.n3fjp.is_connected() {
                        ("N3FJP linked", egui::Color32::from_rgb(60, 190, 110))
                    } else {
                        ("N3FJP waiting", egui::Color32::from_rgb(230, 170, 40))
                    };
                    ui.label(egui::RichText::new(text).small().color(color))
                        .on_hover_text(self.n3fjp.status());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Exit").clicked() {
                        self.config.save();
                        self.stop_tune_if_active();
                        self.shutdown_rigctl();
                        self.shutdown_n3fjp();
                        self.running.store(false, Ordering::SeqCst);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }

                    // CAT status indicator
                    let cat_dot = if connected {
                        egui::Color32::from_rgb(50, 205, 50)
                    } else {
                        egui::Color32::from_rgb(220, 60, 60)
                    };
                    ui.label(egui::RichText::new(&status_msg).small().weak());
                    ui.colored_label(cat_dot, "●");

                    ui.separator();

                    // Video capture status indicator
                    let vid_dot = if self.video_connected {
                        egui::Color32::from_rgb(50, 205, 50)
                    } else {
                        egui::Color32::from_rgb(230, 150, 40)
                    };
                    ui.label(egui::RichText::new(&self.video_status_msg).small().weak());
                    ui.colored_label(vid_dot, "●");
                });
            });

            ui.separator();

            // Row 2: Span Controls
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("SPAN:").strong());
                for (label, scale_val, _, cat) in PANADAPTER_SPANS {
                    let selected = self.active_span_label == label;
                    if ui
                        .selectable_label(selected, format!("  {}  ", label))
                        .clicked()
                    {
                        self.active_span_label = label.to_string();
                        self.span_hz = scale_val;
                        self.send_cat(cat);
                    }
                }
            });

            // Row 3: Marker Controls
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("MKR: ").strong());
                if ui
                    .selectable_label(self.active_marker == ActiveMarker::A, " MKR A ")
                    .clicked()
                {
                    self.active_marker = ActiveMarker::A;
                    self.send_cat("#MKA1;#MKB0;");
                }
                if ui
                    .selectable_label(self.active_marker == ActiveMarker::B, " MKR B ")
                    .clicked()
                {
                    self.active_marker = ActiveMarker::B;
                    self.send_cat("#MKA0;#MKB1;");
                }
                if ui.button("  QSY  ").clicked() {
                    self.send_cat("#QSY1;");
                }
                if ui
                    .selectable_label(self.active_marker == ActiveMarker::None, " MKR OFF ")
                    .clicked()
                {
                    self.active_marker = ActiveMarker::None;
                    self.send_cat("#MKA0;#MKB0;#QSY0;");
                }
            });

            ui.add_space(4.0);
        });

        // 6. Left Panel: RF Scale Slider (10 to 80 dB)
        egui::SidePanel::left("left_slider_panel")
            .resizable(false)
            .exact_width(54.0)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("SCALE").small().strong());
                    ui.label(
                        egui::RichText::new(format!("{:.0}", self.config.scale_slider)).small(),
                    );
                    let slider_height = (ui.available_height() - 16.0).max(80.0);
                    ui.spacing_mut().slider_width = slider_height;
                    let resp = ui.add(
                        egui::Slider::new(&mut self.config.scale_slider, 10.0..=80.0)
                            .vertical()
                            .show_value(false),
                    );
                    if resp.changed() && self.l_slider_ready {
                        self.ignore_poll_until = Instant::now() + Duration::from_millis(450);
                        let val = self.config.scale_slider.round() as i32;
                        self.send_cat(&format!("#SCL{:03};", val));
                    }
                });
            });

        // 7. Right Panel: RF Reference Level Slider (-170 to +10 dBm)
        egui::SidePanel::right("right_slider_panel")
            .resizable(false)
            .exact_width(58.0)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("REF").small().strong());
                    ui.label(egui::RichText::new(format!("{:.0}", self.config.ref_slider)).small());
                    let slider_height = (ui.available_height() - 16.0).max(80.0);
                    ui.spacing_mut().slider_width = slider_height;
                    let resp = ui.add(
                        egui::Slider::new(&mut self.config.ref_slider, -170.0..=10.0)
                            .vertical()
                            .show_value(false),
                    );
                    if resp.changed() && self.r_slider_ready {
                        self.ignore_poll_until = Instant::now() + Duration::from_millis(450);
                        let val = self.config.ref_slider.round() as i32;
                        self.send_cat(&format!("#REF{:03};", val));
                    }
                });
            });

        // 8. Central Panel: Interactive P3 Panadapter Display
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                let avail = ui.available_size();
                let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());

                if let Some(tex) = &self.video_texture {
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Waiting for P3 SVGA Video Feed...",
                        egui::FontId::proportional(16.0),
                        egui::Color32::GRAY,
                    );
                }

                if response.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                }

                if let Some(pos) = response.hover_pos() {
                    let widget_width = rect.width().max(1.0);
                    let center_x = rect.center().x;
                    let scale_per_pixel = (self.span_hz as f32) / widget_width;
                    let offset = (scale_per_pixel * (pos.x - center_x)) as i64 * 2;

                    let mode_offset_hz = self.mode_offset_hz();

                    // While dragging, use the centre frequency frozen at drag start
                    let center_freq = self.drag_anchor.unwrap_or(freq);
                    let target_freq = center_freq + offset + mode_offset_hz;
                    self.hover_freq = Some(target_freq);

                    // 1. Draw the vertical cursor line, coloured by what the mouse will set
                    //    (yellow = VFO A / markers, magenta = VFO B)
                    let (target_tag, overlay_col) = match self.active_marker {
                        ActiveMarker::A => ("MKR A", TuneTarget::A.overlay_color()),
                        ActiveMarker::B => ("MKR B", TuneTarget::A.overlay_color()),
                        ActiveMarker::None => {
                            (self.tune_target.label(), self.tune_target.overlay_color())
                        }
                    };
                    ui.painter().line_segment(
                        [
                            egui::pos2(pos.x, rect.top()),
                            egui::pos2(pos.x, rect.bottom()),
                        ],
                        egui::Stroke::new(
                            1.0_f32,
                            egui::Color32::from_rgba_unmultiplied(
                                overlay_col.r(),
                                overlay_col.g(),
                                overlay_col.b(),
                                110,
                            ),
                        ),
                    );

                    // 2. Format target destination + frequency readout
                    let tm = target_freq / 1_000_000;
                    let tk = (target_freq % 1_000_000) / 1_000;
                    let th = target_freq % 1_000;
                    let freq_label = format!("{}: {:02}.{:03}.{:03}", target_tag, tm, tk, th);

                    // 3. Flip label to the left of the line if near the right edge
                    let near_right_edge = pos.x > rect.right() - 155.0;
                    let (text_pos, align) = if near_right_edge {
                        (
                            egui::pos2(pos.x - 6.0, pos.y - 10.0),
                            egui::Align2::RIGHT_BOTTOM,
                        )
                    } else {
                        (
                            egui::pos2(pos.x + 6.0, pos.y - 10.0),
                            egui::Align2::LEFT_BOTTOM,
                        )
                    };

                    // Clamp Y so the label stays visible near the top of the panadapter
                    let clamped_y = text_pos.y.max(rect.top() + 24.0);
                    let draw_pos = egui::pos2(text_pos.x, clamped_y);

                    let font_id = egui::FontId::monospace(13.0);
                    let galley = ui
                        .painter()
                        .layout_no_wrap(freq_label, font_id, overlay_col);

                    // 4. Draw a semi-transparent dark pill behind the text for contrast
                    let text_rect = align.anchor_size(draw_pos, galley.size());
                    let bg_rect = text_rect.expand2(egui::vec2(6.0, 3.0));
                    ui.painter().rect_filled(
                        bg_rect,
                        3.0,
                        egui::Color32::from_rgba_unmultiplied(15, 17, 22, 210),
                    );
                    ui.painter()
                        .galley(text_rect.min, galley, egui::Color32::WHITE);

                    if response.clicked() {
                        let cmd = self.tune_cmd(target_freq);
                        self.send_cat(&cmd);
                    }
                } else {
                    self.hover_freq = None;
                }

                // Click-and-drag tuning: hold the left button and move; the selected VFO
                // (or marker) follows the pointer. Throttled to ~25 updates/s, with a final
                // exact update on release.
                if response.drag_started_by(egui::PointerButton::Primary) {
                    // The P3 re-centres on VFO A as it moves, so freeze the centre
                    // frequency for the whole drag to avoid a feedback loop.
                    self.drag_anchor = Some(freq);
                    self.drag_wanted = None;
                    self.drag_last_freq = None;
                }
                if let Some(anchor) = self.drag_anchor {
                    if response.dragged_by(egui::PointerButton::Primary) {
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        if let Some(pos) = response.interact_pointer_pos() {
                            let x = pos.x.clamp(rect.left(), rect.right());
                            let scale_per_pixel = (self.span_hz as f32) / rect.width().max(1.0);
                            let offset = (scale_per_pixel * (x - rect.center().x)) as i64 * 2;
                            let f = (anchor + offset + self.mode_offset_hz()).max(0);
                            self.drag_wanted = Some(f);
                            if self.drag_last_freq != Some(f)
                                && self.drag_last_send.elapsed() >= Duration::from_millis(40)
                            {
                                self.send_cat(&self.tune_cmd(f));
                                self.drag_last_freq = Some(f);
                                self.drag_last_send = Instant::now();
                            }
                        }
                    } else {
                        // Released: make sure the final position is sent exactly
                        if let Some(f) = self.drag_wanted {
                            if self.drag_last_freq != Some(f) {
                                self.send_cat(&self.tune_cmd(f));
                            }
                        }
                        self.drag_anchor = None;
                        self.drag_wanted = None;
                        self.drag_last_freq = None;
                    }
                }

                if response.hovered() {
                    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
                    match (self.tune_target, scroll_y > 0.0, scroll_y < 0.0) {
                        (TuneTarget::A, true, _) => self.send_cat("UP3;FA;"),
                        (TuneTarget::A, _, true) => self.send_cat("DN3;FA;"),
                        (TuneTarget::B, true, _) => self.send_cat("UPB3;FB;"),
                        (TuneTarget::B, _, true) => self.send_cat("DNB3;FB;"),
                        _ => {}
                    }
                }
            });

        // 9a. Station pop-out window (WR9R antenna switch + KAT500)
        self.station.show(ctx, self.config.dark_mode);
        // Keep CAT polling fast while the KAT500 tunes, so TX / power / SWR show at once.
        if self.station.is_tuning() {
            let _ = self.serial_tx.send(SerialCmd::Wake);
        }

        // 9b. Setup window (serial / video settings, Hamlib server)
        self.show_setup_window(ctx);

        // 9c. Frequency entry pop-up (drawn last so it sits on top of the panels)
        if self.freq_dialog.is_some() {
            self.show_freq_dialog(ctx);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_tune_if_active();
        self.shutdown_rigctl();
        self.shutdown_n3fjp();
        self.running.store(false, Ordering::SeqCst);
        self.config.save();
    }
}

fn load_window_icon() -> Option<egui::IconData> {
    let ico_bytes = include_bytes!("../wr9r.ico");
    let img = image::load_from_memory(ico_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let config = AppConfig::load();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([
            config.window_width.max(840.0),
            config.window_height.max(580.0),
        ])
        .with_position([config.window_x, config.window_y])
        .with_min_inner_size([840.0, 580.0]);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        &format!("Elecraft K3/P3 {}", VERSION),
        options,
        Box::new(|cc| Ok(Box::new(ElecraftP3App::new(cc, config)))),
    )
}
