//! A small rotating diagnostic log (`dualvoice.log`, three files of up to 512 KB).
//!
//! It records starts, connections, failures and device problems. It never
//! records audio, keys or the content of network packets.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SIZE: u64 = 512 * 1024;
const KEPT: usize = 3;

struct Logger {
    path: PathBuf,
    file: File,
    size: u64,
}

static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);

/// Starts logging into `dir`. Without a usable folder, logging stays off.
pub fn init(dir: &std::path::Path) {
    let path = dir.join("dualvoice.log");
    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    *LOGGER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Logger { path, file, size });
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        line(format!("PANIC: {info}"));
        previous(info);
    }));
}

/// Writes one line.
pub fn line(message: impl Display) {
    let mut guard = LOGGER.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(logger) = guard.as_mut() else { return };
    let text = format!("{} {message}\n", timestamp(now_seconds()));
    if logger.size + text.len() as u64 > MAX_SIZE {
        rotate(logger);
    }
    if logger.file.write_all(text.as_bytes()).is_ok() {
        logger.size += text.len() as u64;
    }
}

fn rotate(logger: &mut Logger) {
    for index in (1..KEPT).rev() {
        let from = numbered(&logger.path, index - 1);
        let to = numbered(&logger.path, index);
        let _ = fs::rename(from, to);
    }
    if let Ok(file) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&logger.path)
    {
        logger.file = file;
        logger.size = 0;
    }
}

fn numbered(path: &std::path::Path, index: usize) -> PathBuf {
    if index == 0 {
        path.to_path_buf()
    } else {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `2026-12-14 02:13:07` (UTC) from Unix seconds.
pub fn timestamp(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_correct() {
        assert_eq!(timestamp(0), "1970-01-01 00:00:00");
        assert_eq!(timestamp(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(timestamp(1_797_214_387), "2026-12-14 02:13:07");
    }
}
