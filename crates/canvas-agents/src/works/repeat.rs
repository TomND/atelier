//! In runner.rs keep `repeat: super::repeat::Repeat` in `Tail`. In `Tail::feed`
//! on the redacted bytes: `let repeats = self.repeat.feed(bytes);`.
//! For beat.json add `#[serde(default)] pub repeats: u32` to `BeatFile`.
//! `self.repeat.line()` gives the short line for the message.

use std::hash::{DefaultHasher, Hasher};

#[derive(Default)]
pub struct Repeat {
    escape: Escape,
    cr: bool,
    utf8: Vec<u8>,
    open: Line,
    previous: [Option<u64>; 4],
    matches: [u64; 4],
    repeats: u32,
    sample: String,
}

impl Repeat {
    /// Count whole passes, including the first, once a second pass is complete.
    pub fn feed(&mut self, bytes: &[u8]) -> u32 {
        for &byte in bytes {
            if self.cr {
                self.cr = false;
                if byte != b'\n' {
                    self.open = Line::default();
                    self.reset();
                }
            }
            match byte {
                b'\r' | b'\n' => {
                    self.utf8.clear();
                    self.escape = Escape::Text;
                    if byte == b'\r' {
                        self.cr = true;
                    } else {
                        self.close();
                    }
                }
                _ if self.escape.takes(byte) => {}
                _ if byte.is_ascii() => {
                    self.utf8.clear();
                    self.open.push(char::from(byte));
                }
                _ => {
                    self.utf8.push(byte);
                    match std::str::from_utf8(&self.utf8) {
                        Ok(text) => self.open.push(text.chars().next().unwrap()),
                        Err(e) if e.error_len().is_none() => continue,
                        Err(_) => self.open.push('\u{fffd}'),
                    }
                    self.utf8.clear();
                }
            }
        }
        self.repeats
    }

    /// The last matching line, empty after progress.
    pub fn line(&self) -> &str {
        &self.sample
    }

    fn reset(&mut self) {
        self.previous = [None; 4];
        self.matches = [0; 4];
        self.repeats = 0;
        self.sample.clear();
    }

    fn close(&mut self) {
        let line = std::mem::take(&mut self.open);
        if line.bar {
            self.reset();
            return;
        }
        if !line.words {
            return;
        }
        let key = Some(line.hash.finish());
        self.repeats = 0;
        // A period of n needs n consecutive matches at distance n.
        for (i, count) in self.matches.iter_mut().enumerate() {
            *count = if self.previous[i] == key { count.saturating_add(1) } else { 0 };
            let passes = *count / (i as u64 + 1);
            if passes > 0 {
                self.repeats = self.repeats.max(passes.saturating_add(1).min(u32::MAX as u64) as u32);
            }
        }
        self.previous.rotate_right(1);
        self.previous[0] = key;
        self.sample.clear();
        if self.repeats > 0 {
            self.sample.push_str(line.sample.trim());
        }
    }
}

#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Intermediate,
    Csi,
    String,
    End,
}

impl Escape {
    fn takes(&mut self, byte: u8) -> bool {
        use Escape::*;
        *self = match (&*self, byte) {
            (String | End, 7) | (End, b'\\') => Text,
            (String | End, 27) => End,
            (String | End, _) => String,
            (_, 27) => Start,
            (Text, _) => return false,
            (Start, b'[') => Csi,
            (Start, b']' | b'P' | b'X' | b'^' | b'_') => String,
            (Start | Intermediate, 0x20..=0x2f) => Intermediate,
            (Csi, 0x20..=0x3f) => Csi,
            _ => Text,
        };
        true
    }
}

#[derive(Default)]
struct Line {
    hash: DefaultHasher,
    sample: String,
    words: bool,
    bar: bool,
    digit: bool,
    space: bool,
    spinner: Option<char>,
    bracket: bool,
    json: Option<Json>,
    test: bool,
}

impl Line {
    fn push(&mut self, c: char) {
        if c.is_control() && c != '\t' {
            return;
        }
        if self.sample.is_empty() {
            if c.is_whitespace() {
                return;
            }
            if matches!(c, '{' | '[') {
                self.json = Some(Json::default());
            }
        }
        if self.sample.len() < 200 {
            self.sample.push(if c == '\t' { ' ' } else { c });
            self.test = self.sample.starts_with("test ");
        }
        if self.json.as_mut().is_some_and(|json| json.metadata(c)) {
            return;
        }
        let quoted = self.json.as_ref().is_some_and(|json| json.quoted);
        if !quoted {
            self.bar |= (c == '%' && self.digit) || matches!(c, '█' | '▓' | '▒' | '░') || (self.bracket && matches!(c, '=' | '#'));
            if matches!(c, '[' | ']') {
                self.bracket = c == '[';
            }
        }
        let after_digit = self.digit;
        self.digit = c.is_ascii_digit();
        if c.is_whitespace() {
            self.spinner = None;
            self.space = self.words;
            return;
        }
        if matches!(c, '\u{2800}'..='\u{28ff}' | '◐' | '◓' | '◑' | '◒') {
            return;
        }
        // A slash inside a path is not a spinner.
        if let Some(mark) = self.spinner.take() {
            self.write(mark);
        } else if (!self.words || self.space) && matches!(c, '/' | '-' | '\\' | '|') {
            self.spinner = Some(c);
            return;
        }
        if !self.test && !quoted && (self.digit || (after_digit && matches!(c, ':' | '.'))) {
            return;
        }
        self.write(c);
    }

