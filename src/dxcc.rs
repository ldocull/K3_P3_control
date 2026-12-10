//! Callsign -> continent, for the DX spot continent filter.
//!
//! If a `cty.dat` file (the standard country file from https://www.country-files.com, the
//! same one N1MM, DXLab and most loggers use) sits in the working directory or next to the
//! .exe, it is used: it knows every DXCC entity and the special cases (e.g. which Russian or
//! Turkish calls are in Asia, exact-call exceptions). Otherwise a built-in table of the
//! ITU prefix blocks is used, which is right for the vast majority of spots.
//!
//! Pure std, no other crates, so it can be tested on its own.

use std::{collections::HashMap, fs, path::PathBuf, sync::OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Continent {
    NA,
    SA,
    EU,
    AF,
    AS,
    OC,
    AN,
}

impl Continent {
    pub const ALL: [Continent; 7] = [
        Continent::NA,
        Continent::SA,
        Continent::EU,
        Continent::AF,
        Continent::AS,
        Continent::OC,
        Continent::AN,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Continent::NA => "NA",
            Continent::SA => "SA",
            Continent::EU => "EU",
            Continent::AF => "AF",
            Continent::AS => "AS",
            Continent::OC => "OC",
            Continent::AN => "AN",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Continent::NA => "North America",
            Continent::SA => "South America",
            Continent::EU => "Europe",
            Continent::AF => "Africa",
            Continent::AS => "Asia",
            Continent::OC => "Oceania",
            Continent::AN => "Antarctica",
        }
    }

    pub fn from_code(s: &str) -> Option<Continent> {
        Continent::ALL
            .into_iter()
            .find(|c| c.code().eq_ignore_ascii_case(s.trim()))
    }
}

/// Where the lookups come from (shown in the spot settings window).
pub fn source_description() -> String {
    match &table().cty {
        Some((path, n)) => format!("cty.dat ({} prefixes) from {}", n, path),
        None => "built-in prefix table (put cty.dat beside the app for full accuracy)".to_string(),
    }
}

/// Continent of a (spotted) callsign, or None for maritime / aeronautical mobile and
/// anything not recognised.
pub fn continent_of(call: &str) -> Option<Continent> {
    let call = call.trim().to_ascii_uppercase();
    if call.is_empty() {
        return None;
    }
    let t = table();
    if let Some(c) = t.exact.get(&call) {
        return Some(*c);
    }
    let base = prefix_part(&call)?;
    if t.cty.is_some() {
        return longest(&t.prefixes, &base).map(|(_, c)| c);
    }
    builtin_lookup(&base)
}

/// The part of a call that decides where it is: `VP9/K1ABC` and `K1ABC/VP9` -> `VP9`,
/// `K1ABC/P` -> `K1ABC`, `K1ABC/MM` -> None.
pub fn prefix_part(call: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in call.split('/').filter(|p| !p.is_empty()) {
        match p {
            "MM" | "AM" => return None,
            "P" | "M" | "QRP" | "A" | "B" | "LH" | "LGT" | "J" | "R" => continue,
            _ if p.chars().all(|c| c.is_ascii_digit()) => continue,
            _ => parts.push(p),
        }
    }
    match parts.as_slice() {
        [] => None,
        [one] => Some(one.to_string()),
        [a, b, ..] => {
            // The shorter part is the location designator (when it is short enough to be one)
            let (short, long) = if b.len() < a.len() { (b, a) } else { (a, b) };
            if short.len() <= 4 && short.len() < long.len() {
                Some(short.to_string())
            } else {
                Some(a.to_string())
            }
        }
    }
}

// ---------------------------------------------------------------------------------------

struct Table {
    /// From cty.dat: (path, count) when loaded.
    cty: Option<(String, usize)>,
    prefixes: HashMap<String, Continent>,
    exact: HashMap<String, Continent>,
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        for path in cty_candidates() {
            if let Ok(text) = fs::read_to_string(&path) {
                let (prefixes, exact) = parse_cty(&text);
                if !prefixes.is_empty() {
                    let n = prefixes.len();
                    return Table {
                        cty: Some((path.display().to_string(), n)),
                        prefixes,
                        exact,
                    };
                }
            }
        }
        Table {
            cty: None,
            prefixes: HashMap::new(),
            exact: HashMap::new(),
        }
    })
}

