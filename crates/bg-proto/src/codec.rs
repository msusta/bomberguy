//! Encoding helpers. All decoders must return errors (never panic) on garbage input.

use crate::{MAX_TCP_FRAME, MAX_UDP_PAYLOAD, UDP_MAGIC};
use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
    #[error("frame too large: {0} bytes")]
    TooLarge(usize),
    #[error("bad magic")]
    BadMagic,
    #[error("decompress: {0}")]
    Decompress(String),
}

/// Write one length-prefixed TCP frame (u32 LE length + postcard).
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> Result<(), CodecError> {
    let bytes = postcard::to_stdvec(msg)?;
    if bytes.len() > MAX_TCP_FRAME {
        return Err(CodecError::TooLarge(bytes.len()));
    }
    let mut buf = Vec::with_capacity(4 + bytes.len());
    buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(&bytes);
    w.write_all(&buf)?;
    w.flush()?;
    Ok(())
}

/// Blocking read of one TCP frame.
pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> Result<T, CodecError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_TCP_FRAME {
        return Err(CodecError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(postcard::from_bytes(&buf)?)
}

/// Encode a UDP datagram: magic + postcard.
pub fn encode_udp<T: Serialize>(msg: &T) -> Result<Vec<u8>, CodecError> {
    let mut out = UDP_MAGIC.to_vec();
    out.extend_from_slice(&postcard::to_stdvec(msg)?);
    Ok(out)
}

pub fn decode_udp<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CodecError> {
    if bytes.len() < 2 || bytes[..2] != UDP_MAGIC {
        return Err(CodecError::BadMagic);
    }
    Ok(postcard::from_bytes(&bytes[2..])?)
}

/// True if an encoded datagram fits `MAX_UDP_PAYLOAD`.
pub fn fits_udp(encoded: &[u8]) -> bool {
    encoded.len() <= MAX_UDP_PAYLOAD
}

/// lz4(postcard(value)), used for `S2C::StateSync`.
pub fn compress<T: Serialize>(value: &T) -> Result<Vec<u8>, CodecError> {
    Ok(lz4_flex::compress_prepend_size(&postcard::to_stdvec(
        value,
    )?))
}

/// Largest decompressed state accepted (the size prefix is untrusted).
pub const MAX_DECOMPRESSED: usize = 64 * 1024 * 1024;

pub fn decompress<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CodecError> {
    if bytes.len() < 4 {
        return Err(CodecError::Decompress("too short".into()));
    }
    let size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if size > MAX_DECOMPRESSED {
        return Err(CodecError::TooLarge(size));
    }
    let raw = lz4_flex::decompress_size_prepended(bytes)
        .map_err(|e| CodecError::Decompress(e.to_string()))?;
    Ok(postcard::from_bytes(&raw)?)
}
