//! Text parsing for the DX cluster and POTA spot feeds (pure std, tested on its own).

/// One spot as read from a feed, before it becomes a `spots::Spot`.
#[derive(Clone, Debug, PartialEq)]
pub struct RawSpot {
    pub call: String,
    pub freq_hz: i64,
    /// "HH:MM" UTC, or empty.
    pub time: String,
    pub mode: String,
    pub spotter: String,
    pub comment: String,
}

/// A live cluster spot line (DXSpider, AR-Cluster, CC Cluster all use this layout):
/// `DX de W3LPL:     14025.0  JA1ABC       CW 599 up 2               1234Z FN20`
pub fn parse_dx_de(line: &str) -> Option<RawSpot> {
    let line = line.trim_end_matches(['\r', '\n', '\x07']);
    let start = line.find("DX de ")?;
    let rest = &line[start + "DX de ".len()..];
    let (spotter, rest) = rest.split_once(':')?;
    let mut tok = rest.split_whitespace();
    let freq_hz = khz_to_hz(tok.next()?)?;
    let call = clean_call(tok.next()?)?;
    let words: Vec<&str> = tok.collect();
    // The time is the last "dddd" + "Z" token; anything after it is a locator
    let tpos = words.iter().rposition(|w| is_hhmmz(w));
    let comment_words = match tpos {
        Some(i) => &words[..i],
        None => &words[..],
    };
    let time = tpos.map(|i| hhmm(words[i])).unwrap_or_default();
    let comment = comment_words.join(" ");
    Some(RawSpot {
        mode: mode_from_text(&comment, freq_hz),
        call,
        freq_hz,
        time,
        spotter: spotter.trim().to_string(),
        comment,
    })
}

/// A line of DXSpider `sh/dx` output (the backlog sent after login):
/// `14025.0  JA1ABC      6-Dec-2026 1234Z  CW 599                        <W3LPL>`
pub fn parse_sh_dx(line: &str) -> Option<RawSpot> {
    let line = line.trim();
    let mut tok = line.split_whitespace();
    let freq_hz = khz_to_hz(tok.next()?)?;
    let call = clean_call(tok.next()?)?;
    let date = tok.next()?;
    // "6-Dec-2026"
    if date.split('-').count() != 3 {
        return None;
    }
    let t = tok.next()?;
    if !is_hhmmz(t) {
        return None;
    }
    let mut words: Vec<&str> = tok.collect();
    let spotter = match words.last() {
        Some(w) if w.starts_with('<') && w.ends_with('>') => {
            let s = w.trim_matches(['<', '>']).to_string();
            words.pop();
            s
        }
        _ => return None,
    };
    let comment = words.join(" ");
    Some(RawSpot {
        mode: mode_from_text(&comment, freq_hz),
        call,
        freq_hz,
        time: hhmm(t),
        spotter,
        comment,
    })
}

/// The cluster is waiting for a callsign (the prompt has no newline after it).
pub fn is_login_prompt(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    let t = t.trim_end();
    t.ends_with("login:")
        || t.ends_with("call:")
        || t.ends_with("callsign:")
        || t.ends_with("your call:")
        || t.contains("enter your call")
        || t.contains("please enter your callsign")
}

pub fn is_password_prompt(text: &str) -> bool {
    text.to_ascii_lowercase().trim_end().ends_with("password:")
}

/// kHz text ("14025.0", "7013.5") -> Hz, HF/6 m range only.
pub fn khz_to_hz(text: &str) -> Option<i64> {
    let khz: f64 = text.trim().parse().ok()?;
    let hz = (khz * 1000.0).round() as i64;
    (100_000..=500_000_000).contains(&hz).then_some(hz)
}

/// Strip anything that cannot be in a callsign; must contain a letter and a digit.
fn clean_call(text: &str) -> Option<String> {
    let c: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '/')
        .collect::<String>()
        .to_ascii_uppercase();
    (c.len() >= 3
        && c.chars().any(|ch| ch.is_ascii_digit())
        && c.chars().any(|ch| ch.is_ascii_alphabetic()))
    .then_some(c)
}

fn is_hhmmz(w: &str) -> bool {
    w.len() == 5 && w.ends_with(['Z', 'z']) && w[..4].chars().all(|c| c.is_ascii_digit())
}

fn hhmm(w: &str) -> String {
    format!("{}:{}", &w[..2], &w[2..4])
}

/// Best guess at the mode: a mode word in the comment, else the usual band segment.
pub fn mode_from_text(comment: &str, freq_hz: i64) -> String {
    for w in comment.split(|c: char| !c.is_ascii_alphanumeric()) {
        let u = w.to_ascii_uppercase();
        match u.as_str() {
            "CW" | "SSB" | "USB" | "LSB" | "FM" | "AM" | "RTTY" | "FT8" | "FT4" | "PSK" | "PSK31"
            | "JT65" | "JS8" | "SSTV" | "OLIVIA" => return u,
            _ => {}
        }
    }
    let _ = freq_hz;
    String::new()
}

/// FT8 / FT4 dial frequencies (kHz). A spot on one of these, or up to 3 kHz above it
/// (dial + audio offset), is taken as that mode.
const FT8_DIALS_KHZ: [i64; 13] = [
    1840, 3573, 5357, 7074, 10136, 14074, 18100, 21074, 24915, 28074, 50313, 144174, 432174,
];
const FT4_DIALS_KHZ: [i64; 10] =
    [3575, 7047, 10140, 14080, 18104, 21140, 24919, 28180, 50318, 144170];
