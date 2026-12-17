//! K3 triple-meter support: ballistics (smoothing / peak hold) and analog meter drawing.

use eframe::egui;
use std::{f32::consts::PI, time::Instant};

// Calibration & Meter Constants (matching K3 Triple Meter script)
/// Power meter full scale: K3 (with KPA3) and KX3.
pub const K3_FULL_SCALE_W: f32 = 120.0;
pub const KX3_FULL_SCALE_W: f32 = 15.0;
/// The same on 2 m / 70 cm (K144XV: up to 10 W; KX3-2M: about 3 W).
pub const K3_VHF_FULL_SCALE_W: f32 = 12.0;
pub const KX3_VHF_FULL_SCALE_W: f32 = 4.0;
pub const PEAK_HOLD_TIME: f32 = 1.2;
pub const DECAY_RATE: f32 = 1.0;
pub const TX_DEBOUNCE_TIME: f32 = 0.250;
pub const FILTER_ALPHA_PWR: f32 = 0.90;
pub const FILTER_ALPHA_SWR: f32 = 0.70;

/// Values ready to be drawn by the meter row.
pub struct MeterReadings {
    pub s_ratio: f32,
    pub s_txt: String,
    pub pwr_ratio: f32,
    pub swr_ratio: f32,
    pub swr_txt: String,
}

/// Meter smoothing & peak-hold ballistics state.
pub struct MeterBallistics {
    pub last_tx_time: Option<Instant>,
    pub peak_power_watts: f32,
    pub peak_time_updated: Instant,
    pub smooth_swr: f32,
    /// Smoothed transmit power in watts
    pub smooth_pwr_watts: f32,
    /// Power meter full scale in watts (K3_FULL_SCALE_W / KX3_FULL_SCALE_W)
    pub full_scale_w: f32,
    /// Time of the previous update; the ballistics are tuned in 60 fps "frames",
    /// scaled by real elapsed time so they behave the same at any redraw rate.
    last_update: Instant,
}

impl Default for MeterBallistics {
    fn default() -> Self {
        Self::new()
    }
}

impl MeterBallistics {
    pub fn new() -> Self {
        Self {
            last_tx_time: None,
            peak_power_watts: 0.0,
            peak_time_updated: Instant::now(),
            smooth_swr: 1.0,
            smooth_pwr_watts: 0.0,
            full_scale_w: K3_FULL_SCALE_W,
            last_update: Instant::now(),
        }
    }

    /// Feed the latest raw rig readings and get back display-ready values
    /// (matching the K3 Triple Meter logic).
    pub fn update(
        &mut self,
        is_tx: bool,
        s_bars: f32,
        pwr_watts: f32,
        swr_val: f32,
    ) -> MeterReadings {
        let now = Instant::now();
        // Number of 60 fps frames that have elapsed (capped so a stall doesn't jump the needles)
        let k = (now.duration_since(self.last_update).as_secs_f32() * 60.0).clamp(0.0, 10.0);
        self.last_update = now;
        // Per-frame filter alpha converted to the elapsed time
        let alpha_pwr = 1.0 - (1.0 - FILTER_ALPHA_PWR).powf(k);
        let alpha_swr = 1.0 - (1.0 - FILTER_ALPHA_SWR).powf(k);
        if is_tx {
            self.last_tx_time = Some(now);
            self.smooth_pwr_watts =
                (alpha_pwr * pwr_watts) + ((1.0 - alpha_pwr) * self.smooth_pwr_watts);
            self.smooth_swr = (alpha_swr * swr_val) + ((1.0 - alpha_swr) * self.smooth_swr);
        } else {
            self.smooth_pwr_watts = 0.0;
        }

        let in_tx_window = is_tx
            || self
                .last_tx_time
                .map(|t| now.duration_since(t).as_secs_f32() < TX_DEBOUNCE_TIME)
                .unwrap_or(false);

        let (s_ratio, s_txt) = if !in_tx_window {
            let sr = s_bars / 21.0;
            let st = if s_bars <= 9.0 {
                format!("S{}", s_bars.round() as i32)
            } else {
                format!("S9+{}dB", ((s_bars - 9.0) * 5.0).round() as i32)
            };
            self.peak_power_watts = (self.peak_power_watts - (DECAY_RATE * 0.4 * k)).max(0.0);
            (sr, st)
        } else {
            let instant_watts = self.smooth_pwr_watts;
            if instant_watts > self.peak_power_watts {
                self.peak_power_watts = instant_watts;
                self.peak_time_updated = now;
            } else if now.duration_since(self.peak_time_updated).as_secs_f32() > PEAK_HOLD_TIME {
                self.peak_power_watts = (self.peak_power_watts - (DECAY_RATE * 0.25 * k)).max(0.0);
            }
            (0.0, "S0".to_string())
        };

        let pwr_ratio = self.peak_power_watts / self.full_scale_w;

        let swr_c = self.smooth_swr.clamp(1.0, 5.0);
        let swr_ratio = if swr_c > 1.0 {
            swr_c.ln() / 5.0_f32.ln()
        } else {
            0.0
        };
        let swr_txt = if self.smooth_swr > 1.0 {
            format!("{:.1}", self.smooth_swr)
        } else {
            "1.0".to_string()
        };

        MeterReadings {
            s_ratio,
            s_txt,
            pwr_ratio,
            swr_ratio,
            swr_txt,
        }
    }
}

