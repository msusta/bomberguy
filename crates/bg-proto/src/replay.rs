//! Replay files (`.bgr`): header then length-prefixed postcard `Frame`s until EOF.

use crate::codec::{CodecError, read_frame, write_frame};
use crate::{BUILD_ID, Frame, PROTOCOL_VERSION};
use bg_sim::MatchConfig;
use serde::{Deserialize, Serialize};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};

pub const REPLAY_MAGIC: [u8; 4] = *b"BGR1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayHeader {
    pub protocol: u32,
    pub build: String,
    /// Seconds since UNIX epoch at match start.
    pub started_unix: u64,
    pub server_name: String,
    pub config: MatchConfig,
}

pub struct ReplayWriter<W: Write> {
    out: BufWriter<W>,
}

impl<W: Write> ReplayWriter<W> {
    pub fn new(
        inner: W,
        server_name: &str,
        started_unix: u64,
        config: &MatchConfig,
    ) -> Result<Self, CodecError> {
        let mut out = BufWriter::new(inner);
        out.write_all(&REPLAY_MAGIC)?;
        let header = ReplayHeader {
            protocol: PROTOCOL_VERSION,
            build: BUILD_ID.to_string(),
            started_unix,
            server_name: server_name.to_string(),
            config: config.clone(),
        };
        write_frame(&mut out, &header)?;
        Ok(ReplayWriter { out })
    }

    pub fn push(&mut self, frame: &Frame) -> Result<(), CodecError> {
        write_frame(&mut self.out, frame)
    }

    pub fn finish(mut self) -> Result<(), CodecError> {
        self.out.flush()?;
        Ok(())
    }
}

pub struct ReplayReader<R: Read> {
    pub header: ReplayHeader,
    input: BufReader<R>,
}

impl<R: Read> ReplayReader<R> {
    pub fn open(inner: R) -> Result<Self, CodecError> {
        let mut input = BufReader::new(inner);
        let mut magic = [0u8; 4];
        input.read_exact(&mut magic)?;
        if magic != REPLAY_MAGIC {
            return Err(CodecError::BadMagic);
        }
        let header = read_frame(&mut input)?;
        Ok(ReplayReader { header, input })
    }

    /// Next frame, `Ok(None)` at clean EOF. A truncated last frame also yields `Ok(None)`.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, CodecError> {
        match read_frame(&mut self.input) {
            Ok(f) => Ok(Some(f)),
            Err(CodecError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        }
    }
}
