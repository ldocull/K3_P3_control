//! K3-style amber LCD, shown in place of the P3 panadapter when no P3 is fitted.
//!
//! Everything is laid out on a fixed 1000 x 240 design grid and scaled to fit the space
//! given, keeping its proportions. Only values the app actually reads from the rig are
//! drawn; indicators it has no reading for yet are left blank.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};

const DESIGN_W: f32 = 1000.0;
const DESIGN_H: f32 = 240.0;

const LCD_BG: Color32 = Color32::from_rgb(250, 142, 48);
const LCD_INK: Color32 = Color32::from_rgb(38, 24, 14);
/// Unlit segments: just visible, as on a real LCD
const LCD_GHOST: Color32 = Color32::from_rgb(244, 137, 46);
/// A clickable icon that is off: a little stronger than a ghost segment, to be findable
const LCD_GHOST_STRONG: Color32 = Color32::from_rgb(228, 126, 40);
const BEZEL: Color32 = Color32::from_rgb(22, 22, 24);

/// What the LCD shows.
pub struct LcdData<'a> {
    pub freq_a: i64,
    pub freq_b: i64,
    pub mode: &'a str,
    /// Transmitting on VFO B (split)
    pub tx_on_b: bool,
    pub is_tx: bool,
    pub sub_on: bool,
    /// Receive S-meter, in K3 bargraph segments (0-21)
    pub s_bars: f32,
    /// Transmit power, in K3 bargraph segments (BG; in SWR/RF meter mode)
    pub pwr_bars: f32,
    pub swr: f32,
    pub ant: Option<u8>,
    pub agc_slow: Option<bool>,
    pub preamp: Option<bool>,
    pub atten: Option<bool>,
    pub bw_hz: Option<u32>,
    pub vox: Option<bool>,
    pub nb: Option<bool>,
    /// Full QSK (CW only; None outside CW)
    pub qsk: Option<bool>,
    /// Passband centre, audio Hz (IS;)
    pub center_hz: Option<u32>,
    /// The mode's unshifted centre (CW pitch, 1.5 kHz voice, 2.2 kHz data): the passband
    /// graphic is centred when the filter sits here
    pub nominal_hz: u32,
    /// The mouse wheel over the passband adjusts SHIFT (true) or WIDTH (false)
    pub adjust_shift: bool,
    /// VFO A / VFO B locked
    pub lock_a: bool,
    pub lock_b: bool,
}

/// Where the mouse is on the LCD's frequency readouts: the tuning step (Hz) of the digit
/// under the pointer, per VFO.
pub struct LcdHover {
    pub a_step: Option<i64>,
    pub b_step: Option<i64>,
    /// Over the filter passband graphic
    pub passband: bool,
    /// Over the VFO A / VFO B padlock
    pub lock_a: bool,
    pub lock_b: bool,
}

/// Padlock positions: above the A box and below the B box, as on the K3.
const LOCK_A_POS: (f32, f32) = (897.0, 43.0);
const LOCK_B_POS: (f32, f32) = (897.0, 204.0);
const LOCK_SIZE: f32 = 24.0;

/// Audio range the passband graphic spans, and where it sits on the design grid.
const PB_SPAN_HZ: f32 = 4000.0;
const PB_X0: f32 = 115.0;
const PB_X1: f32 = 290.0;

/// x of an audio frequency, with the mode's nominal centre in the middle of the graphic.
fn pb_x(hz: f32, nominal: f32) -> f32 {
    let t = 0.5 + (hz - nominal) / PB_SPAN_HZ;
    PB_X0 + t.clamp(0.0, 1.0) * (PB_X1 - PB_X0)
}

/// Maps the design grid onto the screen.
struct Grid {
    origin: Pos2,
    u: f32,
}

impl Grid {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        egui::pos2(self.origin.x + x * self.u, self.origin.y + y * self.u)
    }
    fn r(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.p(x0, y0), self.p(x1, y1))
    }
    fn font(&self, size: f32) -> egui::FontId {
        egui::FontId::proportional(size * self.u)
    }
}

/// Draw the LCD into `rect` (it is centred there at its own aspect ratio) and report
/// which frequency digit, if any, the mouse is over.
/// Height the LCD (bezel included) fills at `width` without spare space above or below.
pub fn natural_height(width: f32) -> f32 {
    let margin = 10.0;
    (width - 2.0 * margin).max(0.0) * DESIGN_H / DESIGN_W + 2.0 * margin
}