    fn write(&mut self, c: char) {
        if self.space {
            self.hash.write_u8(b' ');
            self.space = false;
        }
        self.words |= c.is_alphabetic();
        self.hash.write_u32(c as u32);
    }
}

// Mask scalar id and time fields at any depth; keep digits in quoted text so distinct results count as progress.
#[derive(Default)]
struct Json {
    quoted: bool,
    escaped: bool,
    key: String,
    after_key: bool,
    value: bool,
    skip: bool,
}

impl Json {
    fn metadata(&mut self, c: char) -> bool {
        if self.quoted {
            if self.escaped {
                self.escaped = false;
            } else if c == '\\' {
                self.escaped = true;
            } else if c == '"' {
                self.quoted = false;
                self.after_key = true;
                return std::mem::take(&mut self.skip);
            }
            if self.key.len() < 64 {
                self.key.push(c.to_ascii_lowercase());
            }
            return self.skip;
        }
        if self.skip {
            if !matches!(c, ',' | '}' | ']') {
                return true;
            }
            self.skip = false;
        }
        if c.is_whitespace() {
            return false;
        }
        if self.value {
            self.skip = !matches!(c, '{' | '[');
            self.value = false;
        }
        if self.after_key && c == ':' {
            self.value = matches!(self.key.as_str(), "id" | "time" | "timestamp" | "ts" | "time_ms" | "timestamp_ms" | "created_at" | "updated_at")
                || self.key.ends_with("_id");
        }
        self.after_key = false;
        if c == '"' {
            self.quoted = true;
            self.key.clear();
        }
        self.skip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_equal_calls_are_found() {
        let mut repeat = Repeat::default();
        for n in 1..=12 {
            let count = repeat.feed(format!("call {n}: read folder\n").as_bytes());
            assert_eq!(count, if n == 1 { 0 } else { n });
        }
        assert_eq!(repeat.line(), "call 12: read folder");
    }

    #[test]
    fn a_cycle_of_three_lines_is_found() {
        for cycle in ["open\nread\n", "open\nread\nclose\n", "open\nread\nclose\nwait\n"] {
            let mut repeat = Repeat::default();
            assert_eq!(repeat.feed(cycle.as_bytes()), 0);
            assert_eq!(repeat.feed(cycle.repeat(11).as_bytes()), 12);
            assert_eq!(repeat.feed(b"open\n"), 12);
            assert_eq!(repeat.feed(b"done\n"), 0);
        }
    }

    #[test]
    fn a_progress_bar_and_a_test_list_are_not() {
        let mut repeat = Repeat::default();
        for n in 0..40 {
            assert_eq!(repeat.feed(format!("copy {n}\r").as_bytes()), 0);
        }
        assert_eq!(repeat.feed(b"done\n"), 0);
        for n in 0..40 {
            assert_eq!(repeat.feed(format!("copy [====] {n}%\r\n").as_bytes()), 0);
        }
        for n in 0..40 {
            assert_eq!(repeat.feed(format!("test group::case_{n} ... ok\n").as_bytes()), 0);
        }
        for _ in 0..40 {
            assert_eq!(repeat.feed(b"\n---\n======\n"), 0);
        }
    }

    #[test]
    fn memory_is_bounded() {
        let mut repeat = Repeat::default();
        let block = vec![b'x'; 1 << 16];
        repeat.feed(b"{\"text\":\"");
        for _ in 0..1600 {
            repeat.feed(&block);
        }
        let line = &repeat.open;
        let heap = repeat.utf8.capacity() + repeat.sample.capacity() + line.sample.capacity() + line.json.as_ref().unwrap().key.capacity();
        assert!(std::mem::size_of_val(&repeat) + heap < 64 * 1024);
        assert_eq!(repeat.feed(b"\"}\n"), 0);
        for (end, expected) in [("first", 0), ("second", 0), ("second", 2)] {
            repeat.feed(&block);
            assert_eq!(repeat.feed(format!("{end}\n").as_bytes()), expected);
        }
        assert_eq!(repeat.line().len(), 200);
    }

    #[test]
    fn a_cut_character_and_a_cut_escape_change_nothing() {
        let bytes = "⠋ \x1b[32mcafé\x1b[0m\r\n⠙ \x1b]0;title\x1b\\café\n| café\n/ café\n".as_bytes();
        for cut in 0..=bytes.len() {
            let mut repeat = Repeat::default();
            repeat.feed(&bytes[..cut]);
            assert_eq!(repeat.feed(&bytes[cut..]), 4, "cut {cut}");
            assert_eq!(repeat.line(), "/ café");
        }
    }

    #[test]
    fn a_changing_time_does_not_hide_a_repetition() {
        let mut repeat = Repeat::default();
        assert_eq!(repeat.feed(b"09:41:59.321 waiting\n10:02:01 waiting\n"), 2);
        let first = r#"{"id":"abc","event":{"time":"morning","text":"read \"here\""}}"#;
        let next = r#"{"id":"xyz","event":{"time":123,"text":"read \"here\""}}"#;
        assert_eq!(repeat.feed(format!("{first}\n{next}\n").as_bytes()), 2);
        for word in ["there", "again", "more", "part 1", "part 2"] {
            assert_eq!(repeat.feed(format!("{}\n", next.replace("here", word)).as_bytes()), 0);
        }
    }

    #[test]
    fn a_new_line_starts_again_at_zero() {
        let mut repeat = Repeat::default();
        assert_eq!(repeat.feed(b"waiting\nwaiting\n"), 2);
        assert_eq!(repeat.feed(b"finished\n"), 0);
        assert_eq!(repeat.line(), "");
    }
}
