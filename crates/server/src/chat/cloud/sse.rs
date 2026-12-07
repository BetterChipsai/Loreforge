//! A server-sent events reader: bytes in, frames out.
//!
//! Lines end in `\n` or `\r\n`. A blank line ends a frame. `event:` names it, `data:` lines add to
//! its data (joined by a newline), a line starting with `:` is a comment and every other field is
//! ignored. One line may be [`MAX_LINE`] bytes at most; a longer one is an error, because nothing
//! the API sends comes close. An unfinished frame at the end of the input is dropped.

/// The longest line accepted.
pub const MAX_LINE: usize = 256 * 1024;

/// One event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub event: Option<String>,
    pub data: String,
}

/// A line was longer than [`MAX_LINE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineTooLong;

#[derive(Debug, Default)]
pub struct Parser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Option<String>,
}

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes and returns the frames they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Frame>, LineTooLong> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut start = 0;
        while let Some(offset) = self.buf[start..].iter().position(|&byte| byte == b'\n') {
            let end = start + offset;
            if end - start > MAX_LINE {
                return Err(LineTooLong);
            }
            let mut line = &self.buf[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            if let Some(frame) = take_line(line, &mut self.event, &mut self.data) {
                frames.push(frame);
            }
            start = end + 1;
        }
        self.buf.drain(..start);
        if self.buf.len() > MAX_LINE {
            return Err(LineTooLong);
        }
        Ok(frames)
    }
}

/// Applies one line. A blank line returns the frame it ends, if any.
fn take_line(line: &[u8], event: &mut Option<String>, data: &mut Option<String>) -> Option<Frame> {
    if line.is_empty() {
        let frame = data.take().map(|data| Frame {
            event: event.take(),
            data,
        });
        *event = None;
        return frame;
    }
    if line[0] == b':' {
        return None;
    }
    let (field, value) = match line.iter().position(|&byte| byte == b':') {
        Some(at) => {
            let value = &line[at + 1..];
            (&line[..at], value.strip_prefix(b" ").unwrap_or(value))
        }
        None => (line, &b""[..]),
    };
    let value = String::from_utf8_lossy(value);
    match field {
        b"event" => *event = Some(value.into_owned()),
        b"data" => match data {
            Some(existing) => {
                existing.push('\n');
                existing.push_str(&value);
            }
            None => *data = Some(value.into_owned()),
        },
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn frame(event: &str, data: &str) -> Frame {
        Frame {
            event: Some(event.to_owned()),
            data: data.to_owned(),
        }
    }

    #[test]
    fn frames_split_across_chunks_and_with_crlf() {
        let text = "event: a\r\ndata: {\"x\":1}\r\n\r\n: comment\nevent: b\ndata: one\ndata: two\n\nid: 7\ndata: bare\n\n";
        let whole = Parser::new().push(text.as_bytes()).unwrap();
        assert_eq!(
            whole,
            vec![
                frame("a", "{\"x\":1}"),
                frame("b", "one\ntwo"),
                Frame {
                    event: None,
                    data: "bare".to_owned()
                }
            ]
        );
        // The same, one byte at a time.
        let mut parser = Parser::new();
        let mut split = Vec::new();
        for byte in text.as_bytes() {
            split.extend(parser.push(&[*byte]).unwrap());
        }
        assert_eq!(split, whole);
    }

    #[test]
    fn a_blank_line_without_data_makes_no_frame_and_an_open_frame_is_dropped() {
        let mut parser = Parser::new();
        assert_eq!(parser.push(b"event: x\n\n").unwrap(), vec![]);
        assert_eq!(parser.push(b"data: never finished").unwrap(), vec![]);
    }

    #[test]
    fn a_line_over_the_cap_is_an_error_with_or_without_its_newline() {
        let long = vec![b'a'; MAX_LINE + 1];
        assert_eq!(Parser::new().push(&long), Err(LineTooLong));
        let mut with_newline = long;
        with_newline.push(b'\n');
        assert_eq!(Parser::new().push(&with_newline), Err(LineTooLong));
        // A line exactly at the cap is fine.
        let mut ok = b"data: ".to_vec();
        ok.resize(MAX_LINE, b'a');
        ok.extend_from_slice(b"\n\n");
        assert_eq!(Parser::new().push(&ok).unwrap().len(), 1);
    }
}
