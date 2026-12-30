//! One variable-length native query per process list, not one handle per process.
//! The inspector and periodic image checks use limited query rights.
use std::{
    io,
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use windows_sys::{
    Wdk::System::{
        SystemInformation::{
            NtQuerySystemInformation, SystemProcessInformation,
            SystemProcessorPerformanceInformation,
        },
        Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
    },
    Win32::{
        Foundation::{
            FILETIME, HANDLE, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING,
        },
        Security::{GetTokenInformation, LookupAccountSidW, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::{
            SystemInformation::{
                GetSystemWindowsDirectoryW, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
            },
            Threading::{
                ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetProcessTimes, OpenProcess,
                OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            WindowsProgramming::{
                SYSTEM_PROCESS_INFORMATION as ProcessInfo,
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION as CpuInfo,
                SYSTEM_THREAD_INFORMATION as ThreadInfo,
            },
        },
    },
};

use super::{CpuTime, Details, Sample, changed_process};
use crate::model::{Io, Key, Process, State, Thread, ThreadGroup, clean};

const FILETIME_EPOCH: u64 = 116_444_736_000_000_000;
const MAX_BUFFER: usize = 512 * 1024 * 1024;

pub struct Collector {
    buffer: Vec<u64>,
    cpu: Vec<CpuInfo>,
    io_enabled: bool,
}

impl Collector {
    pub fn new(io_enabled: bool, _readers: usize, _fresh: bool) -> io::Result<Self> {
        // SAFETY: this API takes only a documented processor group identifier.
        let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        if cores == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            buffer: vec![0; 128 * 1024],
            cpu: vec![CpuInfo::default(); cores as usize],
            io_enabled,
        })
    }

    pub fn sample_cpus(&mut self) -> io::Result<Sample> {
        let mut sample = Sample::default();
        let mut used = 0;
        // SAFETY: the contiguous, initialized array is writable up to the supplied byte size.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessorPerformanceInformation,
                self.cpu.as_mut_ptr().cast(),
                size_of_val(&*self.cpu) as u32,
                &mut used,
            )
        };
        if status < 0 {
            return Err(nt_error("processor counters", status));
        }
        let count = used as usize / size_of::<CpuInfo>();
        sample.host.core_ids.extend(0..count as u32);
        for c in self.cpu.get(..count).ok_or_else(invalid)? {
            let time = CpuTime {
                total: (c.KernelTime + c.UserTime) as u64,
                idle: c.IdleTime as u64,
            };
            sample.cpu.total += time.total;
            sample.cpu.idle += time.idle;
            sample.cores.push(time);
        }

        Ok(sample)
    }

    pub fn sample(&mut self, thread_pid: Option<u32>) -> io::Result<Sample> {
        let mut sample = self.sample_cpus()?;
        let mut mem = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: mem has the size and layout requested by GlobalMemoryStatusEx.
        if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
            return Err(io::Error::last_os_error());
        }
        sample.host.memory_total = mem.ullTotalPhys;
        sample.host.memory_used = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
        // SAFETY: GetTickCount64 takes no parameters and reads system uptime.
        sample.host.uptime_secs = unsafe { GetTickCount64() } / 1000;
        sample.host.io_enabled = self.io_enabled;
        let mut used = 0;
        let now = FILETIME_EPOCH
            + (SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                / 100) as u64;
        loop {
            let bytes = size_of_val(&*self.buffer);
            // SAFETY: the u64 allocation is aligned for native process entries, and
            // all successful response lengths and offsets are checked before use.
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast(),
                    bytes as u32,
                    &mut used,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL {
                let next = (used as usize).max(bytes + bytes / 2);
                if next > MAX_BUFFER {
                    return Err(invalid());
                }
                self.buffer.resize(next.div_ceil(8), 0);
                continue;
            }
            if status < 0 {
                return Err(nt_error("process counters", status));
            }
            let data = as_bytes(&self.buffer)
                .get(..used as usize)
                .ok_or_else(invalid)?;
            (sample.processes, sample.thread_sample) =
                decode_processes(data, now, self.io_enabled, thread_pid)?;
            return Ok(sample);
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Windows process information",
    )
}

fn nt_error(what: &str, status: i32) -> io::Error {
    io::Error::other(format!("cannot query {what} (NTSTATUS {status:#010x})"))
}

fn as_bytes(words: &[u64]) -> &[u8] {
    // SAFETY: u64 contains no padding and the borrow is tied to the original slice.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), size_of_val(words)) }
}

/// Only use the returned pointer as an offset into our own validated allocation.
fn read_string(text: UNICODE_STRING, buf: &[u8]) -> Option<String> {
    let len = usize::from(text.Length);
    let offset = (text.Buffer as usize).checked_sub(buf.as_ptr() as usize)?;
    if len == 0 || !len.is_multiple_of(2) || text.Length > text.MaximumLength {
        return None;
    }
    let raw = buf.get(offset..offset.checked_add(len)?)?;
    if !raw.as_ptr().cast::<u16>().is_aligned() {
        return None;
    }
    // SAFETY: the checked subslice is aligned to u16 and has even byte length.
    let units = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u16>(), len / 2) };
    Some(String::from_utf16_lossy(units))
}

