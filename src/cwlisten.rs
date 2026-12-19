//! Runs the CW decoder (`cwdecode`) on the radio's audio (`audio`) and puts the text in the
//! CW decode line, where the K3's own decoder puts its text.

use crate::audio;
use crate::comms::RigState;
use crate::cwdecode::{CwDecoder, Heard};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Audio is left out this long after transmitting (sidetone, the receiver coming back).
const AFTER_TX: Duration = Duration::from_millis(250);

#[derive(Clone, Default)]
pub struct Status {
    pub text: String,
    pub ok: bool,
    pub heard: Heard,
}

#[derive(Default)]
pub struct CwListener {
    /// The input it reads ("" when stopped)
    device: String,
    status: Arc<Mutex<Status>>,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl CwListener {
    /// Listen to `device`; None stops. Nothing happens when it already does.
    pub fn set(&mut self, device: Option<&str>, rig: &Arc<Mutex<RigState>>, ctx: &egui::Context) {
        let want = device.unwrap_or("");
        if want == self.device {
            return;
        }
        // The old worker sees its flag within two seconds at most: do not hold up the window
        self.running.store(false, Ordering::SeqCst);
        self.handle = None;
        self.device = want.to_string();
        self.status = Arc::default();
        if want.is_empty() {
            return;
        }
        self.running = Arc::new(AtomicBool::new(true));
        let (running, status) = (Arc::clone(&self.running), Arc::clone(&self.status));
        let (device, rig, ctx) = (self.device.clone(), Arc::clone(rig), ctx.clone());
        self.handle = Some(thread::spawn(move || listen(&device, &running, &status, &rig, &ctx)));
    }

    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
}

impl Drop for CwListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn listen(
    device: &str,
    running: &AtomicBool,
    status: &Mutex<Status>,
    rig: &Mutex<RigState>,
    ctx: &egui::Context,
) {
    let mut decoder: Option<(u32, CwDecoder)> = None;
    let mut sent: Option<Instant> = None;
    audio::read_input(
        device,
        running,
        |text, ok| {
            let mut st = status.lock().unwrap();
            st.text = text;
            st.ok = ok;
            ctx.request_repaint();
        },
        |samples, rate| {
            if decoder.as_ref().is_none_or(|d| d.0 != rate) {
                decoder = Some((rate, CwDecoder::new(rate)));
            }
            let Some((_, dec)) = decoder.as_mut() else { return };
            let (pitch, is_tx) = {
                let st = rig.lock().unwrap();
                (st.cw_pitch_hz.unwrap_or(600) as f32, st.is_tx)
            };
            // Not our own sending
            let text = if is_tx {
                let first = sent.is_none();
                sent = Some(Instant::now());
                if first { dec.pause() } else { String::new() }
            } else if sent.is_some_and(|t| t.elapsed() < AFTER_TX) {
                String::new()
            } else {
                sent = None;
                dec.push(samples, pitch)
            };
            let heard = dec.heard();
            let mut st = status.lock().unwrap();
            let changed = st.heard.wpm.map(f32::round) != heard.wpm.map(f32::round);
            st.heard = heard;
            drop(st);
            if !text.is_empty() && running.load(Ordering::SeqCst) {
                rig.lock().unwrap().add_cw_text(&text);
            }
            if changed || !text.is_empty() {
                ctx.request_repaint();
            }
        },
    );
}