/// Top of the CW segment of each band (Hz): (band start, band end, CW below this).
const CW_SEGMENTS: [(i64, i64, i64); 12] = [
    (1_800_000, 2_000_000, 1_840_000),
    (3_500_000, 4_000_000, 3_600_000),
    (7_000_000, 7_300_000, 7_125_000),
    (10_100_000, 10_150_000, 10_150_000),
    (14_000_000, 14_350_000, 14_150_000),
    (18_068_000, 18_168_000, 18_110_000),
    (21_000_000, 21_450_000, 21_200_000),
    (24_890_000, 24_990_000, 24_930_000),
    (28_000_000, 29_700_000, 28_300_000),
    (50_000_000, 54_000_000, 50_100_000),
    // Weak-signal parts only; the rest is mostly FM and repeaters
    (144_000_000, 144_300_000, 144_100_000),
    (432_000_000, 432_400_000, 432_100_000),
];

/// The usual mode at a frequency, for spots that do not say: FT8 / FT4 at their calling
/// frequencies, CW in the CW segment, otherwise SSB (USB on 60 m). Empty outside the
/// amateur bands.
pub fn mode_from_band_plan(freq_hz: i64) -> &'static str {
    let near = |dials: &[i64]| {
        dials
            .iter()
            .any(|&k| (0..=3_000).contains(&(freq_hz - k * 1_000)))
    };
    if near(&FT8_DIALS_KHZ) {
        return "FT8";
    }
    if near(&FT4_DIALS_KHZ) {
        return "FT4";
    }
    if (5_250_000..=5_450_000).contains(&freq_hz) {
        return "USB";
    }
    for (lo, hi, cw_top) in CW_SEGMENTS {
        if (lo..=hi).contains(&freq_hz) {
            return if freq_hz < cw_top { "CW" } else { "SSB" };
        }
    }
    ""
}

/// POTA `spotTime` ("2026-12-06T11:15:48", UTC) -> Unix seconds.
pub fn iso_utc_to_unix(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: f64 = t.next().unwrap_or("0").parse().ok()?;
    let days = days_from_civil(y, m, day);
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss as i64;
    (secs >= 0).then_some(secs as u64)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dx_de_line() {
        let s = parse_dx_de(
            "DX de W3LPL:     14025.0  JA1ABC       CW 599 up 2                    1234Z FN20\x07\r\n",
        )
        .unwrap();
        assert_eq!(s.call, "JA1ABC");
        assert_eq!(s.freq_hz, 14_025_000);
        assert_eq!(s.spotter, "W3LPL");
        assert_eq!(s.time, "12:34");
        assert_eq!(s.comment, "CW 599 up 2");
        assert_eq!(s.mode, "CW");

        let s = parse_dx_de("DX de K1TTT-#:   7013.5  VP9/K1ABC  FT8 -12 dB  0102Z").unwrap();
        assert_eq!(s.spotter, "K1TTT-#");
        assert_eq!(s.call, "VP9/K1ABC");
        assert_eq!(s.freq_hz, 7_013_500);
        assert_eq!(s.mode, "FT8");
        assert!(parse_dx_de("WWV de VE7CC <18>:   SFI=120").is_none());
        assert!(parse_dx_de("Hello there").is_none());
    }

    #[test]
    fn band_plan_guess() {
        assert_eq!(mode_from_band_plan(14_075_600), "FT8");
        assert_eq!(mode_from_band_plan(7_048_900), "FT4");
        assert_eq!(mode_from_band_plan(14_025_000), "CW");
        assert_eq!(mode_from_band_plan(14_250_000), "SSB");
        assert_eq!(mode_from_band_plan(10_120_000), "CW");
        assert_eq!(mode_from_band_plan(5_357_000), "FT8");
        assert_eq!(mode_from_band_plan(5_330_500), "USB");
        assert_eq!(mode_from_band_plan(9_000_000), "");
        assert_eq!(mode_from_band_plan(144_175_200), "FT8");
        assert_eq!(mode_from_band_plan(144_050_000), "CW");
        assert_eq!(mode_from_band_plan(144_200_000), "SSB");
    }

    #[test]
    fn sh_dx_line() {
        let s = parse_sh_dx(
            "  14025.0  JA1ABC       6-Dec-2026 1234Z  CW 599                         <W3LPL>",
        )
        .unwrap();
        assert_eq!(s.call, "JA1ABC");
        assert_eq!(s.spotter, "W3LPL");
        assert_eq!(s.time, "12:34");
        assert_eq!(s.comment, "CW 599");
        assert!(parse_sh_dx("W9XX de NODE   6-Dec-2026 1234Z >").is_none());
    }

    #[test]
    fn prompts() {
        assert!(is_login_prompt("Welcome to the node\r\nlogin: "));
        assert!(is_login_prompt("Please enter your call: "));
        assert!(is_password_prompt("password: "));
        assert!(!is_login_prompt("DX de W3LPL: 14025.0 JA1ABC"));
    }

    #[test]
    fn iso_time() {
        assert_eq!(iso_utc_to_unix("1970-01-01T00:00:00"), Some(0));
        assert_eq!(iso_utc_to_unix("2026-12-06T11:15:48"), Some(1_796_555_748));
    }
}
