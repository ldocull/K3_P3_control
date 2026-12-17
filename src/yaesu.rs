//! Yaesu radios (FT-710 first) behind the app's K3 CAT.
//!
//! The rest of the app speaks K3 commands. For a Yaesu radio this link sits at the COM port
//! and translates both ways: "FA00014074000;" goes out as "FA014074000;", and the radio's
//! answers come back as the K3's would. The K3 / KX3 never pass through here.
//!
//! Commands with no Yaesu counterpart are dropped. A command starting with '~' goes to the
//! radio as it is, without the '~' (for example "~SS0550000;", the scope span).

use std::{
    collections::VecDeque,
    io::{Error, ErrorKind, Read, Result, Write},
    time::{Duration, Instant},
};

/// Filter widths (Hz) by SH number, from Yaesu's CAT manual (0 = the mode's default).
const SSB_WIDTHS: [u32; 24] = [
    0, 300, 400, 600, 850, 1100, 1200, 1500, 1650, 1800, 1950, 2100, 2200, 2300, 2400, 2500, 2600,
    2700, 2800, 2900, 3000, 3200, 3500, 4000,
];
const CW_WIDTHS: [u32; 22] = [
    0, 50, 100, 150, 200, 250, 300, 350, 400, 450, 500, 600, 800, 1200, 1400, 1700, 2000, 2400,
    3000, 3200, 3500, 4000,
];
/// Meter readings (0-255) against what they mean, from Hamlib's FT-710 calibration.
const S_CAL: [(f32, f32); 16] = [
    // S units to 9, then 9 + (dB over S9) / 5, as the K3's bars count
    (0.0, 0.0), (12.0, 1.0), (27.0, 2.0), (40.0, 3.0), (55.0, 4.0), (65.0, 5.0), (80.0, 6.0),
    (95.0, 7.0), (112.0, 8.0), (130.0, 9.0), (150.0, 11.0), (172.0, 13.0), (190.0, 15.0),
    (220.0, 17.0), (240.0, 19.0), (255.0, 21.0),
];
const PO_CAL: [(f32, f32); 6] =
    [(0.0, 0.0), (27.0, 5.0), (94.0, 25.0), (147.0, 50.0), (176.0, 75.0), (205.0, 100.0)];
const SWR_CAL: [(f32, f32); 8] = [
    (0.0, 1.0), (26.0, 1.2), (52.0, 1.5), (89.0, 2.0), (126.0, 3.0), (173.0, 4.0), (236.0, 5.0),
    (255.0, 25.0),
];

fn interpolate(cal: &[(f32, f32)], x: f32) -> f32 {
    for w in cal.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if x <= x1 {
            return y0 + (y1 - y0) * (x - x0).max(0.0) / (x1 - x0);
        }
    }
    cal.last().map_or(0.0, |c| c.1)
}

/// Yaesu mode letter -> K3 mode number
fn k3_mode(c: char) -> Option<u8> {
    Some(match c {
        '1' => 1,                   // LSB
        '2' => 2,                   // USB
        '3' => 3,                   // CW-U
        '4' | 'B' | 'A' | 'F' => 4, // FM, FM-N, DATA-FM(-N)
        '5' | 'D' => 5,             // AM, AM-N
        '7' => 7,                   // CW-L
        'C' | '9' | 'E' => 6,       // DATA-U, RTTY-U, PSK
        '8' | '6' => 9,             // DATA-L, RTTY-L
        _ => return None,
    })
}

/// K3 mode number -> Yaesu mode letter
fn yaesu_mode(m: &str) -> Option<char> {
    Some(match m {
        "1" => '1',
        "2" => '2',
        "3" => '3',
        "4" => '4',
        "5" => '5',
        "6" => 'C',
        "7" => '7',
        "9" => '8',
        _ => return None,
    })
}

