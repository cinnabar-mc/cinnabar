//! Read-only host and process-family observations for diagnostic runs.

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Runs a numeric or hardware probe without collecting hostnames, environments or account data.
fn probe(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("{program} hardware/memory probe failed"));
    }
    String::from_utf8(output.stdout)
        .map(|v| v.trim().to_owned())
        .map_err(|e| e.to_string())
}

/// Prints CPU, RAM and OS build identity as one JSON object.
const WINDOWS_HOST_QUERY: &str = r"$ErrorActionPreference = 'Stop'
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$system = Get-CimInstance Win32_ComputerSystem
$os = Get-CimInstance Win32_OperatingSystem
$build = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
@{ cpu = $cpu.Name; ram_bytes = $system.TotalPhysicalMemory; version = $os.Version; revision = $build.UBR } | ConvertTo-Json -Compress";

/// CPU name, RAM bytes and OS version.
type Host = (String, u64, String);

/// Decodes [`WINDOWS_HOST_QUERY`]'s output, rejecting missing or empty identities.
pub(super) fn windows_host(text: &str) -> Result<Host, String> {
    let host: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let field = |name: &str| {
        host[name]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("Windows host {name} unavailable"))
    };
    let ram = host["ram_bytes"]
        .as_u64()
        .filter(|bytes| *bytes > 0)
        .ok_or("Windows host RAM unavailable")?;
    let revision = host["revision"]
        .as_u64()
        .ok_or("Windows build revision unavailable")?;
    Ok((
        field("cpu")?.to_owned(),
        ram,
        format!("Windows {}.{revision}", field("version")?),
    ))
}

/// Reads OS, CPU and RAM identity; the client supplies the selected adapter and driver separately.
pub(super) fn hardware() -> Result<Value, String> {
    let os = std::env::consts::OS;
    let (cpu, ram_bytes, os_version) = match os {
        "macos" => (
            probe("sysctl", &["-n", "machdep.cpu.brand_string"])?,
            probe("sysctl", &["-n", "hw.memsize"])?
                .parse::<u64>()
                .map_err(|e| e.to_string())?,
            probe("uname", &["-srv"])?,
        ),
        "linux" => {
            let cpu = std::fs::read_to_string("/proc/cpuinfo").map_err(|e| e.to_string())?;
            let name = cpu
                .lines()
                .find_map(|line| {
                    line.strip_prefix("model name")
                        .and_then(|v| v.split_once(':'))
                        .map(|(_, v)| v.trim().to_owned())
                })
                .ok_or("CPU identity unavailable")?;
            let memory = std::fs::read_to_string("/proc/meminfo").map_err(|e| e.to_string())?;
            let kib = memory
                .lines()
                .find_map(|line| line.strip_prefix("MemTotal:"))
                .and_then(|v| v.split_whitespace().next())
                .ok_or("RAM identity unavailable")?
                .parse::<u64>()
                .map_err(|e| e.to_string())?;
            (name, kib * 1024, probe("uname", &["-srv"])?)
        }
        "windows" => windows_host(&probe(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                WINDOWS_HOST_QUERY,
            ],
        )?)?,
        _ => return Err("benchmark host probes require Linux, macOS or Windows".into()),
    };
    Ok(
        json!({"os": os, "os_version": os_version, "arch": std::env::consts::ARCH,
        "cpu": {"name": cpu, "logical_cores": thread::available_parallelism().map_err(|e| e.to_string())?.get()}, "ram_mb": ram_bytes as f64 / 1048576.}),
    )
}

/// Memory held by a process family at one instant, or its peaks across samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Memory {
    pub(super) resident: u64,
    pub(super) private: Option<u64>, // committed private bytes, read only on Windows
}

impl Memory {
    /// Keeps the larger of each measurement; the two may peak at different times.
    fn highest(self, other: Self) -> Self {
        Self {
            resident: self.resident.max(other.resident),
            private: self.private.max(other.private),
        }
    }
}

/// Describes the sampled peaks, omitting private bytes where the platform does not report them.
pub(super) fn memory_summary(peak: Memory, samples: u64, failed: u64) -> Value {
    let mut summary = json!({"sampled_family_peak_bytes": (samples > 0).then_some(peak.resident), "samples": samples,
        "failed_samples": failed, "interval_ms": 250, "method": "sum_current_descendant_rss",
        "limitations": ["shared pages may be counted more than once", "short-lived or reparented helpers can be missed", "OS native high-water measurement unavailable"]});
    if let Some(private) = peak.private {
        summary["sampled_family_private_peak_bytes"] = json!(private);
        summary["private_method"] = json!("sum_current_descendant_private_commit");
    }
    summary
}

/// A bounded-lifetime sampler owned by the exact client process created by this runner.
pub(super) struct Sampler {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Value>>,
}

impl Sampler {
    /// Samples memory for the root and its current descendants from immediately after process spawn.
    pub(super) fn start(pid: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            let mut peak = Memory::default();
            let mut samples = 0_u64;
            let mut failed = 0_u64;
            while !stopping.load(Ordering::Acquire) {
                match sample_family(pid) {
                    Ok(memory) => {
                        peak = peak.highest(memory);
                        samples += 1;
                    }
                    Err(_) => failed += 1,
                }
                thread::sleep(Duration::from_millis(250));
            }
            memory_summary(peak, samples, failed)
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }

