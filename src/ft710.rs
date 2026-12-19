//! The FT-710's own spectrum scope, over USB.
//!
//! With OPERATION SETTING > GENERAL > SCU-LAN10 on, the radio's USB port also shows an FTDI
//! FT4222 (USB to SPI) chip that streams the scope: about 11 frames a second of 4096 bytes,
//! each with an 850-point spectrum, the span and the frequencies.
//!
//! The reading sequence is from WR9R's FT-710 panadapter. The frame layout was worked out by
//! the wfview project (wfview.org, GPL-3.0) and documented in n1mm-scope-bridge (GPL-3.0).
//!
//! FTDI's libraries are loaded only when this scope is chosen: LibFT4222-64.dll beside the
//! program plus the driver's ftd2xx.dll on Windows, libft4222.so (which holds both) on Linux.

use libloading::Library;
use std::{
    ffi::{c_char, c_void, CStr},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub const BINS: usize = 850;
const FRAME: usize = 4096;
/// Ends every frame
const SYNC: [u8; 4] = [0xFF, 0x01, 0xEE, 0x01];
/// Start of the status block
const STATUS: usize = 2900;

/// Scope spans (label, Hz, SS05 number), as on the radio
pub const SPANS: [(&str, i64, u8); 10] = [
    ("1K", 1_000, 0),
    ("2K", 2_000, 1),
    ("5K", 5_000, 2),
    ("10K", 10_000, 3),
    ("20K", 20_000, 4),
    ("50K", 50_000, 5),
    ("100K", 100_000, 6),
    ("200K", 200_000, 7),
    ("500K", 500_000, 8),
    ("1M", 1_000_000, 9),
];

/// The points cover this much more than the span the radio names, at every span: taken as
/// the span itself, signals show 6.5% too close to the middle, and clicks miss them by more
/// the farther out they are. (Measured with a signal generator on another FT-710:
/// github.com/mm5agm/Yaesu_Web_Control, pull request 188.)
const COVERS: f64 = 1.0695;

/// The span the radio names, for a spectrum `width_hz` wide
pub fn named_span(width_hz: i64) -> i64 {
    (width_hz as f64 / COVERS).round() as i64
}

pub struct Frame {
    /// Level per point, lowest frequency first. The radio gives 0-255 with no scale; these
    /// are spread so the usual RANGE and REF settings suit (not calibrated dB).
    pub db: Vec<f32>,
    /// What the points cover, a little more than the radio's span
    pub width_hz: i64,
    /// Frequency at the middle of the spectrum
    pub center_hz: i64,
}

/// A whole frame, or None if it does not end as one should.
pub fn decode(raw: &[u8]) -> Option<Frame> {
    // (a block that starts with sync markers has slipped into the few that end a frame)
    if raw.len() != FRAME || raw[FRAME - 4..] != SYNC || raw[..4] == SYNC {
        return None;
    }
    let be = |at: usize| {
        u32::from_be_bytes([raw[STATUS + at], raw[STATUS + at + 1], raw[STATUS + at + 2], raw[STATUS + at + 3]])
            as i64
    };
    let span_hz = SPANS.get((raw[STATUS + 32] & 0x0F) as usize)?.1;
    // Fixed mode starts at a set frequency; the others follow VFO A
    let center_hz = if raw[STATUS + 52] == 2 { be(144) + span_hz / 2 } else { be(132) };
    let db = raw[..BINS].iter().map(|&b| -131.5 + (255 - b) as f32 * 0.385).collect();
    Some(Frame { db, width_hz: (span_hz as f64 * COVERS).round() as i64, center_hz })
}

/// Where the last frame boundary in a misaligned block is: reading that many bytes more
/// puts the next block on a frame's start.
fn resync(raw: &[u8]) -> Option<usize> {
    let lead = raw.chunks(4).take_while(|c| *c == SYNC).count() * 4;
    if lead > 0 {
        return Some(lead);
    }
    raw.windows(4).rposition(|w| w == SYNC).map(|i| i + 4)
}

/// A running average of the frames, and a count of waterfall lines (one per `n` frames).
#[derive(Default)]
pub struct Smoother {
    pub db: Vec<f32>,
    pub lines: u64,
    frames: u32,
    at: (i64, i64),
}

impl Smoother {
    pub fn add(&mut self, f: &Frame, n: u32) {
        let n = n.max(1);
        if self.at.1 != f.width_hz || self.db.len() != f.db.len() {
            self.db = f.db.clone();
        } else {
            // Tuned: move the average along, so signals stay sharp instead of smearing
            let by = ((f.center_hz - self.at.0) as f64 / f.width_hz as f64 * f.db.len() as f64).round() as i64;
            let old = std::mem::take(&mut self.db);
            self.db = f
                .db
                .iter()
                .enumerate()
                .map(|(i, &new)| match usize::try_from(i as i64 + by).ok().and_then(|j| old.get(j)) {
                    Some(o) => o + (new - o) / n as f32,
                    None => new,
                })
                .collect();
        }
        self.at = (f.center_hz, f.width_hz);
        self.frames += 1;
        if self.frames >= n {
            self.frames = 0;
            self.lines += 1;
        }
    }
}

pub enum Event {
    /// Something for the status line, and whether all is well
    Status(String, bool),
    Frame(Frame),
}

type Handle = *mut c_void;
type DetailFn = unsafe extern "system" fn(
    u32,
    *mut u32,
    *mut u32,
    *mut u32,
    *mut u32,
    *mut c_char,
    *mut c_char,
    *mut Handle,
) -> u32;

struct Api {
    count: unsafe extern "system" fn(*mut u32) -> u32,
    detail: DetailFn,
    open: unsafe extern "system" fn(i32, *mut Handle) -> u32,
    close: unsafe extern "system" fn(Handle) -> u32,
    set_clock: unsafe extern "system" fn(Handle, u32) -> u32,
    spi_init: unsafe extern "system" fn(Handle, u32, u32, u32, u32, u8) -> u32,
    spi_read: unsafe extern "system" fn(Handle, *mut u8, u16, *mut u16, i32) -> u32,
    uninit: unsafe extern "system" fn(Handle) -> u32,
    // Last, so the functions above never outlive their libraries
    _libs: Vec<Library>,
}

/// Load the first of `names`, looking beside the program before the system's folders.
fn load_lib(names: &[&str]) -> Result<Library, String> {
    let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf()));
    for n in names {
        let beside = dir.iter().map(|d| d.join(n)).chain(std::env::current_dir().ok().map(|d| d.join(n)));
        for p in beside.filter(|p| p.is_file()) {
            // SAFETY: FTDI's own library; loading it runs only its start-up code
            if let Ok(l) = unsafe { Library::new(&p) } {
                return Ok(l);
            }
        }
        // SAFETY: as above
        if let Ok(l) = unsafe { Library::new(n) } {
            return Ok(l);
        }
    }
    Err(format!("{} not found", names[0]))
}