pub struct YaesuLink<P> {
    port: P,
    rx: String,
    /// K3-style answers, ready for read()
    out: VecDeque<u8>,
    /// Questions sent and not yet answered
    waiting: usize,
    last_heard: Instant,
    // What the radio last said, or was last told
    fa: i64,
    fb: i64,
    mode: char,
    vfo_b: bool,
    split: bool,
    nr: bool,
    notch: bool,
    spot: bool,
    pitch: u32,
    width: u32,
}

impl<P: Read + Write> YaesuLink<P> {
    pub fn new(port: P) -> Self {
        YaesuLink {
            port,
            rx: String::new(),
            out: VecDeque::new(),
            waiting: 0,
            last_heard: Instant::now(),
            fa: 0,
            fb: 0,
            mode: '2',
            vfo_b: false,
            split: false,
            nr: false,
            notch: false,
            spot: false,
            pitch: 600,
            width: 2400,
        }
    }

    /// Questions still unanswered (none once the radio has been silent for a second)
    pub fn waiting(&self) -> usize {
        if self.last_heard.elapsed() > Duration::from_secs(1) {
            0
        } else {
            self.waiting
        }
    }

    fn say(&mut self, k3: &str) {
        self.out.extend(k3.bytes());
    }

    fn is_cw(&self) -> bool {
        matches!(self.mode, '3' | '7')
    }

