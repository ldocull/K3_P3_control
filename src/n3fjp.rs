//! N3FJP logger link (N3FJP TCP API, default port 1100).
//!
//! N3FJP is the TCP server; this app connects to it as a client and acts as N3FJP's rig
//! interface. Leave N3FJP's own rig interface set to None: this app owns the K3 serial port.
//!
//!  * K3 -> N3FJP: SENDRIGPOLL with the VFO A frequency and mode whenever they change (plus a
//!    keep-alive every few seconds), so N3FJP shows and logs the right band / mode / frequency.
//!  * N3FJP -> K3: clicking a DX spot, or typing a frequency in the Call field, makes N3FJP send
//!    CHANGEFREQ (only once it has seen at least one SENDRIGPOLL); that tunes VFO A.
//!    CHANGEMODE is honoured too.
//!  * DX spots: on connect we send RELAYDXSPOTS, and every DXSPOT N3FJP relays is added to
//!    the spot list that the panadapter draws as flags (see spots.rs).
//!
//! Every message is `<CMD>...</CMD>`, upper case; each one we send ends with CR+LF.
//! Reconnects automatically, so N3FJP can be started before or after this app.

use crate::comms::{RigState, SerialCmd};
use crate::rigctl::{band_of_hz, push_log};
use crate::spots::{self, SpotList};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Re-send the rig state this often even when nothing changed.
const KEEPALIVE: Duration = Duration::from_secs(3);
/// Wait between connection attempts while N3FJP is not reachable.
const RETRY: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone)]
struct Shared {
    rig: Arc<Mutex<RigState>>,
    tx: Sender<SerialCmd>,
    stop: Arc<AtomicBool>,
    app_running: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    log: Arc<Mutex<VecDeque<String>>>,
    spots: SpotList,
    // Commands from the UI waiting to go to N3FJP (complete `<CMD>..</CMD>` lines).
    outbox: Arc<Mutex<VecDeque<String>>>,
}

pub struct N3fjpLink {
    shared: Option<Shared>,
    worker: Option<JoinHandle<()>>,
    status: Arc<Mutex<String>>,
    // The log outlives start/stop so you can still read why something failed.
    log: Arc<Mutex<VecDeque<String>>>,
    connected: Arc<AtomicBool>,
    // DX spots relayed by N3FJP; kept across reconnects (old ones age out).
    spots: SpotList,
    outbox: Arc<Mutex<VecDeque<String>>>,
}

impl Default for N3fjpLink {
    fn default() -> Self {
        Self::new()
    }
}

