//! Spot feeds besides N3FJP: a DX cluster node over telnet, and POTA activator spots.
//!
//! Both run on their own thread, add to the shared `SpotList`, keep a short activity log,
//! and stop promptly when turned off or when the app exits (same pattern as n3fjp.rs).
//!
//! **DX cluster** (DXSpider, AR-Cluster, CC Cluster: they all send `DX de ...` lines).
//! Connects to host:port, answers the login prompt with your callsign (and the password
//! prompt, if the node asks for one), then sends the "commands after login" (by default
//! `sh/dx 30`, so the panadapter fills at once instead of starting empty). Reconnects on
//! its own if the node drops the connection.
//!
//! **POTA**: polls https://api.pota.app/spot/activator (no login) every N seconds. Each
//! poll returns every current activator spot; their spot times are kept, so the age limit
//! and the "fresh" colouring work as for the other feeds.

use crate::rigctl::push_log;
use crate::spotparse::{self, RawSpot};
use crate::spots::{Spot, SpotList, SpotSource};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const RETRY: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// If no login prompt shows up, send the callsign anyway after this long.
const LOGIN_WAIT: Duration = Duration::from_secs(6);
pub const POTA_URL: &str = "https://api.pota.app/spot/activator";

/// What a feed worker shares with the UI.
#[derive(Clone)]
struct Common {
    stop: Arc<AtomicBool>,
    app_running: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    log: Arc<Mutex<VecDeque<String>>>,
    spots: SpotList,
}

impl Common {
    fn running(&self) -> bool {
        !self.stop.load(Ordering::SeqCst) && self.app_running.load(Ordering::SeqCst)
    }
    fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap() = s.into();
    }
    fn log(&self, s: impl Into<String>) {
        push_log(&self.log, s.into());
    }
    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        while self.running() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A start/stop-able feed: the worker thread plus the state the UI reads.
pub struct Feed {
    name: &'static str,
    stop: Option<Arc<AtomicBool>>,
    worker: Option<JoinHandle<()>>,
    connected: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    log: Arc<Mutex<VecDeque<String>>>,
    spots: SpotList,
}

impl Feed {
    pub fn new(name: &'static str, spots: SpotList) -> Self {
        Self {
            name,
            stop: None,
            worker: None,
            connected: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new("Off".to_string())),
            log: Arc::new(Mutex::new(VecDeque::new())),
            spots,
        }
    }

    pub fn is_running(&self) -> bool {
        self.stop.is_some()
    }
    /// Connected (cluster) / last poll succeeded (POTA).
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }
    pub fn log_lines(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().cloned().collect()
    }
    pub fn clear_log(&self) {
        self.log.lock().unwrap().clear();
    }

    fn begin(&mut self, app_running: Arc<AtomicBool>) -> Common {
        self.stop();
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(Arc::clone(&stop));
        Common {
            stop,
            app_running,
            connected: Arc::clone(&self.connected),
            status: Arc::clone(&self.status),
            log: Arc::clone(&self.log),
            spots: self.spots.clone(),
        }
    }

    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
            push_log(&self.log, format!("{} stopped", self.name));
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.connected.store(false, Ordering::SeqCst);
        *self.status.lock().unwrap() = "Off".to_string();
    }

    /// Start (or restart) the DX cluster telnet feed.
    pub fn start_cluster(&mut self, cfg: ClusterSettings, app_running: Arc<AtomicBool>) {
        let c = self.begin(app_running);
        c.set_status(format!("Connecting to {}:{}", cfg.host, cfg.port));
        c.log(format!("cluster started ({}:{} as {})", cfg.host, cfg.port, cfg.call));
        self.worker = Some(thread::spawn(move || cluster_worker(cfg, c)));
    }

    /// Start (or restart) the POTA poller.
    pub fn start_pota(&mut self, poll_secs: u32, max_age: Duration, app_running: Arc<AtomicBool>) {
        let c = self.begin(app_running);
        c.set_status("Polling api.pota.app");
        c.log(format!("POTA started (every {} s)", poll_secs));
        let every = Duration::from_secs(u64::from(poll_secs.clamp(30, 600)));
        self.worker = Some(thread::spawn(move || pota_worker(every, max_age, c)));
    }
}

// ---------------------------------------------------------------------------------------
// DX cluster
// ---------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct ClusterSettings {
    pub host: String,
    pub port: u16,
    pub call: String,
    pub password: String,
    /// One command per line, sent after login.
    pub login_cmds: String,
}

