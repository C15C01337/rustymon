//! Native counters and identity-checked image lookups. Owner and command
//! line details are resolved separately for the selected process.
use crate::model::{Host, Process, ThreadGroup};
use std::io;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Collector, details, image_path};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Collector, details, image_path, windows_root};

#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("RustyMon supports Linux and Windows.");

#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTime {
    pub total: u64,
    pub idle: u64,
}

#[derive(Default)]
pub struct Sample {
    pub host: Host,
    pub cpu: CpuTime,
    pub cores: Vec<CpuTime>,
    pub processes: Vec<Process>,
    pub thread_sample: Option<ThreadGroup>,
}

#[derive(Debug, Default)]
pub struct Details {
    pub owner: Option<String>,
    pub executable: Option<String>,
    pub command: Option<String>,
    pub open_files: Option<usize>,
}

pub fn changed_process() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "process exited or PID was reused")
}
