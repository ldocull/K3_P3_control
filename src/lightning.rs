//! Lightning proximity alert from NOAA's GOES Geostationary Lightning Mapper (GLM).
//!
//! GLM on GOES-East (GOES-19) and GOES-West (GOES-18) reports every lightning flash it sees
//! over the Americas. NOAA publishes the Level 2 "LCFA" product as one small NetCDF-4 file
//! every 20 seconds, free and public domain, in its open-data buckets on AWS:
//! `https://noaa-goes19.s3.amazonaws.com/GLM-L2-LCFA/<year>/<day of year>/<hour>/...nc`.
//!
//! The worker lists the bucket for files newer than the last one it read, downloads each
//! (about 250 KB, so roughly 45 MB an hour), reads the flash positions with the pure-Rust
//! `netcdf-reader`, and measures each flash's distance from the centre of the station's grid
//! square. Any flash inside the radius raises an alert for the UI.
//!
//! Flashes typically show up 30-60 s after they happen, positions are good to about 5 miles,
//! and GLM sees most but not all lightning. A convenience, not a safety device.

use crate::rigctl::push_log;
use netcdf_reader::NcFile;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How often to look for new files (GLM writes one every 20 s).
const POLL: Duration = Duration::from_secs(20);
/// Flashes older than this are not alerted on (e.g. a backlog after a network outage).
const MAX_FLASH_AGE_SECS: u64 = 300;
/// GOES product times count seconds from 2000-01-01 12:00 UTC.
const J2000_UNIX: f64 = 946_728_000.0;
const EARTH_RADIUS_MI: f64 = 3958.8;

/// Flashes inside the radius, from one GLM file.
#[derive(Clone, Debug)]
pub struct Alert {
    pub distance_mi: f64,
    pub bearing_deg: f64,
    pub flashes: usize,
    /// When the nearest flash happened (Unix seconds).
    pub unix: u64,
}

/// The nearest flash seen recently, at any distance (for the status line).
#[derive(Clone, Debug)]
pub struct Nearest {
    pub distance_mi: f64,
    pub bearing_deg: f64,
    pub unix: u64,
}

#[derive(Clone)]
struct Shared {
    stop: Arc<AtomicBool>,
    app_running: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    log: Arc<Mutex<VecDeque<String>>>,
    alert: Arc<Mutex<Option<Alert>>>,
    nearest: Arc<Mutex<Option<Nearest>>>,
}

