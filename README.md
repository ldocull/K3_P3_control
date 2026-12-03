# K3_P3 Control

A Windows desktop app for the **Elecraft K3** and **P3 panadapter**. It shows the P3's
SVGA video on your PC screen and lets you tune the K3 by clicking, dragging or scrolling
right on the panadapter display. It also has the main K3 front-panel functions, the K3
meters, CW/data decode, and a pop-out window for the WR9R antenna switch and KAT500 tuner.

Written in Rust with [egui](https://github.com/emilk/egui).
Author: Larry O'Cull, WR9R.
---

<img width="1922" height="1048" alt="Capture" src="https://github.com/user-attachments/assets/ef75bfda-9d03-472c-8da2-c93d58dc2057" />

<img width="1922" height="1048" alt="Capture3" src="https://github.com/user-attachments/assets/ea165fe0-fd2a-491a-a2eb-ad5926092183" />

<img width="1922" height="1048" alt="Capture2" src="https://github.com/user-attachments/assets/345dcb0e-10eb-4e55-870f-ab978a373641" />

---

## What you need

- **Elecraft K3** connected to the PC by a serial (CAT) port. The default is COM4 at
  38400 baud. You can change this in the app.
- **Elecraft P3 with the SVGA option**. Its video output goes into a **USB video capture
  device**, which Windows sees as a camera.
- *(Optional)* a **WR9R remote antenna switch** (HTTP) and/or an **Elecraft KAT500**
  tuner on the network (TCP port 4627).

## Features

**Panadapter tuning**
- **Click** anywhere on the P3 display to tune there.
- **Click and drag** to sweep the VFO with the mouse. Updates are throttled to about
  25 per second, and the exact final frequency is sent on release.
- **Scroll wheel** steps the VFO up or down.
- A **cursor line and readout** show the frequency under the mouse. The line is yellow
  for VFO A and markers, and cyan for VFO B. The readout includes the sideband offset:
  ±1.5 kHz for USB/LSB/DATA.

**VFO A / VFO B**
- Click a VFO card to choose which VFO the mouse tunes.
- **Double-click** a card to open a dialog where you can type a frequency in kHz and
  pick a band and/or mode. Double-click a band or mode to apply it at once.
- In split, the cards are marked RX (A) and TX (B).

**Front-panel buttons**
- A/B, A=B, SPLIT
- SPOT
- TUNE, which is click on / click off. It transmits a carrier and is always turned off
  when you exit the app.
- SUB, the sub receiver on/off. This needs the KRX3 sub receiver.

**P3 controls**
- Span: 2K, 10K, 50K, 100K and 200K
- Marker A / Marker B / QSY / Markers off
- SCALE (left slider, 10–80 dB) and REF level (right slider, −170 to +10 dBm)

**Other**
- K3 triple meters (S / PWR / SWR) with peak hold. You can turn these off.
- CW / data text decode ticker, which uses the K3's `TB;` command.
- TX/RX indicator, plus CAT and video connection status.
- Dark or light theme and a *Stay on Top* option.
- **Station window**: WR9R antenna selector (5 antennas) and KAT500 tuner remote.

## Building

Install Rust from [rustup.rs](https://rustup.rs), then from the project folder:

```
cargo build --release
```

The program ends up in `target\release\`. You can also run `make.bat`.

`build.rs` embeds `wr9r.ico` and the version information into the Windows `.exe`.

## First run

1. Start the app and open the **VID** list at the bottom. Pick the capture device the
   P3 is connected to.
2. Pick the K3's **COM** port and **Baud** rate.
3. Click **Apply & Save**.

## Settings files

The app creates these files in the folder it runs from:

| File | What it stores |
|---|---|
| `p3_config.json` | COM port, baud rate, video source, window size and position, theme, sliders |
| `station_config.json` | IP addresses of the antenna switch and the KAT500 |

Both are personal to your station, so they are left out of the repo by `.gitignore`.

Default addresses: antenna switch `192.168.1.201`, KAT500 `192.168.1.67`.

## Project layout

```
build.rs        Windows icon / version embedding
Cargo.toml      Dependencies
make.bat        Build script
wr9r.ico        App icon
src/
  main.rs       Main window, VFO dialog, panadapter tuning
  comms.rs      Serial CAT thread, rig state, band/mode tables
  video.rs      P3 video capture thread
  meters.rs     K3 triple meters and peak hold
  widgets.rs    VFO cards and buttons
  station.rs    Antenna switch and KAT500 pop-out window
  config.rs     Saved settings (p3_config.json)
```

## K3 / P3 commands used

| Function | Commands |
|---|---|
| Frequency | `FA` / `FB` (11 digits) |
| Band | `BN` (VFO A only; VFO B's band follows its frequency) |
| Mode | `MD` / `MD$` (1 LSB, 2 USB, 3 CW, 4 FM, 5 AM, 6 DATA, 7 CW-R, 9 DATA-R) |
| Split | `FT` / `FR` |
| Buttons | `SWT11` A/B, `SWT13` A=B, `SWH13` SPLIT, `SWT42` SPOT, `SWH16` TUNE, `RX` end TUNE |
| Sub receiver | `SB0` / `SB1` |
| Tuning steps | `UP` / `DN`, `UPB` / `DNB` |
| Text decode | `TB`, `TT0` |
| P3 | `#SPN`, `#SCL`, `#REF`, `#MKA` / `#MKB`, `#MFA` / `#MFB`, `#QSY` |

After a band change, the app waits 500 ms so the K3 can settle before it sends the next
command.

## Still to check on the radio

- TUNE turning off cleanly with `RX;`
- Setting VFO B (`FB`) across bands
- Split indicator
- SUB button on a K3 without a sub receiver
- How click-and-drag tuning feels
- VFO B band/mode readback (`BN$;`, `MD$;`)

---

73, WR9R