impl Api {
    fn load() -> Result<Self, String> {
        let (d2xx, ft) = if cfg!(windows) {
            let d = load_lib(&["ftd2xx.dll", "ftd2xx64.dll"])
                .map_err(|e| format!("{}: install the FT-710's USB driver from yaesu.com", e))?;
            let names: &[&str] =
                if cfg!(target_pointer_width = "64") { &["LibFT4222-64.dll"] } else { &["LibFT4222.dll"] };
            (Some(d), load_lib(names).map_err(|e| format!("{}: put it beside the program", e))?)
        } else {
            (None, load_lib(&["libft4222.so"]).map_err(|e| format!("{}: install FTDI's LibFT4222", e))?)
        };
        // SAFETY: the names and signatures are those of FTDI's D2XX and LibFT4222 manuals
        unsafe {
            let d = d2xx.as_ref().unwrap_or(&ft);
            macro_rules! sym {
                ($lib:expr, $name:literal) => {
                    *$lib
                        .get(concat!($name, "\0").as_bytes())
                        .map_err(|_| concat!($name, " is missing from FTDI's library").to_string())?
                };
            }
            let (count, detail, open, close) = (
                sym!(d, "FT_CreateDeviceInfoList"),
                sym!(d, "FT_GetDeviceInfoDetail"),
                sym!(d, "FT_Open"),
                sym!(d, "FT_Close"),
            );
            let (set_clock, spi_init, spi_read, uninit) = (
                sym!(ft, "FT4222_SetClock"),
                sym!(ft, "FT4222_SPIMaster_Init"),
                sym!(ft, "FT4222_SPIMaster_SingleRead"),
                sym!(ft, "FT4222_UnInitialize"),
            );
            let mut libs = vec![ft];
            libs.extend(d2xx);
            Ok(Api { count, detail, open, close, set_clock, spi_init, spi_read, uninit, _libs: libs })
        }
    }

