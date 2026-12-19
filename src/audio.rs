//! The radio's received audio, from a sound-card input: the USB sound of an FT-710, or an
//! interface on another radio's data jack or line output.

use crate::iq;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Wait this long before trying an input again that is not there or went away.
const RETRY: Duration = Duration::from_secs(3);

/// Read `device` until `running` is cleared: mono blocks with their sample rate go to
/// `block`, what is going on to `status` (text, working). An input that is missing or stops
/// (a USB plug pulled, a radio switched off) is tried again until it is back.
pub fn read_input(
    device: &str,
    running: &AtomicBool,
    mut status: impl FnMut(String, bool),
    mut block: impl FnMut(&[f32], u32),
) {
    while running.load(Ordering::SeqCst) {
        if let Err(e) = read_once(device, running, &mut status, &mut block) {
            status(e, false);
        }
        let since = Instant::now();
        while running.load(Ordering::SeqCst) && since.elapsed() < RETRY {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn read_once(
    name: &str,
    running: &AtomicBool,
    status: &mut impl FnMut(String, bool),
    block: &mut impl FnMut(&[f32], u32),
) -> Result<(), String> {
    let device = cpal::default_host()
        .input_devices()
        .map_err(|e| e.to_string())?
        .find(|d| d.name().is_ok_and(|n| n == name))
        .ok_or_else(|| format!("sound input \"{}\" not found", name))?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let rate = config.sample_rate().0;
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(64);
    let stream = iq::build_stream(&device, &config, tx)?;
    stream.play().map_err(|e| e.to_string())?;
    let mut heard = false;
    while running.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(pairs) => {
                if !heard {
                    heard = true;
                    status(format!("{}, {} Hz", name, rate), true);
                }
                // Some interfaces carry the audio on one channel only, others on both
                let mono: Vec<f32> = pairs.chunks_exact(2).map(|p| (p[0] + p[1]) / 2.0).collect();
                block(&mono, rate);
            }
            Err(_) => return Err(format!("no sound coming from \"{}\"", name)),
        }
    }
    Ok(())
}