fn cty_candidates() -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from("cty.dat")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            v.push(dir.join("cty.dat"));
        }
    }
    v.extend(crate::platform::data_dirs().into_iter().map(|d| d.join("cty.dat")));
    v
}

fn longest<'a>(map: &'a HashMap<String, Continent>, call: &str) -> Option<(&'a str, Continent)> {
    (1..=call.len())
        .rev()
        .filter(|&n| call.is_char_boundary(n))
        .find_map(|n| map.get_key_value(&call[..n]).map(|(k, c)| (k.as_str(), *c)))
}

/// Parse cty.dat (CT format): `Name: CQ: ITU: CONT: lat: lon: tz: PFX:` then the aliases,
/// comma separated, up to `;`. An alias may carry overrides such as `(14)[28]{EU}<..>~..~`;
/// `=CALL` is an exact callsign.
pub fn parse_cty(text: &str) -> (HashMap<String, Continent>, HashMap<String, Continent>) {
    let mut prefixes = HashMap::new();
    let mut exact = HashMap::new();
    for record in text.split(';') {
        let fields: Vec<&str> = record.splitn(9, ':').collect();
        if fields.len() < 9 {
            continue;
        }
        let Some(cont) = Continent::from_code(fields[3]) else {
            continue;
        };
        for alias in fields[8].split(',') {
            let alias = alias.trim();
            if alias.is_empty() {
                continue;
            }
            let alias_cont = alias
                .find('{')
                .and_then(|i| alias[i + 1..].find('}').map(|j| &alias[i + 1..i + 1 + j]))
                .and_then(Continent::from_code)
                .unwrap_or(cont);
            let cut = alias.find(['(', '[', '<', '{', '~']).unwrap_or(alias.len());
            let name = alias[..cut].trim().to_ascii_uppercase();
            if let Some(call) = name.strip_prefix('=') {
                exact.insert(call.to_string(), alias_cont);
            } else if !name.is_empty() {
                prefixes.insert(name, alias_cont);
            }
        }
    }
    (prefixes, exact)
}

// ---------------------------------------------------------------------------------------
// Built-in table (ITU prefix blocks plus the common island exceptions)
// ---------------------------------------------------------------------------------------

