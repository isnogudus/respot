//! The player's log. A terminal UI has nowhere to print to, so the log is
//! off unless RESPOT_LOG names a file to append it to.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Mutex;

use log::{LevelFilter, Log, Metadata, Record};

struct FileLog(Mutex<File>);

impl Log for FileLog {
    fn enabled(&self, _: &Metadata) -> bool {
        true
    }

    fn log(&self, record: &Record) {
        let now = chrono::Local::now().format("%H:%M:%S%.3f");
        if let Ok(mut file) = self.0.lock() {
            let _ = writeln!(
                file,
                "{now} {:5} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

/// Starts logging to the file RESPOT_LOG names, if any. RESPOT_LOG_LEVEL
/// picks how much: error, warn, info (the default), debug or trace.
pub fn install() {
    let Some(path) = std::env::var_os("RESPOT_LOG").filter(|p| !p.is_empty()) else {
        return;
    };
    let Ok(file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let level = std::env::var("RESPOT_LOG_LEVEL")
        .ok()
        .and_then(|level| level.parse().ok())
        .unwrap_or(LevelFilter::Info);
    if log::set_boxed_logger(Box::new(FileLog(Mutex::new(file)))).is_ok() {
        log::set_max_level(level);
    }
}