    /// Open the radio's FT4222 ("FT4222 A") and set it up.
    fn open_scope(&self) -> Result<Handle, String> {
        // SAFETY: every pointer is to a live local of the size the manual asks for
        unsafe {
            let mut n = 0u32;
            if (self.count)(&mut n) != 0 {
                n = 0;
            }
            let mut found = None;
            for i in 0..n {
                let (mut flags, mut kind, mut id, mut loc) = (0u32, 0u32, 0u32, 0u32);
                let (mut serial, mut desc) = ([0 as c_char; 64], [0 as c_char; 128]);
                let mut h: Handle = std::ptr::null_mut();
                let st = (self.detail)(
                    i, &mut flags, &mut kind, &mut id, &mut loc,
                    serial.as_mut_ptr(), desc.as_mut_ptr(), &mut h,
                );
                desc[127] = 0;
                let name = CStr::from_ptr(desc.as_ptr()).to_string_lossy().into_owned();
                if st == 0 && name.contains("4222") && (name.ends_with('A') || found.is_none()) {
                    // "FT4222 A" when there are two, plain "FT4222" in single-interface mode
                    if found.is_none() || name.ends_with('A') {
                        found = Some(i);
                    }
                }
            }
            let Some(i) = found else {
                return Err("scope not found on USB. On the radio: OPERATION SETTING > GENERAL > \
                            SCU-LAN10 ON, then switch it off and on and replug the USB cable"
                    .into());
            };
            let mut h: Handle = std::ptr::null_mut();
            let st = (self.open)(i as i32, &mut h);
            if st != 0 || h.is_null() {
                return Err(format!("scope is in use by another program, or not ready ({})", st));
            }
            // 60 MHz system clock; one data line, clock / 32, idle high, leading edge
            let (a, b) = ((self.set_clock)(h, 0), (self.spi_init)(h, 1, 5, 1, 0, 0x01));
            if a != 0 || b != 0 {
                (self.close)(h);
                return Err(format!("scope would not start ({}, {})", a, b));
            }
            Ok(h)
        }
    }

    fn read(&self, h: Handle, buf: &mut [u8]) -> bool {
        let mut got = 0u16;
        // SAFETY: `buf` is at least as long as the length given (4096 at most)
        let st = unsafe { (self.spi_read)(h, buf.as_mut_ptr(), buf.len() as u16, &mut got, 1) };
        st == 0 && got as usize == buf.len()
    }
}