fn decode_processes(
    mut buf: &[u8],
    now: u64,
    io_enabled: bool,
    thread_pid: Option<u32>,
) -> io::Result<(Vec<Process>, Option<ThreadGroup>)> {
    let observed_at = Some(Instant::now());
    let mut sample = None;
    let mut processes = Vec::with_capacity(256);
    loop {
        let header = buf.get(..size_of::<ProcessInfo>()).ok_or_else(invalid)?;
        // SAFETY: header contains a complete native structure of integer and raw pointer
        // fields. read_unaligned copies it, and no embedded pointer is dereferenced.
        let info = unsafe { header.as_ptr().cast::<ProcessInfo>().read_unaligned() };
        let next = info.NextEntryOffset as usize;
        let record = if next == 0 {
            buf
        } else {
            buf.get(..next).ok_or_else(invalid)?
        };
        let threads = record.get(size_of::<ProcessInfo>()..).ok_or_else(invalid)?;
        let pid = info.UniqueProcessId as usize as u32;
        if pid != 0 {
            // winternl.h reserves these fields. Their native layout is documented in
            // phnt's SYSTEM_PROCESS_INFORMATION: Create/User/KernelTime at 32/40/48,
            // InheritedFromUniqueProcessId at Reserved2, then IO_COUNTERS at Reserved7.
            let time =
                |offset| u64::from_ne_bytes(info.Reserved1[offset..offset + 8].try_into().unwrap());
            let start_id = time(24);
            let image = read_string(info.ImageName, record).unwrap_or_else(|| {
                if pid == 4 {
                    "System".into()
                } else {
                    format!("PID {pid}")
                }
            });
            let mut watch = (thread_pid == Some(pid)).then(|| ThreadGroup {
                pid,
                start_id,
                entries: Vec::new(),
            });
            let state = thread_state(threads, info.NumberOfThreads, watch.as_mut());
            if let Some(group) = &mut watch {
                for thread in &mut group.entries {
                    thread.observed_at = observed_at;
                }
                sample = watch;
            }
            processes.push(Process {
                pid,
                start_id,
                ppid: info.Reserved2 as usize as u32,
                name: clean(&image),
                state,
                threads: info.NumberOfThreads,
                priority: info.BasePriority,
                session: info.SessionId,
                age_secs: now.saturating_sub(start_id) / 10_000_000,
                observed_at,
                cpu_time_us: time(32).saturating_add(time(40)) / 10,
                rss_bytes: info.WorkingSetSize as u64,
                virtual_bytes: info.VirtualSize as u64,
                io_bytes: io_enabled.then_some(Io {
                    read: info.Reserved7[3] as u64,
                    write: info.Reserved7[4] as u64,
                }),
                handles: Some(info.HandleCount),
                ..Process::default()
            });
        }
        if next == 0 {
            break;
        }
        buf = &buf[next..];
    }
    Ok((processes, sample))
}

fn thread_state(data: &[u8], count: u32, mut watch: Option<&mut ThreadGroup>) -> State {
    let chunks = data.as_chunks::<{ size_of::<ThreadInfo>() }>().0;
    if count == 0 || count as usize > chunks.len() {
        return State::Unknown;
    }
    let mut state = State::Stopped;
    for chunk in &chunks[..count as usize] {
        // SAFETY: each chunk contains an entire ThreadInfo; fields are integers and
        // opaque pointers and the copy does not require alignment.
        let thread = unsafe { chunk.as_ptr().cast::<ThreadInfo>().read_unaligned() };
        let current = match thread.ThreadState {
            2 => State::Running,
            1 | 3 | 7 => State::Ready,
            5 if matches!(thread.WaitReason, 5 | 12) => State::Stopped,
            _ => State::Waiting,
        };
        state = match (state, current) {
            (State::Running, _) | (_, State::Running) => State::Running,
            (State::Ready, _) | (_, State::Ready) => State::Ready,
            (State::Waiting, _) | (_, State::Waiting) => State::Waiting,
            _ => State::Stopped,
        };
        if let Some(group) = &mut watch {
            let [kernel, user, created] = thread.Reserved1;
            group.entries.push(Thread {
                tid: thread.ClientId.UniqueThread as usize as u32,
                start_id: created as u64,
                priority: thread.Priority,
                state: current,
                cpu_time_us: kernel.saturating_add(user).max(0) as u64 / 10,
                ..Thread::default()
            });
        } else if state == State::Running {
            break;
        }
    }
    state
}

