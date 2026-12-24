//! Reading the bytes a container parser asks for.
//!
//! The host hands every content-plugin call a `blob` (the file being
//! inspected) and caps one `read` call at 4 MiB, so the parsers here ask for
//! box/chunk headers first and only read the ranges they need. Parser code is
//! written against [`ByteSource`] so the unit tests can feed it plain slices.

use crate::lumafiles::plugin::types::{Blob, PluginError};

/// One host `blob.read` call returns at most this many bytes.
pub(crate) const MAX_READ: u32 = 4 * 1024 * 1024;

/// The byte view a container parser works on.
pub(crate) trait ByteSource {
    fn size(&self) -> u64;

    fn read(&self, offset: u64, len: u32) -> Result<Vec<u8>, PluginError>;
}

impl ByteSource for Blob {
    fn size(&self) -> u64 {
        Blob::size(self)
    }

    fn read(&self, offset: u64, len: u32) -> Result<Vec<u8>, PluginError> {
        Blob::read(self, offset, len)
    }
}

/// Read `len` bytes at `offset`, clamped to the end of the source.
///
/// `len` above [`MAX_READ`] is split into several host calls: parsers pass the
/// size of a box they already know fits, and this keeps them from having to
/// care about the per-call cap.
pub(crate) fn read_at(
    source: &dyn ByteSource,
    offset: u64,
    len: u64,
) -> Result<Vec<u8>, PluginError> {
    let size = source.size();
    let offset = offset.min(size);
    let len = len.min(size - offset);
    let mut bytes = Vec::with_capacity(len.min(u64::from(MAX_READ)) as usize);
    let mut position = 0u64;
    while position < len {
        let chunk_len = (len - position).min(u64::from(MAX_READ));
        let chunk_len = u32::try_from(chunk_len).unwrap_or(MAX_READ);
        let chunk = source.read(offset + position, chunk_len)?;
        if chunk.is_empty() {
            break;
        }
        position += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Read up to `limit` bytes from the start of the source.
pub(crate) fn read_prefix(source: &dyn ByteSource, limit: u64) -> Result<Vec<u8>, PluginError> {
    read_at(source, 0, limit.min(source.size()))
}

/// What the columns are computed from: whatever a container header said.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct VideoMeta {
    pub duration_seconds: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_codec: Option<&'static str>,
    pub audio_codec: Option<&'static str>,
    pub frame_rate: Option<f64>,
}

/// Read a big-endian `u32` at `offset`, if the slice holds it.
pub(crate) fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Read a big-endian `u64` at `offset`, if the slice holds it.
pub(crate) fn be_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// Read a little-endian `u16` at `offset`, if the slice holds it.
pub(crate) fn le_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

/// Read a little-endian `u32` at `offset`, if the slice holds it.
pub(crate) fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    impl ByteSource for &[u8] {
        fn size(&self) -> u64 {
            self.len() as u64
        }

        fn read(&self, offset: u64, len: u32) -> Result<Vec<u8>, PluginError> {
            let start = usize::try_from(offset).map_err(|_| PluginError::Other("offset".into()))?;
            let start = start.min(self.len());
            let end = start.saturating_add(len as usize).min(self.len());
            Ok(self[start..end].to_vec())
        }
    }

    #[test]
    fn a_read_past_the_end_is_clamped() {
        let data = [1u8, 2, 3, 4];
        assert_eq!(read_at(&&data[..], 2, 100).expect("read"), vec![3, 4]);
        assert_eq!(
            read_at(&&data[..], 100, 10).expect("read"),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn integers_are_read_with_bounds_checks() {
        let data = [0x00, 0x00, 0x01, 0x00];
        assert_eq!(be_u32(&data, 0), Some(0x0000_0100));
        assert_eq!(be_u64(&data, 0), None);
        assert_eq!(le_u16(&data, 2), Some(0x0001));
    }
}