fn connect(target: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "host not found");
    for addr in target.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn cluster_worker(cfg: ClusterSettings, c: Common) {
    let target = format!("{}:{}", cfg.host.trim(), cfg.port);
    if cfg.host.trim().is_empty() || cfg.call.trim().is_empty() {
        c.set_status("Set the cluster host and your callsign first");
        c.log("not started: host or callsign missing");
        return;
    }
    let mut last_err = String::new();
    while c.running() {
        match connect(&target) {
            Ok(stream) => {
                last_err.clear();
                c.connected.store(true, Ordering::SeqCst);
                c.set_status(format!("Connected to {}", target));
                c.log(format!("connected to {}", target));
                let why = cluster_session(stream, &cfg, &c);
                c.connected.store(false, Ordering::SeqCst);
                if c.running() {
                    c.log(format!("disconnected: {}", why));
                    c.set_status(format!("Disconnected from {} ({}), retrying", target, why));
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg != last_err {
                    c.log(format!("cannot connect to {}: {}", target, msg));
                    last_err = msg;
                }
                c.set_status(format!("Waiting for {} ({})", target, last_err));
            }
        }
        c.sleep(RETRY);
    }
}

/// Telnet option negotiation: refuse everything (WONT / DONT) and strip it from the text.
fn strip_telnet(data: &[u8], reply: &mut Vec<u8>) -> Vec<u8> {
    const IAC: u8 = 255;
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == IAC && i + 1 < data.len() {
            let cmd = data[i + 1];
            match cmd {
                251 | 252 | 253 | 254 if i + 2 < data.len() => {
                    // WILL/WONT -> DONT, DO/DONT -> WONT
                    let opt = data[i + 2];
                    if cmd == 251 {
                        reply.extend_from_slice(&[IAC, 254, opt]);
                    } else if cmd == 253 {
                        reply.extend_from_slice(&[IAC, 252, opt]);
                    }
                    i += 3;
                }
                IAC => {
                    out.push(IAC);
                    i += 2;
                }
                _ => i += 2,
            }
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

fn cluster_session(mut stream: TcpStream, cfg: &ClusterSettings, c: &Common) -> String {
    let _ = stream.set_nodelay(true);
    if let Err(e) = stream.set_read_timeout(Some(Duration::from_millis(200))) {
        return e.to_string();
    }
    let started = Instant::now();
    let mut buf = String::new();
    let mut tmp = [0u8; 4096];
    let mut sent_call = false;
    let mut sent_password = false;
    let mut sent_cmds = false;
    let mut call_sent_at: Option<Instant> = None;
    // A prompt that arrived as a whole line (some nodes end it with a newline)
    let mut login_line = false;
    let mut password_line = false;
    let mut batch: Vec<Spot> = Vec::new();
    let mut last_flush = Instant::now();

    let send = |stream: &mut TcpStream, text: &str| -> io::Result<()> {
        stream.write_all(format!("{}\r\n", text).as_bytes())
    };

    while c.running() {
        match stream.read(&mut tmp) {
            Ok(0) => return "the node closed the connection".to_string(),
            Ok(n) => {
                let mut reply = Vec::new();
                let clean = strip_telnet(&tmp[..n], &mut reply);
                if !reply.is_empty() {
                    let _ = stream.write_all(&reply);
                }
                buf.push_str(&String::from_utf8_lossy(&clean));
            }
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => return e.to_string(),
        }

        // Complete lines
        while let Some(nl) = buf.find('\n') {
            let line: String = buf.drain(..=nl).collect();
            let line = line.trim_end();
            let spot = spotparse::parse_dx_de(line).or_else(|| spotparse::parse_sh_dx(line));
            match spot {
                Some(raw) => batch.push(to_spot(SpotSource::Cluster, raw, Instant::now())),
                None => {
                    login_line |= !sent_call && spotparse::is_login_prompt(line);
                    password_line |= sent_call && spotparse::is_password_prompt(line);
                    let t = line.trim();
                    if !t.is_empty() && !sent_cmds {
                        // The node's greeting is worth seeing when a login goes wrong
                        c.log(format!("<- {}", t.chars().take(100).collect::<String>()));
                    }
                }
            }
        }
        if buf.len() > 65536 {
            buf.clear();
        }

        // Login: the prompt is the unfinished last line
        if !sent_call
            && (login_line || spotparse::is_login_prompt(&buf) || started.elapsed() > LOGIN_WAIT)
        {
            if let Err(e) = send(&mut stream, cfg.call.trim()) {
                return e.to_string();
            }
            c.log(format!("-> {}", cfg.call.trim()));
            sent_call = true;
            call_sent_at = Some(Instant::now());
            buf.clear();
        } else if sent_call
            && !sent_password
            && (password_line || spotparse::is_password_prompt(&buf))
        {
            if cfg.password.is_empty() {
                c.log("node asked for a password, but none is set");
            }
            if let Err(e) = send(&mut stream, &cfg.password) {
                return e.to_string();
            }
            c.log("-> (password)");
            sent_password = true;
            buf.clear();
        } else if !sent_cmds
            && call_sent_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3))
        {
            // Logged in (no more prompts for a few seconds): send the user's commands
            for cmd in cfg.login_cmds.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if let Err(e) = send(&mut stream, cmd) {
                    return e.to_string();
                }
                c.log(format!("-> {}", cmd));
                thread::sleep(Duration::from_millis(100));
            }
            sent_cmds = true;
            c.set_status(format!("Logged in to {}:{} as {}", cfg.host.trim(), cfg.port, cfg.call.trim()));
        }

        // Hand spots over a few times a second (sh/dx sends a burst of them)
        if !batch.is_empty() && last_flush.elapsed() > Duration::from_millis(300) {
            c.log(format!("<- {} spot(s), last {}", batch.len(), batch[batch.len() - 1].call));
            c.spots.add_many(std::mem::take(&mut batch));
            last_flush = Instant::now();
        }
    }
    let _ = send(&mut stream, "bye");
    "stopped".to_string()
}