/// "AB-AD" expands to AB, AC, AD (the last character runs); "RU" and "TR" are resolved by
/// the call-area digit (Asiatic Russia 8/9/0; European Turkey 1).
const BUILTIN: &str = "
K:NA W:NA N:NA AA-AK:NA AL:NA KL:NA NL:NA WL:NA KP:NA NP:NA WP:NA
KH:OC AH:OC NH:OC WH:OC
VA-VG:NA VO:NA VY:NA CF-CK:NA CY-CZ:NA XJ-XO:NA
XA-XI:NA 4A-4C:NA 6D-6J:NA TI:NA TE:NA HO-HP:NA 3E-3F:NA YN:NA H6-H7:NA HT:NA
HQ-HR:NA TG:NA TD:NA YS:NA HU:NA V3:NA CL-CO:NA T4:NA HI:NA HH:NA 6Y:NA ZF:NA C6:NA
VP2:NA VP5:NA VP9:NA V2:NA V4:NA J3:NA J6:NA J7:NA J8:NA 8P:NA FG:NA FM:NA FS:NA FJ:NA
FP:NA OX:NA XP:NA PJ5-PJ7:NA 4V:NA
PP-PY:SA ZV-ZZ:SA LO-LW:SA L2-L9:SA AY-AZ:SA CA-CE:SA XQ-XR:SA 3G:SA CV-CX:SA ZP:SA CP:SA
OA-OC:SA 4T:SA HC-HD:SA HJ-HK:SA 5J-5K:SA YV-YY:SA 4M:SA 8R:SA PZ:SA FY:SA VP8:SA 9Y-9Z:SA
P4:SA PJ:SA CE0Y:OC
G:EU M:EU 2:EU F:EU TM:EU TK:EU DA-DR:EU I:EU EA-EH:EU AM-AO:EU CQ-CU:EU ON-OT:EU PA-PI:EU
LX:EU HB:EU HE:EU OE:EU OK-OL:EU OM:EU SN-SR:EU SP:EU 3Z:EU HF:EU HA:EU HG:EU YO-YR:EU
LZ:EU SV-SZ:EU J4:EU 9H:EU T7:EU HV:EU 1A:EU 3A:EU OU-OZ:EU 5P-5Q:EU OY:EU TF:EU LA-LN:EU
JW:EU JX:EU SA-SM:EU 7S:EU 8S:EU OF-OJ:EU ES:EU YL:EU LY:EU EU-EW:EU UR-UZ:EU EM-EO:EU
ER:EU 4O:EU YT-YU:EU Z3:EU E7:EU 9A:EU S5:EU ZA:EU Z6:EU EI-EJ:EU C3:EU ZB:EU T9:EU 4U:EU
R:RU UA-UI:RU TA-TC:TR YM:TR
4X:AS 4Z:AS 5B:AS C4:AS H2:AS P3:AS JA-JS:AS 7J-7N:AS 8J-8N:AS HL:AS DS-DT:AS 6K-6N:AS
B:AS VR:AS XX9:AS VU:AS AT-AW:AS 8T-8Y:AS AP-AS:AS 6P-6S:AS 4P-4S:AS S2:AS 9N:AS A5:AS
8Q:AS HS:AS E2:AS XV:AS 3W:AS XU:AS XW:AS XY-XZ:AS 9M:AS 9V:AS 9W:AS JT-JV:AS UN-UQ:AS
EX:AS EY:AS EZ:AS UJ-UM:AS 4L:AS EK:AS 4J-4K:AS EP-EQ:AS 9B-9D:AS YI:AS YK:AS OD:AS JY:AS
HZ:AS 7Z:AS 8Z:AS A4:AS A6:AS A7:AS A9:AS 9K:AS 7O:AS YA:AS T6:AS E4:AS P5:AS D7-D9:AS
6C:AS XS:AS ZC4:AS
DU-DZ:OC 4D-4I:OC YB-YH:OC 7A-7I:OC 8A-8I:OC V8:OC 4W:OC 9M6:OC 9M8:OC VK:OC AX:OC
ZL-ZM:OC P2:OC H4:OC YJ:OC FK:OC 3D2:OC A3:OC 5W:OC E5:OC E6:OC ZK:OC T2:OC T3:OC V7:OC
V6:OC T8:OC C2:OC FO:OC FW:OC VP6:OC
ZR-ZU:AF 5H-5I:AF 5Y-5Z:AF 5X:AF 9I-9J:AF 9G:AF 5N-5O:AF 5U:AF 5T:AF 6V-6W:AF C5:AF
J5:AF 3X:AF 9L:AF EL:AF TU:AF XT:AF TZ:AF 5V:AF TY:AF TJ:AF TL:AF TT:AF TN:AF TR:AF
3C:AF S9:AF D2-D3:AF D4:AF 9O-9T:AF 9U:AF 9X:AF 7Q:AF C8-C9:AF A2:AF 8O:AF V5:AF 7P:AF
3DA:AF Z2:AF 5R-5S:AF 6X:AF 3B:AF FR:AF FH:AF FT:AF D6:AF S7:AF ET:AF 9E-9F:AF E3:AF
J2:AF 6O:AF T5:AF ST:AF 6T-6U:AF Z8:AF SU:AF SS:AF 6A-6B:AF 5A:AF 3V:AF TS:AF 7X:AF
7R:AF 7T-7Y:AF CN:AF 5C-5G:AF S0:AF EA8:AF EA9:AF CT3:AF CQ3:AF CQ9:AF ZD7-ZD9:AF VQ9:AF
5L-5M:AF 6Z:AF A8:AF IG9:AF IH9:AF
CE9:AN KC4AA:AN KC4US:AN 3Y:AN
";

#[derive(Clone, Copy)]
enum Rule {
    Fixed(Continent),
    Russia,
    Turkey,
}

fn builtin() -> &'static HashMap<String, Rule> {
    static B: OnceLock<HashMap<String, Rule>> = OnceLock::new();
    B.get_or_init(|| {
        let mut m = HashMap::new();
        for item in BUILTIN.split_whitespace() {
            let Some((pfx, cont)) = item.split_once(':') else {
                continue;
            };
            let rule = match cont {
                "RU" => Rule::Russia,
                "TR" => Rule::Turkey,
                c => match Continent::from_code(c) {
                    Some(c) => Rule::Fixed(c),
                    None => continue,
                },
            };
            if let Some((first, last)) = pfx.split_once('-') {
                // Same stem, the last character runs from first to last
                let stem = &first[..first.len() - 1];
                let a = first.as_bytes()[first.len() - 1];
                let b = last.as_bytes()[last.len() - 1];
                for ch in a..=b {
                    m.insert(format!("{}{}", stem, ch as char), rule);
                }
            } else {
                m.insert(pfx.to_string(), rule);
            }
        }
        m
    })
}

