//! Time: ISO stamps like `datetime.isoformat(timespec="seconds")`, local civil time, ages.

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug)]
pub enum Clock {
    System,
    /// A frozen clock (tests): unix seconds and the local zone's offset from UTC.
    Fixed {
        unix: i64,
        local_offset: i64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Clock {
    pub fn unix(&self) -> f64 {
        match self {
            Clock::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0),
            Clock::Fixed { unix, .. } => *unix as f64,
        }
    }

    pub fn local_offset(&self, unix: i64) -> i64 {
        match self {
            Clock::Fixed { local_offset, .. } => *local_offset,
            Clock::System => {
                let t = unix as libc::time_t;
                let mut tm: libc::tm = unsafe { std::mem::zeroed() };
                unsafe { libc::localtime_r(&t, &mut tm) };
                tm.tm_gmtoff as i64
            }
        }
    }

    /// `common.now_iso()`: `2026-12-16T10:42:38+00:00`.
    pub fn now_iso(&self) -> String {
        iso(self.unix().floor() as i64)
    }

    /// `(now + seconds).isoformat(timespec="seconds")`.
    pub fn iso_in(&self, seconds: i64) -> String {
        iso(self.unix().floor() as i64 + seconds)
    }

    /// The local wall clock, as `datetime.datetime.now()`.
    pub fn local_now(&self) -> Civil {
        let u = self.unix().floor() as i64;
        civil_from_unix(u + self.local_offset(u))
    }

    /// `common.age_seconds`: infinity when missing, unreadable or not timezone aware.
    pub fn age_seconds(&self, stamp: Option<&str>) -> f64 {
        match stamp.and_then(parse_iso) {
            Some(t) => self.unix() - t,
            None => f64::INFINITY,
        }
    }
}

pub fn iso(unix: i64) -> String {
    let c = civil_from_unix(unix);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_unix(secs: i64) -> Civil {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Civil {
        year: if m <= 2 { y + 1 } else { y },
        month: m,
        day: d,
        hour: (rem / 3600) as u32,
        minute: (rem % 3600 / 60) as u32,
        second: (rem % 60) as u32,
    }
}

pub fn unix_from_civil(c: &Civil) -> i64 {
    days_from_civil(c.year, c.month, c.day) * 86400
        + c.hour as i64 * 3600
        + c.minute as i64 * 60
        + c.second as i64
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

/// `datetime.fromisoformat` for timezone aware stamps: unix seconds, or None (naive or unreadable).
pub fn parse_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = b.get(from..from + len)?;
        if part.iter().all(|c| c.is_ascii_digit()) {
            std::str::from_utf8(part).ok()?.parse().ok()
        } else {
            None
        }
    };
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !(b[10] == b'T' || b[10] == b' ' || b[10] == b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d, h, mi, se) = (
        num(0, 4)?,
        num(5, 2)?,
        num(8, 2)?,
        num(11, 2)?,
        num(14, 2)?,
        num(17, 2)?,
    );
    if !(1..=12).contains(&mo)
        || d < 1
        || d > days_in_month(y, mo as u32) as i64
        || h > 23
        || mi > 59
        || se > 59
    {
        return None;
    }
    let mut i = 19;
    let mut frac = 0.0;
    if b.get(i) == Some(&b'.') || b.get(i) == Some(&b',') {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        frac = format!("0.{}", &s[start..i]).parse().ok()?;
    }
    let offset = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') => {
            let oh = num(i + 1, 2)?;
            let rest = &s[i + 3..];
            let (om, os) = match rest.len() {
                0 => (0, 0),
                3 if rest.starts_with(':') => (num(i + 4, 2)?, 0),
                2 => (num(i + 3, 2)?, 0),
                6 if rest.starts_with(':') && rest.as_bytes()[3] == b':' => {
                    (num(i + 4, 2)?, num(i + 7, 2)?)
                }
                _ => return None,
            };
            if oh > 23 || om > 59 || os > 59 {
                return None;
            }
            let secs = oh * 3600 + om * 60 + os;
            if *sign == b'-' {
                -secs
            } else {
                secs
            }
        }
        _ => return None,
    };
    let unix = days_from_civil(y, mo as u32, d as u32) * 86400 + h * 3600 + mi * 60 + se - offset;
    Some(unix as f64 + frac)
}
