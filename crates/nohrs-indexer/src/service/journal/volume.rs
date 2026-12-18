#![allow(unsafe_code)]
use super::{Cursor, RECORD_NUMBER, State, field, invalid, parse, prepare_record};
use std::os::windows::{
    fs::{FileExt as _, OpenOptionsExt as _},
    io::AsRawHandle as _,
};
use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    io,
};
use windows::Win32::{
    Foundation::HANDLE,
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            FSCTL_GET_NTFS_FILE_RECORD, FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_QUERY_USN_JOURNAL,
            FSCTL_READ_USN_JOURNAL,
        },
    },
};

const BUFFER_SIZE: usize = 1024 * 1024;
const MAX_BATCHES: usize = 256;
const MAX_CHANGES: usize = 32_768;

pub(in crate::service) struct Journal {
    file: File,
    record_size: usize,
    cluster_size: usize,
    sector_size: usize,
}

impl Journal {
    pub fn open(root: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(7)
            .open(format!(r"\\.\{root}"))?;
        let mut geometry = [0u8; 96];
        let returned = ioctl(&file, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut geometry)?;
        let size = u32::from_le_bytes(field(&geometry[..returned], 48)?) as usize;
        if !(256..=65_536).contains(&size) {
            return Err(invalid());
        }
        let cluster = u32::from_le_bytes(field(&geometry[..returned], 44)?) as usize;
        if !(512..=2 * 1024 * 1024).contains(&cluster) {
            return Err(invalid());
        }
        let sector = u32::from_le_bytes(field(&geometry[..returned], 40)?) as usize;
        if !(512..=4096).contains(&sector) {
            return Err(invalid());
        }
        Ok(Self {
            file,
            record_size: size,
            cluster_size: cluster,
            sector_size: sector,
        })
    }

    pub fn state(&self) -> io::Result<State> {
        let mut bytes = [0u8; 80];
        let returned = ioctl(&self.file, FSCTL_QUERY_USN_JOURNAL, &[], &mut bytes)?;
        let bytes = &bytes[..returned];
        let first = i64::from_le_bytes(field(bytes, 8)?).max(i64::from_le_bytes(field(bytes, 24)?));
        let next = i64::from_le_bytes(field(bytes, 16)?);
        if first < 0 || next < first {
            return Err(invalid());
        }
        Ok(State {
            id: u64::from_le_bytes(field(bytes, 0)?),
            first,
            next,
        })
    }

    pub fn changes(&self, cursor: Cursor) -> io::Result<(Cursor, BTreeSet<u64>)> {
        let state = self.state()?;
        if !state.accepts(cursor) {
            return Err(invalid());
        }
        let mut input = [0u8; 48];
        input[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        input[32..40].copy_from_slice(&cursor.id.to_le_bytes());
        input[40..42].copy_from_slice(&2u16.to_le_bytes());
        input[42..44].copy_from_slice(&3u16.to_le_bytes());
        // BytesToWaitFor=0：没有变化立即返回，停机不依赖新文件事件。
        let mut next = cursor.next;
        let mut changes = BTreeSet::new();
        if next >= state.next {
            return Ok((cursor, changes));
        }
        let mut buffer = vec![0; BUFFER_SIZE];
        for _ in 0..MAX_BATCHES {
            if next >= state.next {
                return Ok((Cursor { next, ..cursor }, changes));
            }
            input[..8].copy_from_slice(&next.to_le_bytes());
            let returned = ioctl(&self.file, FSCTL_READ_USN_JOURNAL, &input, &mut buffer)?;
            let (after, records) = parse(&buffer[..returned], next)?;
            if after <= next {
                return Err(invalid());
            }
            changes.extend(records);
            if changes.len() > MAX_CHANGES {
                return Err(invalid());
            }
            next = after;
        }
        Err(invalid())
    }

    pub fn record(&self, number: u64) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = vec![0; 12 + self.record_size];
        let returned = ioctl(
            &self.file,
            FSCTL_GET_NTFS_FILE_RECORD,
            &number.to_le_bytes(),
            &mut bytes,
        )?;
        let bytes = &bytes[..returned];
        let found = u64::from_le_bytes(field(bytes, 0)?) & RECORD_NUMBER;
        // 此 API 对空闲槽返回前一个有效记录；不能将它误认为请求的文件。
        if found != number {
            return Ok(None);
        }
        let length = u32::from_le_bytes(field(bytes, 8)?) as usize;
        if length < 48 {
            return Err(invalid());
        }
        let record = bytes.get(12..12 + length).ok_or_else(invalid)?;
        let mut record = record.to_vec();
        prepare_record(&mut record)?;
        Ok(Some(record))
    }