pub fn draw_k3_lcd(
    painter: &egui::Painter,
    rect: Rect,
    hover: Option<Pos2>,
    d: &LcdData,
) -> LcdHover {
    // Bezel around the glass, then the glass itself at a fixed aspect ratio
    let margin = 10.0;
    let inner = rect.shrink(margin);
    let u = (inner.width() / DESIGN_W).min(inner.height() / DESIGN_H).max(0.05);
    let size = egui::vec2(DESIGN_W * u, DESIGN_H * u);
    let glass = Rect::from_center_size(inner.center(), size);
    painter.rect_filled(glass.expand(margin), 10.0, BEZEL);
    painter.rect_filled(glass, 4.0, LCD_BG);
    let g = Grid {
        origin: glass.min,
        u,
    };

    let passband = hover.is_some_and(|p| g.r(PB_X0 - 8.0, 160.0, PB_X1 + 8.0, 214.0).contains(p));
    let lock_hit = |(x, y): (f32, f32)| {
        let h = LOCK_SIZE / 2.0 + 3.0;
        hover.is_some_and(|p| g.r(x - h, y - h, x + h, y + h).contains(p))
    };
    let (lock_a_hover, lock_b_hover) = (lock_hit(LOCK_A_POS), lock_hit(LOCK_B_POS));
    // Padlocks: solid when locked; unlocked they show faintly, like an unlit LCD segment,
    // so there is always something to click
    for ((x, y), locked) in [(LOCK_A_POS, d.lock_a), (LOCK_B_POS, d.lock_b)] {
        crate::widgets::draw_padlock(
            painter,
            g.p(x, y),
            LOCK_SIZE * g.u,
            true,
            if locked { LCD_INK } else { LCD_GHOST_STRONG },
        );
    }

    draw_bargraph(painter, &g, d);
    draw_icons(painter, &g, d, passband);

    LcdHover {
        // VFO A: large digits, top centre, down to 1 Hz (as the K3 shows it with FINE on).
        // A locked VFO's digits do not respond to the mouse.
        a_step: draw_freq(painter, &g, d.freq_a, true, 372.0, 22.0, 84.0, hover.filter(|_| !d.lock_a)),
        // VFO B: smaller digits, lower right, 10 Hz
        b_step: draw_freq(painter, &g, d.freq_b, false, 600.0, 150.0, 54.0, hover.filter(|_| !d.lock_b)),
        passband,
        lock_a: lock_a_hover,
        lock_b: lock_b_hover,
    }
}

// ---------------------------------------------------------------------------------------
// Bargraph: S-meter in receive, SWR (left) and RF power (right) in transmit
// ---------------------------------------------------------------------------------------

const BAR_X0: f32 = 52.0;
const BAR_PITCH: f32 = 12.9;
const BAR_SEGS: usize = 21;

fn bar_x(i: f32) -> f32 {
    BAR_X0 + i * BAR_PITCH
}