fn to_spot(source: SpotSource, raw: RawSpot, received: Instant) -> Spot {
    let mut s = Spot::new(source, raw.call, raw.freq_hz, received);
    s.time = raw.time;
    s.mode = raw.mode;
    s.spotter = raw.spotter;
    s.comment = raw.comment;
    s
}

// ---------------------------------------------------------------------------------------
// POTA
// ---------------------------------------------------------------------------------------

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn pota_worker(every: Duration, max_age: Duration, c: Common) {
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("Radio_Head/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(cl) => cl,
        Err(e) => {
            c.set_status(format!("HTTP client error: {}", e));
            return;
        }
    };
    let mut last_err = String::new();
    while c.running() {
        match fetch_pota(&client, max_age) {
            Ok(spots) => {
                last_err.clear();
                c.connected.store(true, Ordering::SeqCst);
                let n = spots.len();
                c.spots.add_many(spots);
                c.set_status(format!("{} activator spot(s) at last poll", n));
            }
            Err(e) => {
                c.connected.store(false, Ordering::SeqCst);
                if e != last_err {
                    c.log(format!("POTA poll failed: {}", e));
                    last_err = e.clone();
                }
                c.set_status(format!("POTA poll failed ({}), retrying", e));
            }
        }
        c.sleep(every);
    }
}

fn fetch_pota(client: &reqwest::blocking::Client, max_age: Duration) -> Result<Vec<Spot>, String> {
    let resp = client.get(POTA_URL).send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let body = resp.text().map_err(|e| e.to_string())?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let now = unix_now();
    let mut out = Vec::new();
    for v in list {
        if let Some(s) = pota_spot(&v, now, max_age) {
            out.push(s);
        }
    }
    Ok(out)
}

/// One entry of the POTA spot list -> Spot (None if unusable or older than `max_age`).
fn pota_spot(v: &serde_json::Value, now: u64, max_age: Duration) -> Option<Spot> {
    let text = |k: &str| -> String {
        match v.get(k) {
            Some(serde_json::Value::String(s)) => s.trim().to_string(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    };
    if v.get("invalid").and_then(|x| x.as_bool()) == Some(true) {
        return None;
    }
    let call = text("activator").to_ascii_uppercase();
    if call.is_empty() {
        return None;
    }
    let freq_hz = spotparse::khz_to_hz(&text("frequency"))?;
    let spot_unix = spotparse::iso_utc_to_unix(&text("spotTime")).unwrap_or(now);
    let age = Duration::from_secs(now.saturating_sub(spot_unix));
    if age >= max_age {
        return None;
    }
    let received = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);

    let reference = text("reference");
    let mut park = text("parkName");
    if park.is_empty() {
        park = text("name");
    }
    let mut comment = reference;
    if !park.is_empty() {
        comment.push_str(&format!(" {}", park));
    }
    let loc = text("locationDesc");
    if !loc.is_empty() {
        comment.push_str(&format!(" ({})", loc));
    }
    let remark = text("comments");
    if !remark.is_empty() {
        comment.push_str(&format!(" - {}", remark));
    }

    let mut s = Spot::new(SpotSource::Pota, call, freq_hz, received);
    s.mode = text("mode");
    s.spotter = text("spotter");
    s.comment = comment.trim().to_string();
    // "2026-12-06T11:15:48" -> "11:15"
    let t = text("spotTime");
    if let Some((_, hms)) = t.split_once('T') {
        s.time = hms.chars().take(5).collect();
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telnet_negotiation_is_refused_and_stripped() {
        let mut reply = Vec::new();
        let out = strip_telnet(&[255, 253, 24, b'l', b'o', 255, 251, 1, b'g'], &mut reply);
        assert_eq!(out, b"log");
        assert_eq!(reply, vec![255, 252, 24, 255, 254, 1]);
    }

    #[test]
    fn pota_entry() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"spotId":1,"activator":"dg8wa","frequency":"14061","mode":"CW",
                "reference":"DE-0603","parkName":null,"name":"Some Park",
                "spotTime":"2026-12-06T11:15:48","spotter":"RK3TD-#",
                "comments":"RBN 29 dB","locationDesc":"DE-HE"}"#,
        )
        .unwrap();
        let now = spotparse::iso_utc_to_unix("2026-12-06T11:20:00").unwrap();
        let s = pota_spot(&v, now, Duration::from_secs(900)).unwrap();
        assert_eq!(s.call, "DG8WA");
        assert_eq!(s.freq_hz, 14_061_000);
        assert_eq!(s.time, "11:15");
        assert_eq!(s.comment, "DE-0603 Some Park (DE-HE) - RBN 29 dB");
        assert!(s.received.elapsed() >= Duration::from_secs(250));
        // Too old
        assert!(pota_spot(&v, now + 3600, Duration::from_secs(900)).is_none());
    }
}
