//! Size-capped log file writer rotating `tgtrunkd.log` into `.1`..`.N` backups.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const LOG_FILE_NAME: &str = "tgtrunkd.log";
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
pub const MAX_ROTATED_FILES: usize = 3;

/// Append-only log file that rotates once writes would exceed `max_bytes`.
pub struct RotatingLogFile {
    path: PathBuf,
    file: Option<File>,
    current_len: u64,
    max_bytes: u64,
    max_backups: usize,
}

impl RotatingLogFile {
    /// Opens or creates `dir/file_name`, seeding the byte counter from existing file size.
    pub fn open(
        dir: &Path,
        file_name: &str,
        max_bytes: u64,
        max_backups: usize,
    ) -> io::Result<Self> {
        let path = dir.join(file_name);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let current_len = file.metadata()?.len();
        Ok(Self {
            path,
            file: Some(file),
            current_len,
            max_bytes,
            max_backups,
        })
    }

    fn rotated_path(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_os_string();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close handle before renaming so Windows NTFS allows moving the active log file.
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }

        if self.max_backups == 0 {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&self.path)?;
            self.file = Some(file);
            self.current_len = 0;
            return Ok(());
        }

        let oldest = self.rotated_path(self.max_backups);
        if oldest.exists() {
            let _ = fs::remove_file(&oldest);
        }
        for index in (1..self.max_backups).rev() {
            let src = self.rotated_path(index);
            if src.exists() {
                let dst = self.rotated_path(index + 1);
                if dst.exists() {
                    let _ = fs::remove_file(&dst);
                }
                fs::rename(&src, &dst)?;
            }
        }
        if self.path.exists() {
            let first = self.rotated_path(1);
            if first.exists() {
                let _ = fs::remove_file(&first);
            }
            fs::rename(&self.path, &first)?;
        }

        let fresh = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.file = Some(fresh);
        self.current_len = 0;
        Ok(())
    }
}

impl Write for RotatingLogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let incoming = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        if self.max_bytes > 0
            && self.current_len > 0
            && self.current_len.saturating_add(incoming) > self.max_bytes
        {
            self.rotate()?;
        }

        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file handle closed"))?;
        let written = file.write(buf)?;
        self.current_len = self
            .current_len
            .saturating_add(u64::try_from(written).unwrap_or(u64::MAX));
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotated_path(dir: &Path, index: usize) -> PathBuf {
        dir.join(format!("{LOG_FILE_NAME}.{index}"))
    }

    #[test]
    fn rotates_and_shifts_backups_capped_at_max_backups() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut log = RotatingLogFile::open(dir.path(), LOG_FILE_NAME, 10, 3).expect("open log");

        // Four 8-byte writes force three rotations: active=w4, .1=w3, .2=w2, .3=w1.
        for chunk in [b"11111111", b"22222222", b"33333333", b"44444444"] {
            log.write_all(chunk).expect("write chunk");
        }
        log.write_all(b"55555555").expect("write fifth chunk");
        log.flush().expect("flush");

        assert_eq!(
            fs::read(dir.path().join(LOG_FILE_NAME)).expect("active"),
            b"55555555"
        );
        assert_eq!(
            fs::read(rotated_path(dir.path(), 1)).expect(".1"),
            b"44444444"
        );
        assert_eq!(
            fs::read(rotated_path(dir.path(), 2)).expect(".2"),
            b"33333333"
        );
        assert_eq!(
            fs::read(rotated_path(dir.path(), 3)).expect(".3"),
            b"22222222"
        );
        assert!(
            !rotated_path(dir.path(), 4).exists(),
            "backup .4 must not exist when capped at 3"
        );
    }

    #[test]
    fn reopen_respects_existing_size_and_rotates_on_overflow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let active = dir.path().join(LOG_FILE_NAME);
        fs::write(&active, b"abcdef").expect("seed active log");

        let mut log = RotatingLogFile::open(dir.path(), LOG_FILE_NAME, 10, 2).expect("reopen log");
        log.write_all(b"1234").expect("fits exactly in 10 bytes");
        assert!(!rotated_path(dir.path(), 1).exists());

        log.write_all(b"Z")
            .expect("overflows 10 bytes and triggers rotation");
        log.flush().expect("flush");

        assert_eq!(fs::read(&active).expect("active"), b"Z");
        assert_eq!(
            fs::read(rotated_path(dir.path(), 1)).expect(".1"),
            b"abcdef1234"
        );
    }

    #[test]
    fn zero_backups_truncates_active_file_instead_of_creating_dot_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut log = RotatingLogFile::open(dir.path(), LOG_FILE_NAME, 8, 0).expect("open log");
        log.write_all(b"aaaaaa").expect("first write");
        log.write_all(b"bbbbbb").expect("second write truncates");
        log.flush().expect("flush");

        assert_eq!(
            fs::read(dir.path().join(LOG_FILE_NAME)).expect("active"),
            b"bbbbbb"
        );
        assert!(!rotated_path(dir.path(), 1).exists());
    }
}