fn builtin_lookup(base: &str) -> Option<Continent> {
    let b = builtin();
    let rule = (1..=base.len())
        .rev()
        .find_map(|n| b.get(&base[..n]).copied())?;
    let area = base.chars().find(|c| c.is_ascii_digit());
    Some(match rule {
        Rule::Fixed(c) => c,
        Rule::Russia => match area {
            Some('8') | Some('9') | Some('0') => Continent::AS,
            _ => Continent::EU,
        },
        Rule::Turkey => match area {
            Some('1') => Continent::EU,
            _ => Continent::AS,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(call: &str) -> Option<Continent> {
        builtin_lookup(&prefix_part(call)?)
    }

    #[test]
    fn builtin_common_calls() {
        assert_eq!(b("K1ABC"), Some(Continent::NA));
        assert_eq!(b("WR9R"), Some(Continent::NA));
        assert_eq!(b("VE3XYZ"), Some(Continent::NA));
        assert_eq!(b("KH6AB"), Some(Continent::OC));
        assert_eq!(b("KL7XX"), Some(Continent::NA));
        assert_eq!(b("DL1ABC"), Some(Continent::EU));
        assert_eq!(b("G4ABC"), Some(Continent::EU));
        assert_eq!(b("2E0ABC"), Some(Continent::EU));
        assert_eq!(b("JA1XYZ"), Some(Continent::AS));
        assert_eq!(b("JH1XYZ"), Some(Continent::AS));
        assert_eq!(b("VK2ABC"), Some(Continent::OC));
        assert_eq!(b("ZS6ABC"), Some(Continent::AF));
        assert_eq!(b("PY2ABC"), Some(Continent::SA));
        assert_eq!(b("LU1ABC"), Some(Continent::SA));
        assert_eq!(b("EA8ABC"), Some(Continent::AF));
        assert_eq!(b("EA3ABC"), Some(Continent::EU));
        assert_eq!(b("UA3ABC"), Some(Continent::EU));
        assert_eq!(b("UA9ABC"), Some(Continent::AS));
        assert_eq!(b("RA0ABC"), Some(Continent::AS));
        assert_eq!(b("R3ABC"), Some(Continent::EU));
        assert_eq!(b("TA1ABC"), Some(Continent::EU));
        assert_eq!(b("TA2ABC"), Some(Continent::AS));
        assert_eq!(b("9M6ABC"), Some(Continent::OC));
        assert_eq!(b("9M2ABC"), Some(Continent::AS));
        assert_eq!(b("XE1ABC"), Some(Continent::NA));
        assert_eq!(b("CE0Y/K1ABC"), Some(Continent::OC));
    }

    #[test]
    fn portable_designators() {
        assert_eq!(prefix_part("K1ABC/P").as_deref(), Some("K1ABC"));
        assert_eq!(prefix_part("VP9/K1ABC").as_deref(), Some("VP9"));
        assert_eq!(prefix_part("K1ABC/KH6").as_deref(), Some("KH6"));
        assert_eq!(prefix_part("DL1ABC/4").as_deref(), Some("DL1ABC"));
        assert_eq!(prefix_part("K1ABC/MM"), None);
        assert_eq!(b("F5ABC/P"), Some(Continent::EU));
        assert_eq!(b("K1ABC/VP9"), Some(Continent::NA));
        assert_eq!(b("DL1ABC/EA8"), Some(Continent::AF));
    }

    #[test]
    fn parses_cty_records() {
        let text = "European Russia:          16:  29:  EU:   53.65:   -41.37:    -4.0:  UA:
    R,U,=R0AA/1,UA9AB(17)[30]{AS};
Japan:                    25:  45:  AS:   36.40:  -138.38:    -9.0:  JA:
    7J,JA,JD1;
";
        let (p, e) = parse_cty(text);
        assert_eq!(p.get("R"), Some(&Continent::EU));
        assert_eq!(p.get("UA9AB"), Some(&Continent::AS));
        assert_eq!(p.get("JA"), Some(&Continent::AS));
        assert_eq!(e.get("R0AA/1"), Some(&Continent::EU));
        assert_eq!(longest(&p, "JA1XYZ").map(|x| x.1), Some(Continent::AS));
    }
}
