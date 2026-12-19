//! Reading a plugin's PE header to learn what it was built for, without
//! running anything in it (design document §5.1).
//!
//! A 64-bit program can only load 64-bit DLLs, and Total Commander plugins
//! ship in both sizes, sometimes under the same extension. So the header is
//! read before a plugin is ever handed to a bridge: 64-bit goes on, 32-bit is
//! refused, and the rest is refused as an architecture nothing here runs.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// What a PE file's `Machine` field says it was built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    /// x86-64: `IMAGE_FILE_MACHINE_AMD64`.
    X64,
    /// 32-bit x86: `IMAGE_FILE_MACHINE_I386`.
    X86,
    /// Anything else, such as ARM64, by its number.
    Other(u16),
}

impl Machine {
    /// Whether this is a plugin the x64 bridge can load.
    pub fn is_x64(self) -> bool {
        matches!(self, Self::X64)
    }

    fn from_code(code: u16) -> Self {
        // winnt.h: IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386.
        match code {
            0x8664 => Self::X64,
            0x014c => Self::X86,
            other => Self::Other(other),
        }
    }
}

/// What the executable at `path` was built for. The error is
/// [`io::ErrorKind::InvalidData`] for a file that is not a Windows
/// executable at all.
pub fn machine(path: &Path) -> io::Result<Machine> {
    let mut file = File::open(path)?;
    machine_of(&mut file)
}

/// [`machine`], over anything that can be read and seeked.
pub fn machine_of(input: &mut (impl Read + Seek)) -> io::Result<Machine> {
    // The DOS header is 64 bytes; its last field says where the PE header is.
    let mut dos = [0u8; 64];
    input.read_exact(&mut dos)?;
    if dos[..2] != *b"MZ" {
        return Err(not_executable());
    }
    let header_at = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]);
    input.seek(SeekFrom::Start(u64::from(header_at)))?;
    let mut pe = [0u8; 6];
    input.read_exact(&mut pe)?;
    if pe[..4] != *b"PE\0\0" {
        return Err(not_executable());
    }
    Ok(Machine::from_code(u16::from_le_bytes([pe[4], pe[5]])))
}

fn not_executable() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "not a Windows executable")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// An executable for `machine`, with its PE header at `header_at`.
    fn executable(machine: u16, header_at: u8) -> Vec<u8> {
        let mut bytes = vec![0u8; usize::from(header_at) + 6];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&u32::from(header_at).to_le_bytes());
        bytes[usize::from(header_at)..usize::from(header_at) + 4].copy_from_slice(b"PE\0\0");
        bytes[usize::from(header_at) + 4..].copy_from_slice(&machine.to_le_bytes());
        bytes
    }

    #[test]
    fn the_machine_field_is_read_from_where_the_dos_header_points() {
        for (code, expected) in [
            (0x8664, Machine::X64),
            (0x014c, Machine::X86),
            (0xaa64, Machine::Other(0xaa64)),
        ] {
            assert_eq!(
                machine_of(&mut io::Cursor::new(executable(code, 0x80))).unwrap(),
                expected
            );
        }
        assert!(Machine::X64.is_x64());
        assert!(!Machine::X86.is_x64());
        assert!(!Machine::Other(0xaa64).is_x64());
    }

    #[test]
    fn files_that_are_not_executables_are_an_error() {
        let text = "just some text, repeated until it is longer than a DOS header. ".repeat(2);
        let mut text = io::Cursor::new(text.into_bytes());
        assert_eq!(
            machine_of(&mut text).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let mut truncated = io::Cursor::new(b"MZ".to_vec());
        assert_eq!(
            machine_of(&mut truncated).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );

        let mut no_signature = executable(0, 0x80);
        no_signature[0x80] = b'X';
        assert_eq!(
            machine_of(&mut io::Cursor::new(no_signature))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    #[cfg(windows)]
    fn the_running_program_is_read_as_what_it_was_built_for() {
        let own = std::env::current_exe().unwrap();
        let machine = machine(&own).unwrap();
        if cfg!(target_arch = "x86_64") {
            assert_eq!(machine, Machine::X64);
        }
        assert_eq!(machine.is_x64(), cfg!(target_arch = "x86_64"));
    }

    #[test]
    #[cfg(not(windows))]
    fn a_program_that_is_not_a_pe_file_is_not_read_as_one() {
        // This test program is an ELF or a Mach-O file: neither begins with
        // what a plugin has to.
        let own = std::env::current_exe().unwrap();
        assert_eq!(
            machine(&own).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