    /// Reads the data of a non-resident attribute from the volume. Used for
    /// a record whose ATTRIBUTE_LIST lives outside its own 1 KB record; the
    /// list names the extension records that hold the rest of its attributes.
    /// Anything the journal cannot safely gather is refused as `Unsupported`
    /// so the caller keeps its snapshot and retries later instead of losing
    /// journal tracking.
    pub fn attribute_data(&self, attribute: &[u8]) -> io::Result<Vec<u8>> {
        let unsupported = || {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "a non-resident attribute cannot be read from the volume",
            )
        };
        let why = |what: &str| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("a non-resident attribute cannot be read from the volume: {what}"),
            )
        };
        // Attribute flags: compressed and encrypted data cannot be read as
        // plain clusters here. Attribute lists are never either in practice.
        let flags = u16::from_le_bytes(field(attribute, 0x0C).map_err(|_| unsupported())?);
        if flags & 0x0001 != 0 || flags & 0x4000 != 0 {
            return Err(why("it is compressed or encrypted"));
        }
        // A list split over several extents would need its VCNs stitched
        // together; the base extent alone is the common case, and anything
        // else is refused rather than read at the wrong cluster.
        if u64::from_le_bytes(field(attribute, 0x10).map_err(|_| unsupported())?) != 0 {
            return Err(why("its list starts at a later extent"));
        }
        let size = u64::from_le_bytes(field(attribute, 0x30).map_err(|_| unsupported())?);
        let size = usize::try_from(size).map_err(|_| why("its size does not fit memory"))?;
        if size > 64 * 1024 * 1024 {
            return Err(why("its size is past the limit"));
        }
        let runs =
            crate::mft::data_runs(attribute).ok_or_else(|| why("its runs are unreadable"))?;
        let mut data = Vec::with_capacity(size);
        let mut remaining = size as u64;
        for (lcn, clusters) in runs {
            if remaining == 0 {
                break;
            }
            let bytes = clusters
                .saturating_mul(self.cluster_size as u64)
                .min(remaining);
            let bytes = usize::try_from(bytes).map_err(|_| why("its runs are too large"))?;
            let start = data.len();
            data.resize(start + bytes, 0);
            if let Some(lcn) = lcn {
                let base = lcn
                    .checked_mul(self.cluster_size as u64)
                    .ok_or_else(|| why("its cluster is past the volume"))?;
                // A volume handle only reads whole sectors; the last run may
                // end in the middle of one, so the buffer is rounded up and
                // the extra bytes are dropped again.
                let read_length = bytes
                    .next_multiple_of(self.sector_size)
                    .min(clusters.saturating_mul(self.cluster_size as u64) as usize);
                let mut buffer = vec![0u8; read_length];
                let mut done = 0;
                while done < read_length {
                    let got = self
                        .file
                        .seek_read(&mut buffer[done..], base + done as u64)
                        .map_err(|error| {
                            why(&format!(
                                "reading cluster {lcn} at {}: {error}",
                                base + done as u64
                            ))
                        })?;
                    if got == 0 {
                        return Err(why(&format!(
                            "reading cluster {lcn} at {} returned nothing",
                            base + done as u64
                        )));
                    }
                    done += got;
                }
                data[start..start + bytes].copy_from_slice(&buffer[..bytes]);
            }
            remaining -= bytes as u64;
        }
        if remaining != 0 {
            return Err(why("its runs cover less than its size"));
        }
        Ok(data)
    }
}

fn ioctl(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
    let mut returned = 0;
    // 所有指针对应存活的切片，句柄由 File 持有，调用是同步的。
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            code,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            Some(output.as_mut_ptr().cast()),
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(io::Error::from)?;
    if returned as usize > output.len() {
        return Err(invalid());
    }
    Ok(returned as usize)
}