impl Shared {
    fn running(&self) -> bool {
        !self.stop.load(Ordering::SeqCst) && self.app_running.load(Ordering::SeqCst)
    }
    fn set_status(&self, s: String) {
        *self.status.lock().unwrap() = s;
    }
    fn log(&self, s: String) {
        push_log(&self.log, s);
    }
    fn sleep(&self, d: Duration) {
        let end = std::time::Instant::now() + d;
        while self.running() && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

pub struct LightningMonitor {
    stop: Option<Arc<AtomicBool>>,
    worker: Option<JoinHandle<()>>,
    status: Arc<Mutex<String>>,
    log: Arc<Mutex<VecDeque<String>>>,
    alert: Arc<Mutex<Option<Alert>>>,
    nearest: Arc<Mutex<Option<Nearest>>>,
}

impl Default for LightningMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl LightningMonitor {
    pub fn new() -> Self {
        Self {
            stop: None,
            worker: None,
            status: Arc::new(Mutex::new("Off".to_string())),
            log: Arc::new(Mutex::new(VecDeque::new())),
            alert: Arc::new(Mutex::new(None)),
            nearest: Arc::new(Mutex::new(None)),
        }
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().cloned().collect()
    }

    /// The newest alert not yet shown, if any.
    pub fn take_alert(&self) -> Option<Alert> {
        self.alert.lock().unwrap().take()
    }

    /// Start (or restart) watching for flashes within `radius_mi` of (`lat`, `lon`).
    pub fn start(&mut self, lat: f64, lon: f64, radius_mi: f64, app_running: Arc<AtomicBool>) {
        self.stop();
        let stop = Arc::new(AtomicBool::new(false));
        let sh = Shared {
            stop: Arc::clone(&stop),
            app_running,
            status: Arc::clone(&self.status),
            log: Arc::clone(&self.log),
            alert: Arc::clone(&self.alert),
            nearest: Arc::clone(&self.nearest),
        };
        *self.nearest.lock().unwrap() = None;
        self.alert.lock().unwrap().take();
        let (bucket, sat) = bucket_for(lon);
        sh.log(format!(
            "watching {:.2}, {:.2} radius {:.0} mi ({})",
            lat, lon, radius_mi, sat
        ));
        sh.set_status(format!("Starting ({})", sat));
        self.worker = Some(thread::spawn(move || {
            worker(lat, lon, radius_mi, bucket, sat, sh)
        }));
        self.stop = Some(stop);
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            s.store(true, Ordering::SeqCst);
            push_log(&self.log, "stopped".to_string());
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        *self.status.lock().unwrap() = "Off".to_string();
    }
}

// ---------------------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------------------

fn worker(lat: f64, lon: f64, radius_mi: f64, bucket: &str, sat: &str, sh: Shared) {
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("K3_P3/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            sh.set_status(format!("HTTP client error: {}", e));
            return;
        }
    };
    let mut last_key: Option<String> = None;
    let mut last_err = String::new();
    while sh.running() {
        match poll_once(&client, bucket, &mut last_key, lat, lon, radius_mi, &sh) {
            Ok(()) => {
                last_err.clear();
                let file_time = last_key
                    .as_deref()
                    .and_then(key_start_hms)
                    .unwrap_or_else(|| "--".to_string());
                let near = match sh.nearest.lock().unwrap().as_ref() {
                    Some(n) => format!(
                        "; nearest flash {:.0} mi {} at {}Z",
                        n.distance_mi,
                        compass(n.bearing_deg),
                        hhmm_utc(n.unix)
                    ),
                    None => String::new(),
                };
                sh.set_status(format!("Watching {} GLM, file {}Z{}", sat, file_time, near));
            }
            Err(e) => {
                if e != last_err {
                    sh.log(format!("poll failed: {}", e));
                    last_err = e.clone();
                }
                sh.set_status(format!("Poll failed ({}), retrying", e));
            }
        }
        sh.sleep(POLL);
    }
}

/// Read every file newer than `last_key` (on the first poll, only the last minute's).
fn poll_once(
    client: &reqwest::blocking::Client,
    bucket: &str,
    last_key: &mut Option<String>,
    lat: f64,
    lon: f64,
    radius_mi: f64,
    sh: &Shared,
) -> Result<(), String> {
    let now = unix_now();
    // The previous hour too, so no file is missed across the top of the hour.
    let mut prefixes = vec![hour_prefix(now.saturating_sub(120)), hour_prefix(now)];
    prefixes.dedup();
    let mut keys: Vec<String> = Vec::new();
    for p in &prefixes {
        keys.extend(list_keys(client, bucket, p, last_key.as_deref())?);
    }
    keys.sort();
    keys.dedup();
    if last_key.is_none() && keys.len() > 3 {
        keys.drain(..keys.len() - 3);
    }
    for key in keys {
        if !sh.running() {
            break;
        }
        let url = format!("https://{}.s3.amazonaws.com/{}", bucket, key);
        let bytes = client
            .get(&url)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
            .map_err(|e| e.to_string())?;
        match read_flashes(bytes.to_vec()) {
            Ok(flashes) => check_flashes(&flashes, lat, lon, radius_mi, sh),
            // A bad file is skipped, not retried forever
            Err(e) => sh.log(format!("could not read {}: {}", key, e)),
        }
        *last_key = Some(key);
    }
    Ok(())
}

/// Keys under `prefix` that sort after `after` (S3 ListObjectsV2, anonymous).
fn list_keys(
    client: &reqwest::blocking::Client,
    bucket: &str,
    prefix: &str,
    after: Option<&str>,
) -> Result<Vec<String>, String> {
    let url = format!("https://{}.s3.amazonaws.com/", bucket);
    let mut q: Vec<(&str, &str)> = vec![("list-type", "2"), ("prefix", prefix)];
    if let Some(a) = after {
        q.push(("start-after", a));
    }
    let body = client
        .get(&url)
        .query(&q)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(|e| e.to_string())?;
    Ok(xml_keys(&body))
}

fn xml_keys(body: &str) -> Vec<String> {
    body.split("<Key>")
        .skip(1)
        .filter_map(|s| s.split("</Key>").next())
        .filter(|k| k.ends_with(".nc"))
        .map(|k| k.to_string())
        .collect()
}

/// One flash: latitude, longitude (degrees), time (Unix seconds).
#[derive(Clone, Copy, Debug)]
pub struct Flash {
    pub lat: f64,
    pub lon: f64,
    pub unix: u64,
}

/// The good-quality flashes in one GLM L2 LCFA file.
fn read_flashes(bytes: Vec<u8>) -> Result<Vec<Flash>, String> {
    let f = NcFile::from_vec(bytes).map_err(|e| e.to_string())?;
    let lat = f
        .read_variable_unpacked("flash_lat")
        .map_err(|e| e.to_string())?;
    let lon = f
        .read_variable_unpacked("flash_lon")
        .map_err(|e| e.to_string())?;
    let offs = f
        .read_variable_unpacked("flash_time_offset_of_first_event")
        .map_err(|e| e.to_string())?;
    // 0 = good; anything else is a degraded or suspect flash
    let quality: Option<Vec<f64>> = f
        .read_variable_as_f64("flash_quality_flag")
        .ok()
        .map(|a| a.iter().copied().collect());
    let product_time = f
        .read_variable_as_f64("product_time")
        .map_err(|e| e.to_string())?
        .iter()
        .next()
        .copied()
        .ok_or("no product_time")?;
    let base = J2000_UNIX + product_time;
    let mut out = Vec::with_capacity(lat.len());
    for (i, ((&la, &lo), &off)) in lat.iter().zip(lon.iter()).zip(offs.iter()).enumerate() {
        if let Some(q) = &quality {
            if q.get(i).is_some_and(|&v| v != 0.0) {
                continue;
            }
        }
        if !la.is_finite() || !lo.is_finite() {
            continue;
        }
        let t = base + if off.is_finite() { off } else { 0.0 };
        out.push(Flash {
            lat: la,
            lon: lo,
            unix: t.max(0.0) as u64,
        });
    }
    Ok(out)
}

fn check_flashes(flashes: &[Flash], lat: f64, lon: f64, radius_mi: f64, sh: &Shared) {
    let now = unix_now();
    let mut nearest: Option<(f64, Flash)> = None;
    let mut inside = 0usize;
    for fl in flashes {
        if now.saturating_sub(fl.unix) > MAX_FLASH_AGE_SECS {
            continue;
        }
        let d = distance_mi(lat, lon, fl.lat, fl.lon);
        if d <= radius_mi {
            inside += 1;
        }
        if nearest.as_ref().is_none_or(|(nd, _)| d < *nd) {
            nearest = Some((d, *fl));
        }
    }
    let Some((d, fl)) = nearest else { return };
    let bearing = bearing_deg(lat, lon, fl.lat, fl.lon);
    *sh.nearest.lock().unwrap() = Some(Nearest {
        distance_mi: d,
        bearing_deg: bearing,
        unix: fl.unix,
    });
    if inside > 0 {
        sh.log(format!(
            "ALERT: {} flash(es) within {:.0} mi, nearest {:.1} mi {} at {}Z",
            inside,
            radius_mi,
            d,
            compass(bearing),
            hhmm_utc(fl.unix)
        ));
        *sh.alert.lock().unwrap() = Some(Alert {
            distance_mi: d,
            bearing_deg: bearing,
            flashes: inside,
            unix: fl.unix,
        });
    }
}

// ---------------------------------------------------------------------------------------
// Geography and time
// ---------------------------------------------------------------------------------------

/// Centre of a 4- or 6-character Maidenhead grid square ("EM69", "EM69wx") as (lat, lon).
pub fn grid_to_latlon(grid: &str) -> Option<(f64, f64)> {
    let g: Vec<char> = grid.trim().chars().collect();
    if g.len() != 4 && g.len() != 6 {
        return None;
    }
    let field = |c: char| {
        let u = c.to_ascii_uppercase();
        ('A'..='R').contains(&u).then(|| (u as u8 - b'A') as f64)
    };
    let digit = |c: char| c.to_digit(10).map(|d| d as f64);
    let sub = |c: char| {
        let l = c.to_ascii_lowercase();
        ('a'..='x').contains(&l).then(|| (l as u8 - b'a') as f64)
    };
    let mut lon = -180.0 + field(g[0])? * 20.0 + digit(g[2])? * 2.0;
    let mut lat = -90.0 + field(g[1])? * 10.0 + digit(g[3])?;
    if g.len() == 6 {
        lon += sub(g[4])? * (5.0 / 60.0) + 2.5 / 60.0;
        lat += sub(g[5])? * (2.5 / 60.0) + 1.25 / 60.0;
    } else {
        lon += 1.0;
        lat += 0.5;
    }
    Some((lat, lon))
}

/// Roughly the area GLM covers between GOES-East and GOES-West.
pub fn in_coverage(lat: f64, lon: f64) -> bool {
    lat.abs() <= 55.0 && (-170.0..=-15.0).contains(&lon)
}

/// GOES-East (GOES-19) for most of North and South America, GOES-West (GOES-18) for the
/// far west and the Pacific.
fn bucket_for(lon: f64) -> (&'static str, &'static str) {
    if lon >= -110.0 {
        ("noaa-goes19", "GOES-19")
    } else {
        ("noaa-goes18", "GOES-18")
    }
}

/// Great-circle distance in statute miles.
pub fn distance_mi(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_MI * a.sqrt().min(1.0).asin()
}

/// Initial bearing from point 1 to point 2, degrees true (0-360).
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dl = (lon2 - lon1).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

pub fn compass(deg: f64) -> &'static str {
    const P: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    P[(((deg % 360.0) + 11.25) / 22.5) as usize % 16]
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "HH:MM" UTC.
pub fn hhmm_utc(unix: u64) -> String {
    let s = unix % 86_400;
    format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
}

/// "GLM-L2-LCFA/2026/340/19/" for the hour containing `unix`.
fn hour_prefix(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let year = civil_year(days);
    let doy = days - crate::spotparse::days_from_civil(year, 1, 1) + 1;
    format!(
        "GLM-L2-LCFA/{:04}/{:03}/{:02}/",
        year,
        doy,
        (unix % 86_400) / 3600
    )
}

/// The year containing `days` since 1970-01-01.
fn civil_year(days: i64) -> i64 {
    let mut y = 1970 + days / 366;
    while crate::spotparse::days_from_civil(y + 1, 1, 1) <= days {
        y += 1;
    }
    y
}

/// "19:40:00" from a GLM key's start time ("..._s20263401940000_e...").
fn key_start_hms(key: &str) -> Option<String> {
    let s = key.split("_s").nth(1)?;
    let hms = s.get(7..13)?;
    Some(format!("{}:{}:{}", &hms[0..2], &hms[2..4], &hms[4..6]))
}

// ---------------------------------------------------------------------------------------
// Morse on the PC sound
// ---------------------------------------------------------------------------------------

/// Play `text` in Morse at `wpm` and `tone_hz` through the PC's sound, on its own thread.
/// The whole message is rendered as one WAV clip, so the timing is exact (Windows sleeps
/// and separate beeps are not).
pub fn play_morse(text: &str, wpm: u32, tone_hz: u32) {
    let wav = morse_wav(text, wpm, tone_hz);
    thread::spawn(move || play_wav(&wav));
}

const SAMPLE_RATE: u32 = 22_050;
/// Rise / fall of each element, so it starts and stops without a click.
const EDGE_MS: f64 = 5.0;
/// Silence first, so the sound device is awake before the first element.
const LEAD_MS: f64 = 80.0;

/// Standard (PARIS) timing at `wpm`: dit 1 unit, dah 3, 1 between the elements of a
/// letter, 3 between letters, 7 between words; 1 unit = 1200 / wpm ms.
fn morse_wav(text: &str, wpm: u32, tone_hz: u32) -> Vec<u8> {
    let unit_ms = 1200.0 / f64::from(wpm.max(5));
    // (on, length in units)
    let mut plan: Vec<(bool, f64)> = Vec::new();
    for (wi, word) in text.to_ascii_uppercase().split_whitespace().enumerate() {
        if wi > 0 {
            plan.push((false, 4.0)); // 3 already follow the last letter: 7 in all
        }
        for ch in word.chars() {
            let Some(code) = morse_code(ch) else { continue };
            for (i, el) in code.chars().enumerate() {
                if i > 0 {
                    plan.push((false, 1.0));
                }
                plan.push((true, if el == '-' { 3.0 } else { 1.0 }));
            }
            plan.push((false, 3.0));
        }
    }

    let sr = f64::from(SAMPLE_RATE);
    let to_samples = |ms: f64| (ms * sr / 1000.0).round() as usize;
    let mut samples: Vec<i16> = vec![0; to_samples(LEAD_MS)];
    let edge = to_samples(EDGE_MS).max(1);
    let w = 2.0 * std::f64::consts::PI * f64::from(tone_hz) / sr;
    for (on, units) in plan {
        let n = to_samples(units * unit_ms);
        if !on {
            samples.extend(std::iter::repeat_n(0, n));
            continue;
        }
        for k in 0..n {
            // Raised-cosine edges
            let env = if k < edge {
                0.5 - 0.5 * (std::f64::consts::PI * k as f64 / edge as f64).cos()
            } else if k >= n.saturating_sub(edge) {
                let r = (n - k) as f64;
                0.5 - 0.5 * (std::f64::consts::PI * r / edge as f64).cos()
            } else {
                1.0
            };
            samples.push((0.5 * env * (w * k as f64).sin() * f64::from(i16::MAX)) as i16);
        }
    }

    // 16-bit mono PCM WAV
    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // bytes per second
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

fn morse_code(c: char) -> Option<&'static str> {
    Some(match c {
        'A' => ".-",
        'B' => "-...",
        'C' => "-.-.",
        'D' => "-..",
        'E' => ".",
        'F' => "..-.",
        'G' => "--.",
        'H' => "....",
        'I' => "..",
        'J' => ".---",
        'K' => "-.-",
        'L' => ".-..",
        'M' => "--",
        'N' => "-.",
        'O' => "---",
        'P' => ".--.",
        'Q' => "--.-",
        'R' => ".-.",
        'S' => "...",
        'T' => "-",
        'U' => "..-",
        'V' => "...-",
        'W' => ".--",
        'X' => "-..-",
        'Y' => "-.--",
        'Z' => "--..",
        _ => return None,
    })
}

/// Play a WAV clip held in memory and wait for it to finish (Windows PlaySound).
#[cfg(windows)]
fn play_wav(wav: &[u8]) {
    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(sound: *const u8, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const SND_SYNC: u32 = 0x0000;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    // SAFETY: with SND_MEMORY the first argument points at a complete WAV image, which
    // `wav` holds for the whole (synchronous) call.
    unsafe {
        PlaySoundW(
            wav.as_ptr(),
            std::ptr::null_mut(),
            SND_SYNC | SND_MEMORY | SND_NODEFAULT,
        );
    }
}

#[cfg(not(windows))]
fn play_wav(_wav: &[u8]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_centres() {
        let (lat, lon) = grid_to_latlon("EM69wx").unwrap();
        assert!((lat - 39.979167).abs() < 1e-4, "{}", lat);
        assert!((lon - -86.125).abs() < 1e-4, "{}", lon);
        let (lat, lon) = grid_to_latlon("FN31").unwrap();
        assert!((lat - 41.5).abs() < 1e-9 && (lon - -73.0).abs() < 1e-9);
        assert!(grid_to_latlon("EM6").is_none());
        assert!(grid_to_latlon("ZZ99aa").is_none());
    }

    #[test]
    fn distances_and_bearings() {
        // Indianapolis -> Chicago, about 165 statute miles, NW
        let d = distance_mi(39.7684, -86.1581, 41.8781, -87.6298);
        assert!((d - 165.0).abs() < 3.0, "{}", d);
        assert_eq!(compass(bearing_deg(39.7684, -86.1581, 41.8781, -87.6298)), "NNW");
        assert_eq!(compass(359.0), "N");
        assert_eq!(compass(90.0), "E");
    }

    /// Talks to NOAA: `cargo test -- --ignored live_glm --nocapture`
    #[test]
    #[ignore]
    fn live_glm() {
        let client = reqwest::blocking::Client::new();
        let now = unix_now();
        let keys = list_keys(&client, "noaa-goes19", &hour_prefix(now.saturating_sub(60)), None)
            .unwrap();
        let key = keys.last().expect("no GLM files listed");
        let url = format!("https://noaa-goes19.s3.amazonaws.com/{}", key);
        let bytes = client.get(url).send().unwrap().bytes().unwrap().to_vec();
        let flashes = read_flashes(bytes).unwrap();
        let (lat, lon) = grid_to_latlon("EM69wx").unwrap();
        let nearest = flashes
            .iter()
            .map(|f| (distance_mi(lat, lon, f.lat, f.lon), f))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        println!(
            "{}: {} flashes, {} s old; nearest to EM69wx {:?}",
            key,
            flashes.len(),
            now.saturating_sub(flashes.first().map(|f| f.unix).unwrap_or(0)),
            nearest.map(|(d, f)| (d.round(), compass(bearing_deg(lat, lon, f.lat, f.lon))))
        );
    }

    #[test]
    fn morse_timing() {
        // QRN: Q 13 units + 3, R 7 + 3, N 5 + 3 = 34 units; 100 ms each at 12 WPM
        let wav = morse_wav("QRN", 12, 700);
        let samples = (wav.len() - 44) / 2;
        let ms = samples as f64 * 1000.0 / f64::from(SAMPLE_RATE);
        assert!((ms - (LEAD_MS + 3400.0)).abs() < 2.0, "{}", ms);
        assert_eq!(&wav[0..4], b"RIFF");
    }

    #[test]
    fn prefixes_and_keys() {
        // 2026-12-06 19:40:00 UTC is day 340
        assert_eq!(hour_prefix(1_796_586_000), "GLM-L2-LCFA/2026/340/19/");
        assert_eq!(hour_prefix(1_767_225_600), "GLM-L2-LCFA/2026/001/00/");
        let k = "GLM-L2-LCFA/2026/340/19/OR_GLM-L2-LCFA_G19_s20263401940000_e20263401940200_c20263401940223.nc";
        assert_eq!(key_start_hms(k).as_deref(), Some("19:40:00"));
        let xml = format!("<ListBucketResult><Contents><Key>{}</Key></Contents></ListBucketResult>", k);
        assert_eq!(xml_keys(&xml), vec![k.to_string()]);
    }
}
