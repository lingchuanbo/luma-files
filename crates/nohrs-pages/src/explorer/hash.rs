//! Right-click "calculate hash": the MD5, SHA-1 or SHA-256 of the selected
//! files, one per line on the clipboard, so a download can be checked against
//! the checksum its author publishes without leaving the window.

use std::io::Read;
use std::path::PathBuf;

use gpui::*;
use md5::Md5;
use nohrs_core::i18n;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{k, t, tf};
use sha1::Sha1;
use sha2::{Digest as _, Sha256};

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// The digest a hash row asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Algorithm {
    Md5,
    Sha1,
    Sha256,
}

impl Algorithm {
    /// The name shown in the menu and written before the digest.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
        }
    }
}

impl ExplorerPane {
    /// Copies the hash of every selected file to the clipboard.
    pub(crate) fn copy_hashes(&mut self, algorithm: Algorithm, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .collect();
        if paths.is_empty() {
            self.set_status(
                StatusLevel::Info,
                t!("Selecione um arquivo para calcular o hash.").to_string(),
            );
            cx.notify();
            return;
        }
        let task = cx.background_spawn(async move {
            let mut lines = Vec::with_capacity(paths.len());
            let mut failure = None;
            for path in paths {
                match hash_file(&path, algorithm) {
                    Ok(hash) => lines.push(format!(
                        "{hash}  {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    )),
                    Err(error) => {
                        failure = Some(tf!(
                            "Não foi possível calcular o hash: {error}",
                            error = format!("{}: {error}", path.display())
                        ));
                        break;
                    }
                }
            }
            (lines, failure)
        });
        cx.spawn(async move |this, cx| {
            let (lines, failure) = task.await;
            this.update(cx, |pane, cx| {
                match failure {
                    Some(message) => pane.set_status(StatusLevel::Error, message),
                    None => {
                        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                        pane.set_status(
                            StatusLevel::Info,
                            i18n::plural(
                                lines.len(),
                                k!("{n} hash copiado"),
                                k!("{n} hashes copiados"),
                            ),
                        );
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
        cx.notify();
    }
}

fn hash_file(path: &std::path::Path, algorithm: Algorithm) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut buffer = [0u8; 64 * 1024];
    match algorithm {
        Algorithm::Md5 => {
            let mut hasher = Md5::new();
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            Ok(format!("{:x}", hasher.finalize()))
        }
        Algorithm::Sha1 => {
            let mut hasher = Sha1::new();
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            Ok(format!("{:x}", hasher.finalize()))
        }
        Algorithm::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            Ok(format!("{:x}", hasher.finalize()))
        }
    }
}

#[cfg(test)]
mod tests {
    // The fixtures write into a temporary folder directly; the synchronous-fs
    // ban targets app code.
    #![allow(clippy::disallowed_methods)]

    use super::{Algorithm, hash_file};
    use sha2::{Digest, Sha256};

    #[test]
    fn the_three_digests_match_their_published_values() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("abc.txt");
        std::fs::write(&file, "abc").unwrap();
        assert_eq!(
            "900150983cd24fb0d6963f7d28e17f72",
            hash_file(&file, Algorithm::Md5).unwrap()
        );
        assert_eq!(
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            hash_file(&file, Algorithm::Sha1).unwrap()
        );
        assert_eq!(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            hash_file(&file, Algorithm::Sha256).unwrap()
        );
    }

    #[test]
    fn a_large_file_is_read_in_chunks_without_changing_the_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        let bytes = vec![0xABu8; 200 * 1024];
        std::fs::write(&file, &bytes).unwrap();
        let mut expected = Sha256::new();
        expected.update(&bytes);
        assert_eq!(
            format!("{:x}", expected.finalize()),
            hash_file(&file, Algorithm::Sha256).unwrap()
        );
    }
}
