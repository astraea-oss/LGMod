//! Daemon log output with account tokens removed.
use std::io::{self, Write};

use lgm_core::credentials::Redactor;
use tracing_subscriber::fmt::MakeWriter;

pub struct RedactingWriter<M> {
    redactor: Redactor,
    output: M,
}

impl<M> RedactingWriter<M> {
    pub fn new(redactor: Redactor, output: M) -> Self {
        Self { redactor, output }
    }
}

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingWriter<M> {
    type Writer = Event<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        Event {
            redactor: self.redactor.clone(),
            output: self.output.make_writer(),
            text: Vec::new(),
        }
    }
}

/// Holds one event until it is complete, so no token is split across writes.
pub struct Event<W: Write> {
    redactor: Redactor,
    output: W,
    text: Vec<u8>,
}

impl<W: Write> Write for Event<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<W: Write> Drop for Event<W> {
    fn drop(&mut self) {
        let text = self.redactor.redact(&String::from_utf8_lossy(&self.text));
        let _ = self.output.write_all(text.as_bytes());
    }
}