/// Standard height of a meter card in the bottom deck.
pub const METER_HEIGHT: f32 = 126.0;

/// Draws the S-meter / Power / SWR triple analog meter row.
pub fn draw_meter_row(
    ui: &mut egui::Ui,
    dark: bool,
    ballistics: &MeterBallistics,
    readings: &MeterReadings,
) {
    draw_meter_row_sized(ui, dark, ballistics, readings, METER_HEIGHT);
}

/// The meter row at any card height; the dials scale up (or down) with it, limited by
/// the width of each column.
pub fn draw_meter_row_sized(
    ui: &mut egui::Ui,
    dark: bool,
    ballistics: &MeterBallistics,
    readings: &MeterReadings,
    height: f32,
) {
    let normal_readout = if dark {
        egui::Color32::from_rgb(80, 235, 120)
    } else {
        egui::Color32::from_rgb(0, 125, 50)
    };
    let alert_readout = egui::Color32::from_rgb(235, 65, 65);

    ui.columns(3, |cols| {
        // S-Meter
        let s_ticks = [
            (0.0 / 21.0, "0", false),
            (1.0 / 21.0, "1", false),
            (3.0 / 21.0, "3", false),
            (5.0 / 21.0, "5", false),
            (7.0 / 21.0, "7", false),
            (9.0 / 21.0, "9", false),
            (11.2 / 21.0, "+20", true),
            (15.2 / 21.0, "+40", true),
            (19.2 / 21.0, "+60", true),
        ];
        draw_analog_meter(
            height,
            &mut cols[0],
            dark,
            "S-METER",
            &readings.s_txt,
            normal_readout,
            readings.s_ratio,
            &s_ticks,
        );

        // Power Meter
        // Ticks at quarters of full scale (0-30-60-90-120 W on the K3, 0-5-10-15 W on the KX3)
        let fs = ballistics.full_scale_w;
        let step = if fs == KX3_FULL_SCALE_W { 5.0 } else { fs / 4.0 };
        let p_labels: Vec<(f32, String)> = (0..)
            .map(|i| i as f32 * step)
            .take_while(|w| *w <= fs + 0.01)
            .map(|w| (w / fs, format!("{}", w.round() as i32)))
            .collect();
        let p_ticks: Vec<(f32, &str, bool)> =
            p_labels.iter().map(|(r, t)| (*r, t.as_str(), false)).collect();
        draw_analog_meter(
            height,
            &mut cols[1],
            dark,
            "POWER (PEAK)",
            &format!("{:.1} W", ballistics.peak_power_watts),
            normal_readout,
            readings.pwr_ratio,
            &p_ticks,
        );

        // SWR Meter
        let ln5 = 5.0_f32.ln();
        let swr_ticks = [
            (0.0, "1.0", false),
            (1.5_f32.ln() / ln5, "1.5", false),
            (2.0_f32.ln() / ln5, "2.0", false),
            (3.0_f32.ln() / ln5, "3.0", true),
            (4.0_f32.ln() / ln5, "4.0", true),
            (1.0, "5.0", true),
        ];
        let swr_col = if ballistics.smooth_swr > 2.0 {
            alert_readout
        } else {
            normal_readout
        };
        draw_analog_meter(
            height,
            &mut cols[2],
            dark,
            "SWR",
            &readings.swr_txt,
            swr_col,
            readings.swr_ratio,
            &swr_ticks,
        );
    });
}

