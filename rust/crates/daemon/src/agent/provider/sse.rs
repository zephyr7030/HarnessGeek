//! Server-sent events: the `data` payload of each event, in order. Field names other than `data`
//! carry nothing the two protocols need (Anthropic repeats the event name inside the data).

#[derive(Default)]
pub struct Decoder {
    line: Vec<u8>,
    data: Option<String>,
}

impl Decoder {
    /// Feeds bytes; returns the events they complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for &byte in bytes {
            if byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            let line = String::from_utf8_lossy(&self.line).into_owned();
            self.line.clear();
            if line.is_empty() {
                if let Some(data) = self.data.take() {
                    events.push(data);
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => self.data = Some(value.to_owned()),
                }
            }
        }
        events
    }

    /// Flushes any trailing event when the underlying stream reaches EOF without a final blank line.
    pub fn finish(&mut self) -> Option<String> {
        if !self.line.is_empty() {
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            let line = String::from_utf8_lossy(&self.line).into_owned();
            self.line.clear();
            if let Some(value) = line.strip_prefix("data:") {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => self.data = Some(value.to_owned()),
                }
            }
        }
        self.data.take()
    }
}

#[cfg(test)]
mod tests {
    use super::Decoder;

    #[test]
    fn events_survive_arbitrary_chunking_and_crlf() {
        let wire = b"event: x\r\ndata: {\"a\":1}\r\n\r\n: comment\n\ndata: line1\ndata: line2\n\ndata: [DONE]\n\n";
        for split in 1..wire.len() {
            let mut decoder = Decoder::default();
            let mut events = decoder.push(&wire[..split]);
            events.extend(decoder.push(&wire[split..]));
            assert_eq!(events, ["{\"a\":1}", "line1\nline2", "[DONE]"], "split at {split}");
        }
    }

    #[test]
    fn multibyte_text_split_inside_a_character_is_kept() {
        let wire = "data: 你好\n\n".as_bytes();
        let mut decoder = Decoder::default();
        let mut events = decoder.push(&wire[..8]);
        events.extend(decoder.push(&wire[8..]));
        assert_eq!(events, ["你好"]);
    }
}