pub fn windows_root() -> Option<String> {
    let mut path = [0_u16; 512];
    // SAFETY: this is a writable buffer and the capacity is in UTF-16 units.
    let n = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return None;
    }
    String::from_utf16(&path[..n]).ok()
}

fn open_checked(key: Key) -> io::Result<OwnedHandle> {
    // SAFETY: the handle is checked for null and transferred to OwnedHandle once.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned an owned, valid handle.
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let handle = process.as_raw_handle();
    let [mut created, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the process is held open and the FILETIME outputs are distinct.
    if unsafe { GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let stamp = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    if stamp != key.start_id {
        return Err(changed_process());
    }
    Ok(process)
}

fn executable_name(handle: HANDLE) -> Option<String> {
    let read = |path: &mut [u16]| {
        let mut len = path.len() as u32;
        // SAFETY: len is the capacity in UTF-16 units and handle remains open.
        let success = unsafe { QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) };
        if success == 0 {
            return None;
        }
        String::from_utf16(path.get(..len as usize)?).ok()
    };
    read(&mut [0; 512]).or_else(|| read(&mut vec![0; 32768]))
}

pub fn image_path(key: Key) -> Option<String> {
    let process = open_checked(key).ok()?;
    executable_name(process.as_raw_handle())
}

pub fn details(key: Key) -> io::Result<Details> {
    let process = open_checked(key)?;
    let handle = process.as_raw_handle();
    let executable = executable_name(handle);
    Ok(Details {
        owner: owner(handle),
        executable,
        command: command(handle),
        open_files: None,
    })
}

fn command(process: HANDLE) -> Option<String> {
    let mut storage = vec![0_u64; 8192 + 4];
    let mut used = 0;
    // SAFETY: storage is aligned and sized for UNICODE_STRING plus its UTF-16 text.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            ProcessCommandLineInformation,
            storage.as_mut_ptr().cast(),
            size_of_val(&*storage) as u32,
            &mut used,
        )
    };
    if status < 0 || (used as usize) < size_of::<UNICODE_STRING>() {
        return None;
    }
    // SAFETY: the buffer is large and aligned enough for the returned integer/pointer fields.
    let text = unsafe { storage.as_ptr().cast::<UNICODE_STRING>().read() };
    read_string(text, as_bytes(&storage).get(..used as usize)?)
}

fn owner(process: HANDLE) -> Option<String> {
    let mut handle = ptr::null_mut();
    // SAFETY: handle is a writable output; process is valid for this call.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut handle) } == 0 {
        return None;
    }
    // SAFETY: a successful OpenProcessToken transfers ownership of the token.
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut storage = [0_u64; 128];
    let mut used = 0;
    // SAFETY: writable aligned storage holds TOKEN_USER and its SID.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut used,
        )
    } == 0
    {
        return None;
    }
    // SAFETY: successful TokenUser output starts with TOKEN_USER, and storage
    // remains in scope through the SID lookup.
    let sid = unsafe { (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut name = [0_u16; 256];
    let mut domain = [0_u16; 256];
    let (mut n, mut d, mut kind) = (name.len() as u32, domain.len() as u32, 0);
    // SAFETY: both lengths are in UTF-16 units and the SID came from Windows.
    if unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut n,
            domain.as_mut_ptr(),
            &mut d,
            &mut kind,
        )
    } == 0
    {
        return None;
    }
    let name = String::from_utf16_lossy(&name[..n as usize]);
    let domain = String::from_utf16_lossy(&domain[..d as usize]);
    Some(if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_response_lengths() {
        assert!(decode_processes(&[0; 12], 0, true, None).is_err());
        let mut broken = [0; size_of::<ProcessInfo>()];
        broken[0] = 1;
        assert!(decode_processes(&broken, 0, true, None).is_err());
        assert!(read_string(UNICODE_STRING::default(), &broken).is_none());
    }

    #[test]
    fn native_query_matches_this_process() {
        let mut collector = Collector::new(true, 1, false).unwrap();
        let sample = collector.sample(Some(std::process::id())).unwrap();
        let p = sample
            .processes
            .iter()
            .find(|p| p.pid == std::process::id())
            .unwrap();
        assert!(p.name.to_ascii_lowercase().contains("rustymon"));
        assert!(p.threads > 0);
        let group = sample.thread_sample.unwrap();
        assert!(group.belongs_to(p));
        assert_eq!(group.entries.len(), p.threads as usize);
        assert!(p.io_bytes.is_some());
        assert!(details(p.key()).unwrap().executable.is_some());
        assert_eq!(image_path(p.key()), details(p.key()).unwrap().executable);
        assert!(
            image_path(Key {
                start_id: p.start_id + 1,
                pid: p.pid
            })
            .is_none()
        );
        assert!(
            details(Key {
                pid: p.pid,
                start_id: 1
            })
            .is_err()
        );
    }
}
