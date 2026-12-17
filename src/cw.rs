//! Sending CW from text with the K3's own keyer (`KY` command).
//!
//! The K3 keys the text at its keyer speed (KS) and stops at once if the paddle is touched.
//! `KY` takes up to 24 characters at a time, and `KY;` answers KY0 (room in the buffer) or
//! KY1 (full), so text is fed in small pieces, each sent only after the K3 says it has room.
//!
//! The K3 sends these characters as prosigns: `=` BT, `+` AR, `(` KN, `*` SK, `%` AS, `!` VE.
//! `<` `>` `@` would change the K3's TX state or end the message, and `;` would end the
//! command, so those are dropped. Messages may contain `{MYCALL}` and `{CALL}`.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Characters per `KY` command (the K3 takes up to 24).
const CHUNK: usize = 16;
/// Give up waiting for a `KY;` answer after this long and carry on.
const REPLY_TIMEOUT: Duration = Duration::from_millis(400);
/// When the K3's buffer is full, ask again after this long.
const FULL_RETRY: Duration = Duration::from_millis(250);
/// How much of the sent text the typing window keeps.
const SENT_KEEP: usize = 400;

/// An F-key message.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CwMacro {
    pub label: String,
    pub text: String,
}

/// F1-F10 out of the box.
pub fn default_macros() -> Vec<CwMacro> {
    [
        ("CQ", "CQ CQ CQ DE {MYCALL} {MYCALL} K"),
        ("Call", "{CALL} DE {MYCALL} K"),
        ("RST", "{CALL} DE {MYCALL} = TNX FER CALL = UR RST 599 599 = {CALL} DE {MYCALL} K"),
        ("TU 73", "{CALL} TU 73 DE {MYCALL} *"),
        ("MyCall", "{MYCALL}"),
        ("HisCall", "{CALL}"),
        ("AGN", "AGN?"),
        ("QRZ", "QRZ? DE {MYCALL} K"),
        ("QRL?", "QRL?"),
        ("73", "73 TU *"),
    ]
    .into_iter()
    .map(|(l, t)| CwMacro {
        label: l.to_string(),
        text: t.to_string(),
    })
    .collect()
}

/// Values for the tokens in a message.
pub struct Tokens<'a> {
    pub my_call: &'a str,
    pub call: &'a str,
    pub nr: &'a str,
    /// The other operator's name ({NAME} or {OP}).
    pub name: &'a str,
}

/// Fill in `{MYCALL}`, `{CALL}`, `{NR}` and `{NAME}` / `{OP}` (either case).
pub fn expand(template: &str, t: &Tokens) -> String {
    let mut out = template.to_string();
    for (token, value) in [
        ("{MYCALL}", t.my_call),
        ("{CALL}", t.call),
        ("{NR}", t.nr),
        ("{NAME}", t.name),
        ("{OP}", t.name),
    ] {
        while let Some(i) = out.to_ascii_uppercase().find(token) {
            out.replace_range(i..i + token.len(), value.trim());
        }
    }
    out
}

/// A contest serial number as sent: padded to `digits` (0 = as is), and with cut numbers
/// (T for 0, N for 9) if asked.
pub fn format_serial(nr: u32, digits: u8, cut: bool) -> String {
    let s = format!("{:0width$}", nr, width = usize::from(digits));
    if cut {
        s.chars()
            .map(|c| match c {
                '0' => 'T',
                '9' => 'N',
                c => c,
            })
            .collect()
    } else {
        s
    }
}

pub fn needs_my_call(template: &str) -> bool {
    template.to_ascii_uppercase().contains("{MYCALL}")
}

pub fn needs_call(template: &str) -> bool {
    template.to_ascii_uppercase().contains("{CALL}")
}

pub fn needs_nr(template: &str) -> bool {
    template.to_ascii_uppercase().contains("{NR}")
}

pub fn needs_name(template: &str) -> bool {
    let u = template.to_ascii_uppercase();
    u.contains("{NAME}") || u.contains("{OP}")
}

/// The name as sent on CW: its first word ("Larry O'Cull" -> "Larry"), or empty.
pub fn first_name(full: &str) -> String {
    full.split_whitespace().next().unwrap_or("").to_string()
}

/// Text as the K3 should get it: upper case, single spaces, only characters that are safe
/// inside `KY` (letters, digits, punctuation and the prosign characters).
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = c.to_ascii_uppercase();
        match c {
            'A'..='Z' | '0'..='9' => out.push(c),
            '.' | ',' | '?' | '/' | '-' | '=' | '+' | '(' | ')' | '*' | '%' | '!' | '\''
            | '"' | ':' | '&' | '$' | '_' => out.push(c),
            c if c.is_whitespace() && !out.is_empty() && !out.ends_with(' ') => out.push(' '),
            // ; < > @ and anything else
            _ => {}
        }
    }
    out
}

/// What the keyer is doing about the K3's buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wait {
    /// Free to send.
    Ready,
    /// Sent something ending in `KY;`; waiting for the answer numbered `after` + 1.
    Reply { after: u64, since: Instant },
    /// The buffer was full; ask again at this time.
    Retry(Instant),
}

/// Text waiting to go to the K3, fed in as the K3 has room.
pub struct CwKeyer {
    queue: String,
    sent: String,
    wait: Wait,
    last_activity: Option<Instant>,
}

impl Default for CwKeyer {
    fn default() -> Self {
        Self::new()
    }
}

impl CwKeyer {
    pub fn new() -> Self {
        Self {
            queue: String::new(),
            sent: String::new(),
            wait: Wait::Ready,
            last_activity: None,
        }
    }