fn draw_bargraph(painter: &egui::Painter, g: &Grid, d: &LcdData) {
    let ink = Stroke::new((1.4 * g.u).max(1.0), LCD_INK);

    // Upper (S-meter) scale: labels, baseline, ticks pointing up
    for (seg, label) in [
        (0.5, "S1"),
        (2.5, "3"),
        (4.5, "5"),
        (6.5, "7"),
        (8.5, "9"),
        (12.5, "20"),
        (16.5, "40"),
        (20.5, "60"),
    ] {
        painter.text(
            g.p(bar_x(seg), 50.0),
            egui::Align2::CENTER_CENTER,
            label,
            g.font(15.0),
            LCD_INK,
        );
    }
    painter.line_segment([g.p(bar_x(0.0), 72.0), g.p(bar_x(21.0), 72.0)], ink);
    for i in 0..=BAR_SEGS {
        let major = i % 2 == 1 || i == 0 || i >= 9;
        let top = if major { 63.0 } else { 67.0 };
        painter.line_segment([g.p(bar_x(i as f32), 72.0), g.p(bar_x(i as f32), top)], ink);
    }

    // Lower (transmit) scale: SWR on the left part, RF on the right
    painter.line_segment([g.p(bar_x(0.0), 110.0), g.p(bar_x(9.0), 110.0)], ink);
    painter.line_segment([g.p(bar_x(10.0), 110.0), g.p(bar_x(21.0), 110.0)], ink);
    for i in (0..=9).chain(10..=BAR_SEGS) {
        let bottom = if i % 2 == 0 { 119.0 } else { 115.0 };
        painter.line_segment([g.p(bar_x(i as f32), 110.0), g.p(bar_x(i as f32), bottom)], ink);
    }
    for (x, label) in [
        (bar_x(0.8), "SWR"),
        (bar_x(5.0), "2"),
        (bar_x(7.0), "3"),
        (bar_x(10.8), "RF"),
        (bar_x(14.0), "50"),
        (bar_x(19.0), "100"),
    ] {
        painter.text(
            g.p(x, 132.0),
            egui::Align2::CENTER_CENTER,
            label,
            g.font(15.0),
            LCD_INK,
        );
    }

    // Which segments are lit
    let lit: Vec<bool> = if d.is_tx {
        let swr = d.swr.max(1.0);
        let swr_segs = if swr <= 2.0 {
            (swr - 1.0) * 5.0
        } else if swr <= 3.0 {
            5.0 + (swr - 2.0) * 2.0
        } else {
            7.0 + (swr - 3.0) * 1.5
        }
        .round()
        .clamp(0.0, 10.0) as usize;
        let rf_segs = d.pwr_bars.round().clamp(0.0, 11.0) as usize;
        (0..BAR_SEGS)
            .map(|i| if i < 10 { i < swr_segs } else { i - 10 < rf_segs })
            .collect()
    } else {
        let n = d.s_bars.round().clamp(0.0, BAR_SEGS as f32) as usize;
        (0..BAR_SEGS).map(|i| i < n).collect()
    };
    for (i, on) in lit.iter().enumerate() {
        let x0 = bar_x(i as f32) + 2.0;
        let x1 = bar_x(i as f32 + 1.0) - 2.5;
        painter.rect_filled(
            g.r(x0, 80.0, x1, 102.0),
            0.0,
            if *on { LCD_INK } else { LCD_GHOST },
        );
    }
}

// ---------------------------------------------------------------------------------------
// Annunciators: mode, A / B, TX arrow, ANT, AGC, PRE, ATT, SUB, filter passband
// ---------------------------------------------------------------------------------------