    fn widths(&self) -> &'static [u32] {
        match self.mode {
            '1' | '2' => &SSB_WIDTHS,
            _ => &CW_WIDTHS,
        }
    }

    /// The audio frequency an unshifted filter is centred on
    fn centre(&self) -> i64 {
        match self.mode {
            '3' | '7' => self.pitch as i64,
            '4' | '5' | 'A' | 'B' | 'D' | 'F' => 0,
            // Wider than 3 kHz the filter can only grow upwards
            _ => 1500.max(self.width as i64 / 2),
        }
    }

    fn band_code(hz: i64) -> Option<u8> {
        crate::rigctl::band_of_hz(hz)
    }

    /// One K3 command (no ';') -> what to send the radio. Questions the radio need not be
    /// asked are answered here.
    fn translate(&mut self, c: &str) -> String {
        if let Some(raw) = c.strip_prefix('~') {
            return format!("{};", raw);
        }
        let on = |b: bool| if b { '1' } else { '0' };
        match c {
            "FA" | "FB" | "KS" | "LK" | "VX" => return format!("{};", c),
            "MD" => return "MD0;".into(),
            "MD$" => return "MD1;".into(),
            "BN" | "BN$" => {
                let hz = if c == "BN" { self.fa } else { self.fb };
                if let Some(b) = Self::band_code(hz) {
                    self.say(&format!("{}{:02};", c, b));
                }
                return String::new();
            }
            "FR" => return "VS;".into(),
            "FT" => return "ST;".into(),
            "TQ" => return "TX;".into(),
            "BG" => return "SM0;".into(),
            "PO" => return "RM5;".into(),
            "SW" => return "RM6;".into(),
            "BW" => return "SH0;".into(),
            "IS" => return "IS0;".into(),
            "CW" => return "KP;".into(),
            "NB" => return "NB0;".into(),
            "GT" => return "GT0;".into(),
            "PA" => return "PA0;".into(),
            "RA" => return "RA0;".into(),
            // NR and notch, which the K3 reports together
            "DS" => return "NR0;BC0;".into(),
            "TX" => return "TX1;".into(),
            "RX" => return "TX0;".into(),
            // The K3's buttons
            "SWT11" => return "SV;".into(),
            "SWT13" => return "AB;".into(),
            "SWH13" => {
                self.split = !self.split;
                return format!("ST{};", on(self.split));
            }
            "SWT42" => {
                self.spot = self.is_cw() && !self.spot;
                return format!("CS{};", on(self.spot));
            }
            // TUNE: the radio's antenna tuner
            "SWH16" => return "AC002;".into(),
            "SWT34" => {
                self.nr = !self.nr;
                return format!("NR0{};", on(self.nr));
            }
            "SWT32" => {
                self.notch = !self.notch;
                return format!("BC0{};", on(self.notch));
            }
            _ => {}
        }
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        // One tuning step up or down (the K3's UP3 / DN3: 50 Hz)
        for (p, b, d) in [("UPB", true, 50), ("DNB", true, -50), ("UP", false, 50), ("DN", false, -50)] {
            if c.strip_prefix(p).is_some_and(digits) {
                let f = if b { &mut self.fb } else { &mut self.fa };
                if *f == 0 {
                    return String::new();
                }
                *f += d;
                return format!("F{}{:09};", if b { 'B' } else { 'A' }, f);
            }
        }
        if c.len() > 2 && c.is_char_boundary(2) {
            let (name, arg) = c.split_at(2);
            match name {
                "FA" | "FB" if digits(arg) => {
                    let hz: i64 = arg.parse().unwrap_or(0);
                    if name == "FA" {
                        self.fa = hz;
                    } else {
                        self.fb = hz;
                    }
                    return format!("{}{:09};", name, hz);
                }
                // The same band numbers on both
                "BN" if digits(arg) => return format!("BS{};", arg),
                "MD" => {
                    let (side, m) = match arg.strip_prefix('$') {
                        Some(m) => ('1', m),
                        None => ('0', arg),
                    };
                    if let Some(y) = yaesu_mode(m) {
                        if side == '0' {
                            self.mode = y;
                        }
                        return format!("MD{}{};", side, y);
                    }
                }
                // RX on VFO A or B, then TX: split is "TX on the other one"
                "FR" if digits(arg) => {
                    self.vfo_b = arg == "1";
                    return format!("VS{};", on(self.vfo_b));
                }
                "FT" if digits(arg) => {
                    self.split = (arg == "1") != self.vfo_b;
                    return format!("ST{};", on(self.split));
                }
                "NB" if digits(arg) => return format!("NB0{};", on(arg != "0")),
                // One dial lock for both VFOs
                "LK" => {
                    let a = arg.trim_start_matches('$');
                    if digits(a) {
                        return format!("LK{};", on(a == "1"));
                    }
                }
                "KS" if digits(arg) => {
                    return format!("KS{:03};", arg.parse::<u32>().unwrap_or(20).clamp(4, 60))
                }
                "BW" if digits(arg) => {
                    if matches!(self.mode, '4' | '5' | 'A' | 'B' | 'D' | 'F') {
                        return String::new();
                    }
                    let want = arg.parse::<u32>().unwrap_or(240) * 10;
                    let table = self.widths();
                    // The nearest width; on the way past one, always at least one step
                    let i = (1..table.len()).min_by_key(|&i| table[i].abs_diff(want)).unwrap_or(1);
                    let now = table.iter().position(|&w| w == self.width).unwrap_or(i);
                    let i = match want.cmp(&self.width) {
                        std::cmp::Ordering::Greater => i.max((now + 1).min(table.len() - 1)),
                        std::cmp::Ordering::Less => i.min(now.saturating_sub(1).max(1)),
                        std::cmp::Ordering::Equal => i,
                    };
                    self.width = table[i];
                    return format!("SH00{:02};", i);
                }
                "IS" => {
                    if let Ok(v) = arg.trim().parse::<i64>() {
                        let shift = ((v - self.centre()) as f64 / 20.0).round() as i64 * 20;
                        let shift = shift.clamp(-1200, 1200);
                        return format!("IS00{}{:04};", if shift < 0 { '-' } else { '+' }, shift.abs());
                    }
                }
                _ => {}
            }
        }
        String::new()
    }

    /// One answer from the radio (no ';') -> the K3's
    fn answer(&mut self, a: &str) {
        self.waiting = self.waiting.saturating_sub(1);
        if a.len() < 3 || !a.is_ascii() {
            return; // "?" = not understood
        }
        let (name, arg) = a.split_at(2);
        let flag = |s: &str| if s.starts_with('0') { '0' } else { '1' };
        match name {
            "FA" | "FB" => {
                if let Ok(hz) = arg.trim().parse::<i64>() {
                    if name == "FA" {
                        self.fa = hz;
                    } else {
                        self.fb = hz;
                    }
                    self.say(&format!("{}{:011};", name, hz));
                }
            }
            "MD" => {
                let mut ch = arg.chars();
                if let (Some(side), Some(m)) = (ch.next(), ch.next()) {
                    if side == '0' {
                        self.mode = m;
                    }
                    if let Some(k) = k3_mode(m) {
                        self.say(&format!("MD{}{};", if side == '0' { "" } else { "$" }, k));
                    }
                }
            }
            "VS" => {
                self.vfo_b = flag(arg) == '1';
                self.say(&format!("FR{};", flag(arg)));
            }
            "ST" => {
                self.split = flag(arg) == '1';
                self.say(if self.split != self.vfo_b { "FT1;" } else { "FT0;" });
            }
            "TX" => self.say(&format!("TQ{};", flag(arg))),
            "SM" => {
                if let Ok(v) = arg[1..].parse::<f32>() {
                    self.say(&format!("BG{:02};", interpolate(&S_CAL, v).round() as u32));
                }
            }
            "RM" if arg.len() >= 4 => {
                if let Ok(v) = arg[1..4].parse::<f32>() {
                    match arg.as_bytes()[0] {
                        // Four digits (the KX3 sends three): tenths of a watt up to 100 W
                        b'5' => self.say(&format!("PO{:04};", (interpolate(&PO_CAL, v) * 10.0).round() as u32)),
                        b'6' => {
                            let swr = (interpolate(&SWR_CAL, v) * 10.0).round() as u32;
                            // (209 is the K3's "no reading")
                            self.say(&format!("SW{:03};", if swr == 209 { 210 } else { swr }));
                        }
                        _ => {}
                    }
                }
            }
            "SH" if arg.len() >= 4 => {
                if let Ok(i) = arg[2..4].parse::<usize>() {
                    let hz = match self.mode {
                        '5' => 9000,
                        'D' => 6000,
                        '4' | 'A' => 16000,
                        'B' | 'F' => 9000,
                        _ => match self.widths().get(i) {
                            Some(0) if self.is_cw() => 500,
                            Some(0) => 2400,
                            Some(&w) => w,
                            None => return,
                        },
                    };
                    self.width = hz;
                    self.say(&format!("BW{:04};", hz / 10));
                }
            }
            "IS" => {
                if let Ok(shift) = arg[arg.len().min(2)..].parse::<i64>() {
                    let c = (self.centre() + shift).max(0);
                    self.say(&format!("IS {:04};", c));
                }
            }
            "KP" => {
                if let Ok(v) = arg.parse::<u32>() {
                    self.pitch = 300 + v * 10;
                    let p = (self.pitch / 10).min(99);
                    self.say(&format!("CW{:02};", p));
                }
            }
            "NB" => self.say(&format!("NB{};", flag(&arg[1..]))),
            "NR" => self.nr = flag(&arg[1..]) == '1',
            "BC" => {
                self.notch = flag(&arg[1..]) == '1';
                // The K3's display answer: 8 characters, an icon byte, then NR and notch
                let f = 0x80 | (self.nr as u8) << 2 | (self.notch as u8) << 1;
                self.out.extend(b"DS        \x80");
                self.out.push_back(f);
                self.out.push_back(b';');
            }
            "LK" => {
                let f = flag(arg);
                self.say(&format!("LK{};LK${};", f, f));
            }
            "GT" => {
                let slow = matches!(arg.as_bytes().get(1), Some(b'3' | b'6'));
                self.say(if slow { "GT004;" } else { "GT002;" });
            }
            "PA" => self.say(&format!("PA{};", flag(&arg[1..]))),
            "RA" => self.say(&format!("RA0{};", flag(&arg[1..]))),
            "VX" => self.say(&format!("VX{};", flag(arg))),
            "KS" => self.say(&format!("KS{};", arg)),
            "CS" => self.spot = flag(arg) == '1',
            _ => {}
        }
    }
}