impl N3fjpLink {
    pub fn new() -> Self {
        Self {
            shared: None,
            worker: None,
            status: Arc::new(Mutex::new("Stopped".to_string())),
            log: Arc::new(Mutex::new(VecDeque::new())),
            connected: Arc::new(AtomicBool::new(false)),
            spots: SpotList::default(),
            outbox: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// The DX spots N3FJP has relayed.
    pub fn spots(&self) -> &SpotList {
        &self.spots
    }

    /// Enabled (connected, or trying to connect).
    pub fn is_running(&self) -> bool {
        self.shared.is_some()
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    /// Put `call` in N3FJP's Call field and tab out of it (CALLTAB), so N3FJP runs its
    /// lookups (country, bearing, previous QSOs) as if it had been typed. Ignored while
    /// not connected.
    pub fn send_call(&self, call: &str) {
        let call: String = call
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '/')
            .collect::<String>()
            .to_uppercase();
        if call.is_empty() || !self.is_connected() {
            return;
        }
        let mut q = self.outbox.lock().unwrap();
        q.push_back(format!(
            "<CMD><UPDATE><CONTROL>TXTENTRYCALL</CONTROL><VALUE>{}</VALUE></CMD>
",
            call
        ));
        q.push_back("<CMD><ACTION><VALUE>CALLTAB</VALUE></CMD>
".to_string());
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().cloned().collect()
    }

    pub fn clear_log(&self) {
        self.log.lock().unwrap().clear();
    }

    /// Start (or restart) the link to N3FJP at `host:port`.
    pub fn start(
        &mut self,
        host: &str,
        port: u16,
        rig: Arc<Mutex<RigState>>,
        tx: Sender<SerialCmd>,
        app_running: Arc<AtomicBool>,
    ) {
        self.stop();
        let target = format!("{}:{}", host.trim(), port);
        let shared = Shared {
            rig,
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            app_running,
            connected: Arc::clone(&self.connected),
            status: Arc::clone(&self.status),
            log: Arc::clone(&self.log),
            spots: self.spots.clone(),
            outbox: Arc::clone(&self.outbox),
        };
        *self.status.lock().unwrap() = format!("Connecting to {}", target);
        push_log(&self.log, format!("link started ({})", target));
        let sh = shared.clone();
        self.worker = Some(thread::spawn(move || worker(target, sh)));
        self.shared = Some(shared);
    }

    pub fn stop(&mut self) {
        if let Some(sh) = self.shared.take() {
            sh.stop.store(true, Ordering::SeqCst);
            push_log(&self.log, "link stopped".to_string());
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.connected.store(false, Ordering::SeqCst);
        *self.status.lock().unwrap() = "Stopped".to_string();
    }
}

fn running(sh: &Shared) -> bool {
    !sh.stop.load(Ordering::SeqCst) && sh.app_running.load(Ordering::SeqCst)
}

fn set_status(sh: &Shared, s: String) {
    *sh.status.lock().unwrap() = s;
}

/// Sleep, but wake up promptly when the link is stopped.
fn sleep_while_running(sh: &Shared, d: Duration) {
    let end = Instant::now() + d;
    while running(sh) && Instant::now() < end {
        thread::sleep(Duration::from_millis(50));
    }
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

fn worker(target: String, sh: Shared) {
    // Only log a connect error when it changes, so a closed N3FJP doesn't flood the log.
    let mut last_err = String::new();
    while running(&sh) {
        match connect(&target) {
            Ok(stream) => {
                last_err.clear();
                sh.connected.store(true, Ordering::SeqCst);
                set_status(&sh, format!("Connected to N3FJP at {}", target));
                push_log(&sh.log, format!("connected to {}", target));
                let why = session(stream, &sh);
                sh.connected.store(false, Ordering::SeqCst);
                if running(&sh) {
                    push_log(&sh.log, format!("disconnected: {}", why));
                    set_status(&sh, format!("Disconnected from {} ({})", target, why));
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg != last_err {
                    push_log(&sh.log, format!("cannot connect to {}: {}", target, msg));
                    last_err = msg;
                }
                set_status(&sh, format!("Waiting for N3FJP at {} ({})", target, last_err));
            }
        }
        sleep_while_running(&sh, RETRY);
    }
}

/// One connected session. Returns why it ended.
fn session(mut stream: TcpStream, sh: &Shared) -> String {
    let _ = stream.set_nodelay(true);
    if let Err(e) = stream.set_read_timeout(Some(Duration::from_millis(100))) {
        return e.to_string();
    }

    let mut buf = String::new();
    let mut tmp = [0u8; 2048];
    let mut last_sent: Option<(i64, u8)> = None;
    let mut last_sent_at = Instant::now();

    // Ask N3FJP to forward DX spots (those that pass its DX Spotting filters).
    if let Err(e) = stream.write_all(b"<CMD><RELAYDXSPOTS><VALUE>TRUE</VALUE></CMD>\r\n") {
        return e.to_string();
    }
    push_log(&sh.log, "-> RELAYDXSPOTS TRUE".to_string());
    // Anything queued while disconnected is stale.
    sh.outbox.lock().unwrap().clear();

    while running(sh) {
        // ---- UI -> N3FJP ----
        let queued: Vec<String> = sh.outbox.lock().unwrap().drain(..).collect();
        for line in queued {
            if let Err(e) = stream.write_all(line.as_bytes()) {
                return e.to_string();
            }
            push_log(&sh.log, format!("-> {}", line.trim_end()));
            // The API asks for at least 5 ms after an ACTION before the next command.
            thread::sleep(Duration::from_millis(10));
        }

        // ---- N3FJP -> K3 ----
        match stream.read(&mut tmp) {
            Ok(0) => return "N3FJP closed the connection".to_string(),
            Ok(n) => {
                buf.push_str(&String::from_utf8_lossy(&tmp[..n]));
                while let Some(msg) = next_message(&mut buf) {
                    handle_message(&msg, sh);
                }
                if buf.len() > 65536 {
                    buf.clear();
                }
            }
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => return e.to_string(),
        }

        // ---- K3 -> N3FJP ----
        // Nothing is sent until the K3 is connected and has reported its mode.
        let snap = {
            let st = sh.rig.lock().unwrap();
            if st.connected {
                st.mode_a.map(|m| (st.frequency, m))
            } else {
                None
            }
        };
        if let Some((hz, mode)) = snap {
            if last_sent != Some((hz, mode)) || last_sent_at.elapsed() >= KEEPALIVE {
                let line = format!(
                    "<CMD><SENDRIGPOLL><FREQ>{}</FREQ><MODE>{}</MODE></CMD>\r\n",
                    mhz(hz),
                    n3fjp_mode(mode)
                );
                if let Err(e) = stream.write_all(line.as_bytes()) {
                    return e.to_string();
                }
                // Log band / mode changes only; every VFO step would flood the log.
                let prev = last_sent.map(|(f, m)| (band_of_hz(f), m));
                if prev != Some((band_of_hz(hz), mode)) {
                    push_log(
                        &sh.log,
                        format!("-> rig poll {} MHz {}", mhz(hz), n3fjp_mode(mode)),
                    );
                }
                last_sent = Some((hz, mode));
                last_sent_at = Instant::now();
            }
        }
    }
    // A lone CR+LF tells N3FJP we are disconnecting.
    let _ = stream.write_all(b"\r\n");
    "stopped".to_string()
}

/// Take the next complete `<CMD>...</CMD>` message out of `buf` (returns what is inside).
fn next_message(buf: &mut String) -> Option<String> {
    let Some(start) = buf.find("<CMD>") else {
        // No message start: drop the junk but keep a possible partial "<CMD" at the end.
        let mut keep = buf.len().saturating_sub(4);
        while !buf.is_char_boundary(keep) {
            keep += 1;
        }
        buf.drain(..keep);
        return None;
    };
    let body = start + "<CMD>".len();
    let end = body + buf[body..].find("</CMD>")?;
    let msg = buf[body..end].to_string();
    buf.drain(..end + "</CMD>".len());
    Some(msg)
}

/// Value of `<NAME>value</NAME>` inside a message.
fn tag<'a>(msg: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{}>", name);
    let close = format!("</{}>", name);
    let i = msg.find(&open)? + open.len();
    let j = i + msg[i..].find(&close)?;
    Some(msg[i..j].trim())
}

fn handle_message(msg: &str, sh: &Shared) {
    let id = msg
        .trim_start()
        .strip_prefix('<')
        .and_then(|s| s.split('>').next())
        .unwrap_or("");
    match id {
        "CHANGEFREQ" => {
            let Some(v) = tag(msg, "VALUE") else { return };
            let hz = v.parse::<f64>().map(|mhz| (mhz * 1_000_000.0).round() as i64);
            match hz {
                Ok(hz) if (100_000..=60_000_000).contains(&hz) => {
                    tune_vfo_a(sh, hz);
                    push_log(&sh.log, format!("<- CHANGEFREQ {} : VFO A -> {} Hz", v, hz));
                }
                _ => push_log(&sh.log, format!("<- CHANGEFREQ {} : ignored (out of range)", v)),
            }
        }
        "CHANGEMODE" => {
            let Some(v) = tag(msg, "VALUE") else { return };
            let freq = sh.rig.lock().unwrap().frequency;
            match k3_mode(v, freq) {
                Some(id) => {
                    sh.rig.lock().unwrap().mode_a = Some(id);
                    let _ = sh.tx.send(SerialCmd::Write(format!("MD{};MD;", id)));
                    push_log(&sh.log, format!("<- CHANGEMODE {} : MD{}", v, id));
                }
                None => push_log(&sh.log, format!("<- CHANGEMODE {} : ignored (unknown mode)", v)),
            }
        }
        "DXSPOT" => {
            if let Some(spot) = spots::parse_spot(msg) {
                push_log(&sh.log, format!("<- DXSPOT {} {} Hz", spot.call, spot.freq_hz));
                sh.spots.add(spot);
            }
        }
        "CALLTABEVENT" => {
            let call = tag(msg, "CALL").unwrap_or("?");
            match tag(msg, "BEARING") {
                Some(b) => push_log(&sh.log, format!("<- CALLTABEVENT {} bearing {}", call, b)),
                None => push_log(&sh.log, format!("<- CALLTABEVENT {}", call)),
            }
        }
        // READBMFRESPONSE (sent on every band / mode / frequency change) and the logging
        // events are not needed here.
        _ => {}
    }
}

/// Tune VFO A. Updates the cached state at once and gives the K3 time to settle if the band changed.
fn tune_vfo_a(sh: &Shared, hz: i64) {
    let old = {
        let mut st = sh.rig.lock().unwrap();
        std::mem::replace(&mut st.frequency, hz)
    };
    let _ = sh.tx.send(SerialCmd::Write(format!("FA000{:08};FA;", hz)));
    if band_of_hz(old) != band_of_hz(hz) {
        let _ = sh.tx.send(SerialCmd::Pause(500));
    }
}

/// Hz -> "14.074000" (N3FJP uses MHz).
fn mhz(hz: i64) -> String {
    let hz = hz.max(0);
    format!("{}.{:06}", hz / 1_000_000, hz % 1_000_000)
}

/// K3 mode id -> N3FJP mode name.
fn n3fjp_mode(id: u8) -> &'static str {
    match id {
        1 => "LSB",
        2 => "USB",
        3 | 7 => "CW",
        4 => "FM",
        5 => "AM",
        6 | 9 => "DIG",
        _ => "USB",
    }
}

/// N3FJP mode name -> K3 mode id. "SSB" / "PH" pick the usual sideband for the frequency.
fn k3_mode(name: &str, freq_hz: i64) -> Option<u8> {
    match name.to_ascii_uppercase().as_str() {
        "LSB" => Some(1),
        "USB" => Some(2),
        "SSB" | "PH" => Some(if freq_hz < 10_000_000 { 1 } else { 2 }),
        "CW" => Some(3),
        "FM" => Some(4),
        "AM" => Some(5),
        "DIG" | "DATA" | "RTTY" | "FT8" | "FT4" | "PSK" | "PSK31" | "JT65" => Some(6),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_messages_including_partial_and_junk() {
        let mut buf = String::from(
            "\r\n<CMD><CHANGEFREQ><VALUE>14.07</VALUE></CMD><CMD><READBMFRESPONSE><BAND>20",
        );
        assert_eq!(next_message(&mut buf).unwrap(), "<CHANGEFREQ><VALUE>14.07</VALUE>");
        assert!(next_message(&mut buf).is_none()); // second one is incomplete
        buf.push_str("</BAND></CMD>");
        assert_eq!(next_message(&mut buf).unwrap(), "<READBMFRESPONSE><BAND>20</BAND>");
        assert!(buf.is_empty());

        let mut junk = String::from("garbage<CM");
        assert!(next_message(&mut junk).is_none());
        junk.push_str("D><CHANGEMODE><VALUE>CW</VALUE></CMD>");
        assert_eq!(next_message(&mut junk).unwrap(), "<CHANGEMODE><VALUE>CW</VALUE>");
    }

    #[test]
    fn reads_tags_and_formats_mhz() {
        assert_eq!(tag("<CHANGEFREQ><VALUE> 21.446 </VALUE>", "VALUE"), Some("21.446"));
        assert_eq!(tag("<CHANGEFREQ>", "VALUE"), None);
        assert_eq!(mhz(14_074_000), "14.074000");
        assert_eq!(mhz(7_228_020), "7.228020");
        assert_eq!(k3_mode("ssb", 7_200_000), Some(1));
        assert_eq!(k3_mode("PH", 14_200_000), Some(2));
    }
}