fn draw_icons(painter: &egui::Painter, g: &Grid, d: &LcdData, passband_hover: bool) {
    let ink = Stroke::new((1.6 * g.u).max(1.0), LCD_INK);
    let text = |x: f32, y: f32, s: &str, size: f32| {
        painter.text(g.p(x, y), egui::Align2::CENTER_CENTER, s, g.font(size), LCD_INK);
    };

    // Mode, top right
    if !d.mode.is_empty() {
        painter.text(
            g.p(985.0, 46.0),
            egui::Align2::RIGHT_CENTER,
            d.mode,
            g.font(19.0),
            LCD_INK,
        );
    }

    // Boxed A and B, with the TX arrow pointing at the transmit VFO
    for (y, label) in [(76.0, "A"), (170.0, "B")] {
        painter.rect_stroke(g.r(882.0, y - 15.0, 912.0, y + 15.0), 5.0 * g.u, ink);
        text(897.0, y, label, 19.0);
    }
    text(897.0, 116.0, "TX", 17.0);
    let tri = if d.tx_on_b {
        vec![g.p(889.0, 128.0), g.p(905.0, 128.0), g.p(897.0, 138.0)]
    } else {
        vec![g.p(889.0, 104.0), g.p(905.0, 104.0), g.p(897.0, 94.0)]
    };
    painter.add(egui::Shape::convex_polygon(tri, LCD_INK, Stroke::NONE));

    // Receiver status annunciators (blank until the rig has reported them)
    if d.sub_on {
        text(375.0, 127.0, "SUB", 16.0);
    }
    if let Some(a) = d.ant {
        text(470.0, 127.0, &format!("ANT{}", a), 16.0);
    }
    if d.atten == Some(true) {
        text(540.0, 127.0, "ATT", 16.0);
    }
    if let Some(slow) = d.agc_slow {
        text(425.0, 152.0, if slow { "AGC-S" } else { "AGC-F" }, 16.0);
    }
    if d.preamp == Some(true) {
        text(522.0, 152.0, "PRE", 16.0);
    }
    if d.nb == Some(true) {
        text(360.0, 152.0, "NB", 16.0);
    }
    if d.vox == Some(true) {
        text(372.0, 176.0, "VOX", 16.0);
    }
    if d.qsk == Some(true) {
        text(428.0, 176.0, "QSK", 16.0);
    }

    // Filter passband: a trapezoid from the low to the high audio edge, i.e. centre (IS)
    // +/- half the bandwidth (BW), drawn relative to the mode's nominal centre so an
    // unshifted filter sits in the middle (4 kHz across the graphic).
    let base_y = 206.0;
    painter.line_segment([g.p(PB_X0, base_y), g.p(PB_X1, base_y)], ink);
    if let Some(bw) = d.bw_hz {
        let bw = bw as f32;
        let nominal = d.nominal_hz as f32;
        let center = d.center_hz.map(|c| c as f32).unwrap_or(nominal);
        let (lo, hi) = (pb_x(center - bw / 2.0, nominal), pb_x(center + bw / 2.0, nominal));
        let (lo, hi) = if hi - lo < 6.0 {
            ((lo + hi) / 2.0 - 3.0, (lo + hi) / 2.0 + 3.0)
        } else {
            (lo, hi)
        };
        let slope = ((hi - lo) * 0.12).min(8.0);
        let poly = vec![
            g.p(lo, base_y - 2.0),
            g.p(lo + slope, 172.0),
            g.p(hi - slope, 172.0),
            g.p(hi, base_y - 2.0),
        ];
        painter.add(egui::Shape::convex_polygon(poly, LCD_INK, Stroke::NONE));
    }

    // Width and shift readouts; while the mouse is over the passband, a marker shows
    // which one the wheel adjusts and a frame shows the passband is a control
    let khz = |hz: u32| {
        if hz >= 1000 {
            format!("{:.2}", hz as f32 / 1000.0)
        } else {
            format!(".{:02}", hz / 10)
        }
    };
    let rows = [
        (192.0, d.bw_hz.map(|b| format!("BW {}", khz(b))), !d.adjust_shift),
        (214.0, d.center_hz.map(|c| format!("SH {}", khz(c))), d.adjust_shift),
    ];
    for (y, txt, active) in rows {
        if let Some(t) = txt {
            painter.text(g.p(474.0, y), egui::Align2::LEFT_CENTER, t, g.font(16.0), LCD_INK);
        }
        if active && passband_hover {
            let tri = vec![g.p(460.0, y - 6.0), g.p(460.0, y + 6.0), g.p(469.0, y)];
            painter.add(egui::Shape::convex_polygon(tri, LCD_INK, Stroke::NONE));
        }
    }
    if passband_hover {
        painter.rect_stroke(
            g.r(PB_X0 - 6.0, 162.0, PB_X1 + 6.0, 212.0),
            3.0 * g.u,
            Stroke::new(g.u.max(1.0), LCD_INK),
        );
    }
}

// ---------------------------------------------------------------------------------------
// Seven-segment frequency readout: "MM.KKK.HH", or "MM.KKK.HHH" with the 1 Hz digit
// ---------------------------------------------------------------------------------------

/// The digits to show for a frequency (None = blank), the place value (Hz) of the last one,
/// and how many are MHz. With 8 digits the last is 1 Hz, with 7 it is 10 Hz. Above 100 MHz
/// the number gains a digit in front and loses its last, as on the KX3: "144.200.00".
fn freq_digits(freq: i64, n: usize) -> (Vec<Option<u8>>, i64, usize) {
    let freq = freq.max(0);
    let vhf = freq >= 100_000_000;
    let unit = 10_i64.pow((8 - n + usize::from(vhf)) as u32);
    let mut v = freq / unit;
    let mut ds = vec![None; n];
    for d in ds.iter_mut().rev() {
        *d = Some((v % 10) as u8);
        v /= 10;
    }
    // No leading zero below 10 MHz
    if ds[0] == Some(0) {
        ds[0] = None;
    }
    (ds, unit, if vhf { 3 } else { 2 })
}