    /// Add text to send (cleaned; a space separates it from what is already queued).
    pub fn enqueue(&mut self, text: &str) {
        let t = clean(text);
        if t.is_empty() {
            return;
        }
        let last = self.queue.chars().last().or(self.sent.chars().last());
        if last.is_some_and(|c| c != ' ') {
            self.queue.push(' ');
        }
        self.queue.push_str(&t);
        self.last_activity = Some(Instant::now());
    }

    /// Characters not yet handed to the K3.
    pub fn pending(&self) -> &str {
        &self.queue
    }

    /// Recently sent text (oldest first).
    pub fn sent(&self) -> &str {
        &self.sent
    }

    /// Sending now, or within the last `d`.
    pub fn active_within(&self, d: Duration) -> bool {
        !self.queue.is_empty() || self.last_activity.is_some_and(|t| t.elapsed() < d)
    }

    /// Drop everything not yet sent, and return the command that stops the K3 sending
    /// what it already has (EOT, "quickly terminates transmission").
    pub fn stop(&mut self) -> String {
        self.queue.clear();
        self.wait = Wait::Ready;
        self.last_activity = None;
        "KY \u{4};".to_string()
    }

    /// Call often (every frame): the next command for the K3, if one is due.
    /// `replies` / `full` are the K3's latest `KY;` answer count and state.
    pub fn pump(&mut self, replies: u64, full: bool) -> Option<String> {
        let now = Instant::now();
        match self.wait {
            Wait::Reply { after, since } => {
                if replies != after {
                    // Fresh answer
                    self.wait = if full {
                        Wait::Retry(now + FULL_RETRY)
                    } else {
                        Wait::Ready
                    };
                } else if since.elapsed() >= REPLY_TIMEOUT {
                    self.wait = Wait::Ready;
                } else {
                    return None;
                }
            }
            Wait::Retry(at) => {
                if now < at {
                    return None;
                }
                if self.queue.is_empty() {
                    self.wait = Wait::Ready;
                    return None;
                }
                self.wait = Wait::Reply {
                    after: replies,
                    since: now,
                };
                return Some("KY;".to_string());
            }
            Wait::Ready => {}
        }
        if self.wait != Wait::Ready || self.queue.is_empty() {
            return None;
        }
        let n = self
            .queue
            .char_indices()
            .nth(CHUNK)
            .map(|(i, _)| i)
            .unwrap_or(self.queue.len());
        let chunk: String = self.queue.drain(..n).collect();
        self.sent.push_str(&chunk);
        if self.sent.len() > SENT_KEEP {
            let cut = self.sent.len() - SENT_KEEP;
            let cut = (cut..self.sent.len())
                .find(|&i| self.sent.is_char_boundary(i))
                .unwrap_or(0);
            self.sent.drain(..cut);
        }
        self.last_activity = Some(now);
        self.wait = Wait::Reply {
            after: replies,
            since: now,
        };
        Some(format!("KY {};KY;", chunk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning_and_tokens() {
        assert_eq!(clean("cq  de wr9r; <test> @ k\n"), "CQ DE WR9R TEST K ");
        assert_eq!(clean("tu = 73 *"), "TU = 73 *");
        let tokens = Tokens {
            my_call: "WR9R",
            call: " k1abc ",
            nr: "007",
            name: "Bob",
        };
        let t = expand("{CALL} de {mycall} k {nr} {name} {op}", &tokens);
        assert_eq!(t, "k1abc de WR9R k 007 Bob Bob");
        assert!(needs_name("tnx {Name}") && needs_name("GM {OP}") && !needs_name("CQ"));
        assert_eq!(first_name("Larry O'Cull"), "Larry");
        assert_eq!(first_name("  "), "");
        let empty = Tokens {
            my_call: "WR9R",
            call: "K1ABC",
            nr: "1",
            name: "",
        };
        assert_eq!(clean(&expand("GM {NAME} UR 599", &empty)), "GM UR 599");
        assert_eq!(format_serial(7, 3, false), "007");
        assert_eq!(format_serial(1234, 3, false), "1234");
        assert_eq!(format_serial(90, 3, true), "TNT");
        assert_eq!(format_serial(15, 0, false), "15");
        assert!(needs_call("tu {call}"));
        assert!(!needs_call("CQ"));
        assert!(needs_my_call("cq de {mycall}") && !needs_my_call("{CALL} tu"));
    }

    #[test]
    fn feeds_in_chunks_waiting_for_room() {
        let mut k = CwKeyer::new();
        k.enqueue("CQ CQ CQ DE WR9R WR9R K");
        let first = k.pump(0, false).unwrap();
        assert_eq!(first, "KY CQ CQ CQ DE WR9R;KY;");
        // No answer yet: nothing more
        assert!(k.pump(0, false).is_none());
        // Answer: room -> next piece
        let second = k.pump(1, false).unwrap();
        assert_eq!(second, "KY  WR9R K;KY;");
        // Answer: full -> wait, then ask again
        assert!(k.pump(2, true).is_none());
        assert!(k.pending().is_empty());
        assert_eq!(k.sent(), "CQ CQ CQ DE WR9R WR9R K");
    }

    #[test]
    fn stop_clears_the_queue() {
        let mut k = CwKeyer::new();
        k.enqueue("TEST TEST TEST TEST TEST");
        let _ = k.pump(0, false);
        assert_eq!(k.stop(), "KY \u{4};");
        assert!(k.pending().is_empty());
        assert!(k.pump(1, false).is_none());
    }
}
