//! Answers the terminal queries the child sends (the emulator is the terminal it talks to). P0: claude 2.1.348
//! sends DA1, XTVERSION and the kitty-keyboard query; the rest is answered for other versions.
use crate::palette::TermColors;

/// A complete escape sequence found in the output: where it ends in the chunk, and its bytes.
pub struct Found {
    pub end: usize,
    pub seq: Vec<u8>,
}

/// Collect complete CSI / OSC / DCS sequences (carry holds a partial one between chunks).
pub fn scan(carry: &mut Vec<u8>, data: &[u8]) -> Vec<Found> {
    let base = carry.len();
    carry.extend_from_slice(data);
    let buf = std::mem::take(carry);
    let mut found = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        if buf[i] != 0x1b {
            i += 1;
            continue;
        }
        if i + 1 >= buf.len() {
            break;
        }
        let mut j = i + 2;
        let end = match buf[i + 1] {
            b'[' => {
                while j < buf.len() && !(0x40..=0x7e).contains(&buf[j]) {
                    j += 1;
                }
                (j < buf.len()).then(|| j + 1)
            }
            b']' | b'P' | b'_' | b'^' | b'X' => {
                let mut e = None;
                while j < buf.len() {
                    if buf[j] == 7 {
                        e = Some(j + 1);
                        break;
                    }
                    if buf[j] == 0x1b && j + 1 < buf.len() && buf[j + 1] == b'\\' {
                        e = Some(j + 2);
                        break;
                    }
                    j += 1;
                }
                e
            }
            _ => Some(i + 2),
        };
        match end {
            None => break,
            Some(e) => {
                if e > base {
                    found.push(Found { end: e - base, seq: buf[i..e].to_vec() });
                }
                i = e;
            }
        }
    }
    *carry = buf[i.min(buf.len())..].to_vec();
    if carry.len() > 8192 {
        carry.clear();
    }
    found
}

/// The reply to one query sequence, if it is one. cursor = (row, col) 0-based, size = (rows, cols); colors = what the outer
/// terminal told at start (a colour query it did not answer stays unanswered, like on that terminal itself).
pub fn reply(seq: &[u8], cursor: (u16, u16), size: (u16, u16), colors: &TermColors) -> Option<Vec<u8>> {
    let s = String::from_utf8_lossy(seq);
    let s = s.as_ref();
    if let Some(osc) = s.strip_prefix("\x1b]") {
        let bel = osc.ends_with('\x07');
        return colors.answer(osc.trim_end_matches('\x07').trim_end_matches("\x1b\\"), bel);
    }
    Some(match s {
        "\x1b[c" | "\x1b[0c" => b"\x1b[?62;22c".to_vec(),
        "\x1b[>c" | "\x1b[>0c" => b"\x1b[>1;10;0c".to_vec(),
        "\x1b[>q" | "\x1b[>0q" => b"\x1bP>|master-agent 0.1\x1b\\".to_vec(),
        "\x1b[5n" => b"\x1b[0n".to_vec(),
        "\x1b[6n" => format!("\x1b[{};{}R", cursor.0 + 1, cursor.1 + 1).into_bytes(),
        "\x1b[?6n" => format!("\x1b[?{};{}R", cursor.0 + 1, cursor.1 + 1).into_bytes(),
        "\x1b[?u" => b"\x1b[?0u".to_vec(),
        "\x1b[18t" => format!("\x1b[8;{};{}t", size.0, size.1).into_bytes(),
        _ => {
            // DECRQM: CSI ? Ps $ p  ->  CSI ? Ps ; 0 $ y (mode not recognised)
            if let Some(mid) = s.strip_prefix("\x1b[?").and_then(|r| r.strip_suffix("$p")) {
                if mid.chars().all(|c| c.is_ascii_digit()) {
                    return Some(format!("\x1b[?{};0$y", mid).into_bytes());
                }
            }
            return None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_to_claude_startup_queries() {
        let mut carry = vec![];
        let data = b"\x1b[?2004h\x1b[c\x1b[>0q\x1b[?u\x1b]7501;?\x07text";
        let f = scan(&mut carry, data);
        let replies: Vec<_> = f.iter().filter_map(|x| reply(&x.seq, (0, 0), (40, 120), &TermColors::default())).collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0], b"\x1b[?62;22c");
        assert!(replies[1].starts_with(b"\x1bP>|master-agent"));
        assert_eq!(replies[2], b"\x1b[?0u");
    }

    #[test]
    fn query_split_across_reads() {
        let mut carry = vec![];
        assert!(scan(&mut carry, b"abc\x1b[").is_empty());
        let f = scan(&mut carry, b"6nxyz");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].end, 2);
        assert_eq!(reply(&f[0].seq, (4, 9), (40, 120), &TermColors::default()).unwrap(), b"\x1b[5;10R");
    }
}