/// Draw a frequency with its left edge at `x`, top at `y`, digits `h` tall; `hz_digit`
/// adds the 1 Hz digit. Returns the tuning step of the digit under `hover`, if any.
#[allow(clippy::too_many_arguments)]
fn draw_freq(
    painter: &egui::Painter,
    g: &Grid,
    freq: i64,
    hz_digit: bool,
    x: f32,
    y: f32,
    h: f32,
    hover: Option<Pos2>,
) -> Option<i64> {
    let w = h * 0.5;
    let pitch = w * 1.32;
    let n = if hz_digit { 8 } else { 7 };
    let (digits, unit, mhz_digits) = freq_digits(freq, n);

    let mut hovered = None;
    for (i, dgt) in digits.iter().enumerate() {
        let dx = x + i as f32 * pitch;
        draw_7seg(painter, g, dx, y, w, h, *dgt);
        // Decimal points after the MHz and the kHz digits
        if i + 1 == mhz_digits || i + 1 == mhz_digits + 3 {
            let s = h * 0.09;
            let px = dx + w + (pitch - w) / 2.0;
            painter.rect_filled(g.r(px - s / 2.0, y + h - s, px + s / 2.0, y + h), 0.0, LCD_INK);
        }
        let cell = g.r(dx - (pitch - w) / 2.0, y - 4.0, dx + w + (pitch - w) / 2.0, y + h + 4.0);
        if hover.is_some_and(|p| cell.contains(p)) {
            hovered = Some(i);
        }
    }

    hovered.map(|i| {
        // Underline the digit the mouse wheel will change
        let dx = x + i as f32 * pitch;
        painter.line_segment(
            [g.p(dx, y + h + 6.0), g.p(dx + w, y + h + 6.0)],
            Stroke::new(2.5 * g.u, LCD_INK),
        );
        unit * 10_i64.pow((n - 1 - i) as u32)
    })
}

/// One seven-segment digit (slightly slanted, like the K3's), top-left at (x, y).
/// `None` draws only the unlit segments.
fn draw_7seg(painter: &egui::Painter, g: &Grid, x: f32, y: f32, w: f32, h: f32, digit: Option<u8>) {
    // Segments a b c d e f g as bits 0..6
    const MAP: [u8; 10] = [
        0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111,
        0b1111111, 0b1101111,
    ];
    let on = digit.map(|d| MAP[d as usize % 10]).unwrap_or(0);
    let t = w * 0.17; // stroke thickness
    let gap = t * 0.18;
    let slant = 0.09;
    let pt = |px: f32, py: f32| g.p(x + px + (h - py) * slant, y + py);

    // Horizontal segment centred on height yc, vertical one centred on xc
    let horiz = |yc: f32| {
        let (x0, x1) = (t / 2.0 + gap, w - t / 2.0 - gap);
        vec![
            pt(x0, yc),
            pt(x0 + t / 2.0, yc - t / 2.0),
            pt(x1 - t / 2.0, yc - t / 2.0),
            pt(x1, yc),
            pt(x1 - t / 2.0, yc + t / 2.0),
            pt(x0 + t / 2.0, yc + t / 2.0),
        ]
    };
    let vert = |xc: f32, y0: f32, y1: f32| {
        let (y0, y1) = (y0 + gap, y1 - gap);
        vec![
            pt(xc, y0),
            pt(xc + t / 2.0, y0 + t / 2.0),
            pt(xc + t / 2.0, y1 - t / 2.0),
            pt(xc, y1),
            pt(xc - t / 2.0, y1 - t / 2.0),
            pt(xc - t / 2.0, y0 + t / 2.0),
        ]
    };
    let (top, mid, bot) = (t / 2.0, h / 2.0, h - t / 2.0);
    let (left, right) = (t / 2.0, w - t / 2.0);
    let segs = [
        horiz(top),             // a
        vert(right, top, mid),  // b
        vert(right, mid, bot),  // c
        horiz(bot),             // d
        vert(left, mid, bot),   // e
        vert(left, top, mid),   // f
        horiz(mid),             // g
    ];
    for (i, poly) in segs.into_iter().enumerate() {
        let color = if on & (1 << i) != 0 { LCD_INK } else { LCD_GHOST };
        painter.add(egui::Shape::convex_polygon(poly, color, Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(freq: i64, n: usize) -> (String, i64, usize) {
        let (d, unit, mhz) = freq_digits(freq, n);
        let text = d.iter().map(|d| d.map_or(' ', |d| (b'0' + d) as char)).collect();
        (text, unit, mhz)
    }

    #[test]
    fn lcd_digits() {
        assert_eq!(shown(14_074_123, 8), ("14074123".into(), 1, 2));
        assert_eq!(shown(14_074_123, 7), ("1407412".into(), 10, 2));
        assert_eq!(shown(7_013_500, 8), (" 7013500".into(), 1, 2));
        assert_eq!(shown(144_200_120, 8), ("14420012".into(), 10, 3));
        assert_eq!(shown(144_200_120, 7), ("1442001".into(), 100, 3));
    }
}