// --- ANALOG METER RENDERING (Consistent Light/Dark Vector Style) ---
#[allow(clippy::too_many_arguments)]
pub fn draw_analog_meter(
    height: f32,
    ui: &mut egui::Ui,
    dark: bool,
    title: &str,
    readout: &str,
    readout_color: egui::Color32,
    ratio: f32,
    ticks: &[(f32, &str, bool)],
) {
    let desired_size = egui::vec2(ui.available_width(), height);
    let (rect, _resp) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let painter = ui.painter();
    // Geometry is laid out for a 126 px card ~170 px wide; scale it to fit this card,
    // and centre the dial vertically when the width is what limits it.
    let sc = (height / METER_HEIGHT).min(rect.width() / 170.0).max(0.3);
    let y0 = rect.top() + (height - METER_HEIGHT * sc) / 2.0;

    // Meter Card Background & Bezel
    let bg = if dark {
        egui::Color32::from_rgb(31, 34, 40)
    } else {
        egui::Color32::from_rgb(252, 253, 255)
    };
    let border = if dark {
        egui::Color32::from_rgb(56, 61, 71)
    } else {
        egui::Color32::from_rgb(198, 205, 216)
    };
    painter.rect(rect, 8.0, bg, egui::Stroke::new(1.0_f32, border));

    let cx = rect.center().x;
    let cy = y0 + 88.0 * sc;
    let r = 64.0_f32 * sc;

    let arc_color = if dark {
        egui::Color32::from_rgb(215, 222, 232)
    } else {
        egui::Color32::from_rgb(55, 62, 74)
    };
    let label_color = if dark {
        egui::Color32::from_rgb(165, 174, 188)
    } else {
        egui::Color32::from_rgb(90, 98, 112)
    };

    // Draw Scale Arc (150 deg to 30 deg)
    let segments = 36;
    let mut arc_pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let deg = 150.0 - t * 120.0;
        let rad = deg * PI / 180.0;
        arc_pts.push(egui::pos2(cx + r * rad.cos(), cy - r * rad.sin()));
    }
    painter.add(egui::Shape::line(
        arc_pts,
        egui::Stroke::new(1.5_f32 * sc.sqrt(), arc_color),
    ));

    // Draw Ticks & Labels
    for &(tick_ratio, label, is_alert) in ticks {
        let deg = 150.0 - tick_ratio.clamp(0.0, 1.0) * 120.0;
        let rad = deg * PI / 180.0;
        let t_color = if is_alert {
            egui::Color32::from_rgb(230, 65, 65)
        } else {
            arc_color
        };
        let p_outer = egui::pos2(cx + r * rad.cos(), cy - r * rad.sin());
        let p_inner = egui::pos2(
            cx + (r - 6.0 * sc) * rad.cos(),
            cy - (r - 6.0 * sc) * rad.sin(),
        );
        painter.line_segment([p_outer, p_inner], egui::Stroke::new(1.5_f32 * sc.sqrt(), t_color));

        let p_text = egui::pos2(
            cx + (r - 15.0 * sc) * rad.cos(),
            cy - (r - 15.0 * sc) * rad.sin(),
        );
        painter.text(
            p_text,
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(9.5 * sc),
            if is_alert { t_color } else { label_color },
        );
    }

    // Subtle Gauge Title
    painter.text(
        egui::pos2(cx, cy - 22.0 * sc),
        egui::Align2::CENTER_CENTER,
        title,
        egui::FontId::proportional(10.0 * sc),
        label_color,
    );

    // Needle
    let clamped = ratio.clamp(0.0, 1.0);
    let n_deg = 150.0 - clamped * 120.0;
    let n_rad = n_deg * PI / 180.0;
    let tip = egui::pos2(
        cx + (r - 7.0 * sc) * n_rad.cos(),
        cy - (r - 7.0 * sc) * n_rad.sin(),
    );
    painter.line_segment(
        [egui::pos2(cx, cy), tip],
        egui::Stroke::new(2.2_f32 * sc.sqrt(), egui::Color32::from_rgb(235, 55, 55)),
    );
    painter.circle_filled(egui::pos2(cx, cy), 3.5 * sc.sqrt(), arc_color);

    // Digital Readout Pill Below Pivot
    painter.text(
        egui::pos2(cx, y0 + (METER_HEIGHT - 16.0) * sc),
        egui::Align2::CENTER_CENTER,
        readout,
        egui::FontId::monospace(12.5 * sc),
        readout_color,
    );
}
