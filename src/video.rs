//! P3 SVGA video capture (nokhwa) background worker.

use nokhwa::{
    pixel_format::RgbFormat,
    utils::{CameraIndex, RequestedFormat, RequestedFormatType},
    Camera,
};
use eframe::egui;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// Most frames per second decoded and shown. The P3 display doesn't need more, and
/// every frame skipped saves a full JPEG decode, a colour conversion and a GPU upload.
const VIDEO_MAX_FPS: u64 = 25;

/// A frame already converted to egui's format on the video thread,
/// so the UI thread only has to upload it.
pub struct VideoFrame {
    pub image: egui::ColorImage,
}

pub struct VideoStatus {
    pub connected: bool,
    pub msg: String,
}

pub fn detect_cameras() -> Vec<u32> {
    match nokhwa::query(nokhwa::utils::ApiBackend::Auto) {
        Ok(devs) if !devs.is_empty() => (0..devs.len() as u32).collect(),
        _ => vec![0, 1, 2, 3],
    }
}

fn close_camera_cleanly(cam_opt: &mut Option<Camera>) {
    if let Some(mut c) = cam_opt.take() {
        let _ = c.stop_stream();
        drop(c);
        thread::sleep(Duration::from_millis(150));
    }
}

pub fn video_worker(
    mut source_idx: u32,
    source_rx: Receiver<u32>,
    frame_tx: Sender<VideoFrame>,
    status_tx: Sender<VideoStatus>,
    running: Arc<AtomicBool>,
    // false when no P3 is fitted: the camera is released and nothing is captured
    enabled: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    let frame_interval = Duration::from_millis(1000 / VIDEO_MAX_FPS);
    let mut last_shown = Instant::now() - frame_interval;

    let open_cam = |idx: u32| -> Option<Camera> {
        let index = CameraIndex::Index(idx);
        let req = RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
        let mut cam = Camera::new(index, req).ok()?;
        cam.open_stream().ok()?;
        Some(cam)
    };

    let mut cam = if enabled.load(Ordering::SeqCst) {
        open_cam(source_idx)
    } else {
        None
    };
    let _ = status_tx.send(VideoStatus {
        connected: cam.is_some(),
        msg: if cam.is_some() {
            format!("VID: #{}", source_idx)
        } else {
            format!("VID Offline (#{})", source_idx)
        },
    });

    let mut fail_streak: u32 = 0;

    while running.load(Ordering::SeqCst) {
        if !enabled.load(Ordering::SeqCst) {
            // No P3: let go of the capture device and idle until it is switched back on
            if cam.is_some() {
                close_camera_cleanly(&mut cam);
                let _ = status_tx.send(VideoStatus {
                    connected: false,
                    msg: "VID off (no P3)".to_string(),
                });
            }
            while let Ok(new_idx) = source_rx.try_recv() {
                source_idx = new_idx;
            }
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        if let Ok(new_idx) = source_rx.try_recv() {
            source_idx = new_idx;
            close_camera_cleanly(&mut cam);
            cam = open_cam(source_idx);
            fail_streak = 0;
            let _ = status_tx.send(VideoStatus {
                connected: cam.is_some(),
                msg: if cam.is_some() {
                    format!("VID: #{}", source_idx)
                } else {
                    format!("VID Offline (#{})", source_idx)
                },
            });
        }

        if let Some(c) = cam.as_mut() {
            match c.frame() {
                Ok(frame) => {
                    fail_streak = 0;
                    // frame() blocks until the camera delivers, so the stream keeps draining;
                    // only decode the frames we will actually show.
                    if last_shown.elapsed() < frame_interval {
                        continue;
                    }
                    last_shown = Instant::now();
                    if let Ok(decoded) = frame.decode_image::<RgbFormat>() {
                        let size = [decoded.width() as usize, decoded.height() as usize];
                        let image = egui::ColorImage::from_rgb(size, decoded.as_raw());
                        if frame_tx.send(VideoFrame { image }).is_ok() {
                            // Wake the UI just for this frame (no fixed 60 fps redraw needed)
                            ctx.request_repaint();
                        }
                    }
                }
                Err(_) => {
                    fail_streak += 1;
                    thread::sleep(Duration::from_millis(20));
                    if fail_streak >= 25 {
                        close_camera_cleanly(&mut cam);
                        fail_streak = 0;
                        let _ = status_tx.send(VideoStatus {
                            connected: false,
                            msg: format!("VID Reconnecting (#{})...", source_idx),
                        });
                    }
                }
            }
        } else {
            thread::sleep(Duration::from_millis(500));
            if !running.load(Ordering::SeqCst) {
                break;
            }
            cam = open_cam(source_idx);
            if cam.is_some() {
                fail_streak = 0;
                let _ = status_tx.send(VideoStatus {
                    connected: true,
                    msg: format!("VID: #{}", source_idx),
                });
            }
        }
    }

    close_camera_cleanly(&mut cam);
}