/// Commands that are questions: the radio answers these
fn is_question(cmd: &str) -> bool {
    matches!(
        cmd,
        "FA" | "FB" | "MD0" | "MD1" | "VS" | "ST" | "TX" | "SM0" | "RM5" | "RM6" | "SH0" | "IS0" | "KP"
            | "NB0" | "NR0" | "BC0" | "GT0" | "PA0" | "RA0" | "VX" | "LK" | "KS"
    )
}

impl<P: Read + Write> Read for YaesuLink<P> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.out.is_empty() {
            let mut tmp = [0u8; 512];
            let n = self.port.read(&mut tmp)?;
            if n > 0 {
                self.last_heard = Instant::now();
                self.rx.extend(tmp[..n].iter().map(|&b| b as char));
                while let Some(i) = self.rx.find(';') {
                    let msg: String = self.rx.drain(..=i).collect();
                    let msg = msg.trim_end_matches(';').trim().to_string();
                    crate::comms::cat_log("  <yaesu", &msg);
                    self.answer(&msg);
                }
                if self.rx.len() > 1024 {
                    self.rx.clear();
                }
            }
            if self.out.is_empty() {
                return Err(Error::from(ErrorKind::TimedOut));
            }
        }
        let n = buf.len().min(self.out.len());
        for (i, b) in self.out.drain(..n).enumerate() {
            buf[i] = b;
        }
        Ok(n)
    }
}