    /// Stops observation after acknowledged client shutdown and joins only this owned worker.
    pub(super) fn finish(mut self) -> Value {
        self.stop.store(true, Ordering::Release);
        self.worker
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or_else(|| json!({"error": "sampler failed"}))
    }
}

impl Drop for Sampler {
    /// Stops the observer even when launch, capture or shutdown fails.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Reads the resident bytes of `root` and its current descendants.
#[cfg(not(windows))]
pub(super) fn sample_family(root: u32) -> Result<Memory, String> {
    let text = probe("ps", &["-axo", "pid=,ppid=,rss="])?;
    Ok(Memory {
        resident: family_rss(&text, root)?,
        private: None,
    })
}

/// Reads the working-set and private bytes of `root` and its current descendants. Native calls
/// keep the sampler from starting a process during measured frames.
#[cfg(windows)]
pub(super) fn sample_family(root: u32) -> Result<Memory, String> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };
    let mut parents = Vec::new();
    // SAFETY: the snapshot handle is checked and owned, and the entry declares its own size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let _snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            parents.push((entry.th32ProcessID, entry.th32ParentProcessID));
            found = Process32NextW(snapshot, &mut entry);
        }
    }
    owned_memory(&parents, root, read_process)
}

/// One process's creation time and memory.
#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
pub(super) struct Process {
    pub(super) started: u64, // 100 ns ticks
    pub(super) resident: u64,
    pub(super) private: u64,
}

/// Reads one process through a single handle, or `None` once it has exited.
#[cfg(windows)]
fn read_process(pid: u32) -> Option<Process> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    let [mut started, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the process handle is checked and owned, every output outlives its call, and
    // `counters` holds `size` bytes in the extended layout this call accepts.
    let read = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let process = OwnedHandle::from_raw_handle(process);
        let handle = process.as_raw_handle();
        GetProcessTimes(handle, &mut started, &mut exited, &mut kernel, &mut user) != 0
            && K32GetProcessMemoryInfo(handle, (&raw mut counters).cast(), size) != 0
    };
    read.then(|| Process {
        started: (u64::from(started.dwHighDateTime) << 32) | u64::from(started.dwLowDateTime),
        resident: counters.WorkingSetSize as u64,
        private: counters.PrivateUsage as u64,
    })
}

/// Sums `root` and its descendants. Windows keeps a dead parent's PID in its children and may give
/// that PID to a new process, so a process older than its listed parent is not its child.
#[cfg(any(windows, test))]
pub(super) fn owned_memory(
    parents: &[(u32, u32)],
    root: u32,
    mut read: impl FnMut(u32) -> Option<Process>,
) -> Result<Memory, String> {
    const UNREADABLE: &str = "owned client memory is unreadable";
    let mut owned = std::collections::BTreeMap::from([(root, read(root).ok_or(UNREADABLE)?)]);
    family(parents, root, |pid, parent| {
        let Some(process) = read(pid) else {
            return false;
        };
        let child = owned
            .get(&parent)
            .is_some_and(|parent| parent.started <= process.started);
        if child {
            owned.insert(pid, process);
        }
        child
    })?;
    let resident: u64 = owned.values().map(|process| process.resident).sum();
    if resident == 0 {
        return Err(UNREADABLE.into());
    }
    Ok(Memory {
        resident,
        private: Some(owned.values().map(|process| process.private).sum()),
    })
}

/// Selects `root` and its descendants from `(pid, parent)` rows, never by process name.
/// `is_child` confirms each listed child and parent.
fn family(
    parents: &[(u32, u32)],
    root: u32,
    mut is_child: impl FnMut(u32, u32) -> bool,
) -> Result<BTreeSet<u32>, String> {
    if !parents.iter().any(|row| row.0 == root) {
        return Err("owned client has exited".into());
    }
    let mut selected = BTreeSet::from([root]);
    loop {
        let before = selected.len();
        for &(pid, parent) in parents {
            if selected.contains(&parent) && !selected.contains(&pid) && is_child(pid, parent) {
                selected.insert(pid);
            }
        }
        if before == selected.len() {
            return Ok(selected);
        }
    }
}

/// Sums only the selected process tree from `ps` rows of PID, parent PID and resident KiB.
#[cfg(any(not(windows), test))]
pub(super) fn family_rss(text: &str, root: u32) -> Result<u64, String> {
    let mut parents = Vec::new();
    let mut resident = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [pid, parent, kib] = fields[..] else {
            return Err("invalid process memory row".into());
        };
        let id = |field: &str| field.parse::<u32>().map_err(|e| e.to_string());
        let pid = id(pid)?;
        parents.push((pid, id(parent)?));
        resident.push((pid, kib.parse::<u64>().map_err(|e| e.to_string())?));
    }
    let selected = family(&parents, root, |_, _| true)?;
    Ok(resident
        .iter()
        .filter(|(pid, _)| selected.contains(pid))
        .map(|(_, kib)| kib * 1024)
        .sum())
}