/// Read the scope until `running` goes false, reconnecting by itself. Nothing is read while
/// `is_tx` says the radio is transmitting.
pub fn run(running: &AtomicBool, is_tx: impl Fn() -> bool, mut on: impl FnMut(Event)) -> Result<(), String> {
    let api = Api::load()?;
    let on_air = || running.load(Ordering::SeqCst);
    let mut raw = vec![0u8; FRAME];
    while on_air() {
        let h = match api.open_scope() {
            Ok(h) => h,
            Err(e) => {
                on(Event::Status(format!("FT-710 {}", e), false));
                for _ in 0..20 {
                    if on_air() {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                continue;
            }
        };
        on(Event::Status("FT-710 scope: waiting for data".into(), false));
        let (mut bad, mut good) = (0u32, false);
        let (mut count, mut since) = (0u32, Instant::now());
        while on_air() && bad < 24 {
            if is_tx() {
                thread::sleep(Duration::from_millis(25));
                (count, since) = (0, Instant::now());
                continue;
            }
            if !api.read(h, &mut raw) {
                bad += 1;
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            if let Some(f) = decode(&raw) {
                if !good || bad > 0 {
                    on(Event::Status("FT-710 scope (USB)".into(), true));
                }
                (good, bad) = (true, 0);
                count += 1;
                let t = since.elapsed().as_secs_f32();
                if t >= 3.0 {
                    on(Event::Status(format!("FT-710 scope (USB) {:.0}/s", count as f32 / t), true));
                    (count, since) = (0, Instant::now());
                }
                on(Event::Frame(f));
            } else {
                bad += 1;
                match resync(&raw) {
                    Some(n) if n < FRAME => {
                        api.read(h, &mut raw[..n]);
                    }
                    _ => thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        if on_air() {
            on(Event::Status(
                format!("FT-710 scope: no usable data (ends {:02X?}), reconnecting", &raw[FRAME - 4..]),
                false,
            ));
            thread::sleep(Duration::from_millis(500));
        }
        // SAFETY: `h` came from open_scope and is not used again
        unsafe {
            (api.uninit)(h);
            (api.close)(h);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(span: u8, family: u8, vfo: u32, start: u32) -> Vec<u8> {
        let mut r = vec![0u8; FRAME];
        r[..BINS].fill(255); // inverted: nothing
        r[425] = 0; // full scale in the middle
        r[STATUS + 32] = span;
        r[STATUS + 52] = family;
        r[STATUS + 132..STATUS + 136].copy_from_slice(&vfo.to_be_bytes());
        r[STATUS + 144..STATUS + 148].copy_from_slice(&start.to_be_bytes());
        for k in 1..=4 {
            let at = FRAME - 4 * k;
            r[at..at + 4].copy_from_slice(&SYNC);
        }
        r
    }

    #[test]
    fn decodes_a_frame() {
        let f = decode(&frame(5, 0, 14_074_000, 0)).unwrap();
        assert_eq!((f.width_hz, f.center_hz, f.db.len()), (53_475, 14_074_000, 850));
        assert!(f.db[425] > -35.0 && f.db[424] < -130.0);
        // Fixed mode: from the start frequency (the high half of the span byte is the mode)
        let f = decode(&frame(0x87, 2, 7_074_000, 7_000_000)).unwrap();
        assert_eq!((f.width_hz, f.center_hz), (213_900, 7_100_000));
        // The display goes by the radio's own span
        for (_, span, n) in SPANS {
            assert_eq!(named_span(decode(&frame(n, 0, 14_074_000, 0)).unwrap().width_hz), span);
        }
    }

    #[test]
    fn slipped_frames_are_refused_and_realigned() {
        let f = frame(5, 0, 14_074_000, 0);
        let stream: Vec<u8> = f.iter().chain(&f).chain(&f).copied().collect();
        let slipped = &stream[1000..1000 + FRAME];
        assert!(decode(slipped).is_none());
        // The boundary is 3096 bytes in: that many more bytes reach the next one
        let n = resync(slipped).unwrap();
        assert_eq!(n, FRAME - 1000);
        let next = 1000 + FRAME + n;
        assert!(decode(&[&stream[next..], &f[..]].concat()[..FRAME]).is_some());
        // Slipped by part of the run of markers that ends a frame
        let slipped = &stream[FRAME - 12..2 * FRAME - 12];
        assert!(decode(slipped).is_none());
        assert_eq!(resync(slipped), Some(12));
    }

    #[test]
    fn averaging_slows_and_follows_tuning() {
        let f = |center_hz: i64, at: usize| {
            let mut db = vec![-120.0f32; BINS];
            db[at] = -40.0;
            Frame { db, width_hz: 850_000, center_hz }
        };
        let mut s = Smoother::default();
        for _ in 0..8 {
            s.add(&f(14_000_000, 400), 4);
        }
        assert_eq!(s.lines, 2); // a line every fourth frame
        // Up 10 kHz is 10 points: the signal moves left, and its average with it
        s.add(&f(14_010_000, 390), 4);
        assert!(s.db[390] > -41.0 && s.db[400] < -119.0);
        // One burst of noise barely shows
        s.add(&f(14_010_000, 100), 4);
        assert_eq!(s.db[100], -100.0);
        assert_eq!(s.lines, 2);
    }
}