impl<P: Read + Write> Write for YaesuLink<P> {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        let text: String = buf.iter().map(|&b| b as char).collect();
        let mut send = String::new();
        for c in text.split(';').map(str::trim).filter(|c| !c.is_empty()) {
            send.push_str(&self.translate(c));
        }
        if !send.is_empty() {
            if self.waiting() == 0 {
                // Starting afresh: the second of patience counts from now
                self.waiting = 0;
                self.last_heard = Instant::now();
            }
            self.waiting += send.split(';').filter(|c| is_question(c)).count();
            crate::comms::cat_log("  >yaesu", &send);
            self.port.write_all(send.as_bytes())?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> Result<()> {
        self.port.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port that keeps what is written and gives back what it is told to
    #[derive(Default)]
    struct Fake {
        sent: String,
        reply: VecDeque<u8>,
    }
    impl Read for Fake {
        fn read(&mut self, b: &mut [u8]) -> Result<usize> {
            if self.reply.is_empty() {
                return Err(ErrorKind::TimedOut.into());
            }
            let n = b.len().min(self.reply.len());
            self.reply.drain(..n).enumerate().for_each(|(i, x)| b[i] = x);
            Ok(n)
        }
    }
    impl Write for Fake {
        fn write(&mut self, b: &[u8]) -> Result<usize> {
            self.sent.push_str(std::str::from_utf8(b).unwrap());
            Ok(b.len())
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn sent(l: &mut YaesuLink<Fake>, k3: &str) -> String {
        l.port.sent.clear();
        l.write_all(k3.as_bytes()).unwrap();
        l.port.sent.clone()
    }
    fn heard(l: &mut YaesuLink<Fake>, yaesu: &str) -> String {
        l.port.reply.extend(yaesu.bytes());
        let mut b = [0u8; 512];
        let n = l.read(&mut b).unwrap_or(0);
        b[..n].iter().map(|&c| c as char).collect()
    }
    fn link() -> YaesuLink<Fake> {
        YaesuLink::new(Fake::default())
    }

    #[test]
    fn frequency_band_and_mode() {
        let mut l = link();
        assert_eq!(sent(&mut l, "FA00014074000;FA;"), "FA014074000;FA;");
        assert_eq!(heard(&mut l, "FA007074000;"), "FA00007074000;");
        assert_eq!(sent(&mut l, "BN;"), ""); // answered here, from the frequency
        assert_eq!(heard(&mut l, ""), "BN03;");
        assert_eq!(sent(&mut l, "BN05;"), "BS05;");
        assert_eq!(sent(&mut l, "MD6;MD;MD$1;"), "MD0C;MD0;MD11;");
        assert_eq!(heard(&mut l, "MD08;MD13;"), "MD9;MD$3;");
        assert_eq!(sent(&mut l, "UP3;"), "FA007074050;");
    }

    #[test]
    fn only_tx_and_tune_can_transmit() {
        let mut l = link();
        // TX; asks on a Yaesu and transmits on a K3: they must never be mixed up
        assert_eq!(sent(&mut l, "TQ;"), "TX;");
        assert_eq!(sent(&mut l, "TX;"), "TX1;");
        assert_eq!(sent(&mut l, "RX;"), "TX0;");
        assert_eq!(heard(&mut l, "TX2;TX0;"), "TQ1;TQ0;");
        for c in [
            "TT0;FB;FT;FR;LK;LK$;KS;", "AN;GT;PA;RA;BW;IS;CW;VX;NB;IC;", "K31;DS;K30;", "TM0;", "TB;",
            "FA;FB;BN;MD;LK;LK$;KS;TQ;", "BG;SW;PO;", "KY CQ TEST;KY;", "SWT42;", "#SPN;#MFA 00014074000;",
            "MN015;MP000;MN053;UP;UP;UP;MN255;", "SB1;SB;", "SWH11;", "BW0270;IS 1500;",
        ] {
            let s = sent(&mut l, c);
            assert!(!s.contains("TX1") && !s.contains("AC"), "{} -> {}", c, s);
            assert!(!s.contains("KY") && !s.contains("KM"), "{} -> {}", c, s);
        }
    }

    #[test]
    fn split_and_vfos() {
        let mut l = link();
        assert_eq!(sent(&mut l, "FR0;FT1;FR;FT;"), "VS0;ST1;VS;ST;");
        assert_eq!(heard(&mut l, "VS0;ST1;"), "FR0;FT1;");
        assert_eq!(sent(&mut l, "FR1;FT1;"), "VS1;ST0;"); // all on VFO B: not split
        assert_eq!(heard(&mut l, "VS1;ST0;"), "FR1;FT1;");
        assert_eq!(sent(&mut l, "SWH13;"), "ST1;");
        assert_eq!(sent(&mut l, "SWT11;SWT13;"), "SV;AB;");
    }

    #[test]
    fn filter_width_and_shift() {
        let mut l = link();
        assert_eq!(heard(&mut l, "MD02;SH0014;IS00+0000;"), "MD2;BW0240;IS 1500;");
        assert_eq!(sent(&mut l, "BW0270;IS 1700;"), "SH0017;IS00+0200;");
        assert_eq!(heard(&mut l, "SH0017;IS00-0300;"), "BW0270;IS 1200;");
        // A small step always moves to the next width, never sticks
        assert_eq!(sent(&mut l, "BW0275;"), "SH0018;");
        assert_eq!(sent(&mut l, "BW0275;"), "SH0017;");
        assert_eq!(heard(&mut l, "MD03;KP30;SH0010;IS00+0000;"), "MD3;CW60;BW0050;IS 0600;");
    }

    #[test]
    fn meters_and_switches() {
        let mut l = link();
        assert_eq!(heard(&mut l, "SM0130;"), "BG09;");
        assert_eq!(heard(&mut l, "SM0172;"), "BG13;"); // S9+20
        assert_eq!(heard(&mut l, "RM5205000;RM6052000;"), "PO1000;SW015;");
        assert_eq!(sent(&mut l, "K31;DS;K30;"), "NR0;BC0;");
        assert_eq!(heard(&mut l, "NR01;BC00;"), "DS        \u{80}\u{84};");
        assert_eq!(sent(&mut l, "SWT34;"), "NR00;");
        assert_eq!(heard(&mut l, "?;"), "");
    }

    #[test]
    fn counts_unanswered_questions() {
        let mut l = link();
        sent(&mut l, "FA;FB;FA00014000000;");
        assert_eq!(l.waiting(), 2);
        heard(&mut l, "FA014000000;");
        assert_eq!(l.waiting(), 1);
    }
}
