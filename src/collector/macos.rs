//! macOS backend of the platform layer: libproc, sysctl and Mach statistics.
//!
//! Everything goes through `libc` and two libproc functions (`libproc` is part
//! of libSystem, so no extra framework or crate is needed). No subprocesses,
//! no root privileges and no privacy prompts: the APIs used here are the
//! unprivileged ones `ps`, Activity Monitor and `top` also read.
//!
//! Sources and units:
//!
//! | Value | Interface | Unit |
//! | --- | --- | --- |
//! | process table | `proc_listallpids()` | PIDs |
//! | ppid, name, state, start time | `proc_pidinfo(PROC_PIDTBSDINFO)` | `proc_bsdinfo` |
//! | CPU time, RSS, threads | `proc_pidinfo(PROC_PIDTASKINFO)` | `pti_total_user/system` nanoseconds, `pti_resident_size` bytes |
//! | host CPU (per core + total) | `sysctl(KERN_CPTIME2[i])`, `KERN_CPTIME` | scheduler ticks |
//! | memory | `sysctlbyname("hw.memsize", "vm.page_*", "vm.swapusage")` | bytes |
//! | load | `getloadavg()` | as reported |
//! | hostname / kernel | `sysctlbyname("kern.hostname", "kern.osrelease")` | strings |
//!
//! Differences from Linux that the normalized layer hides:
//!
//! * CPU time arrives in nanoseconds, so `ticks_per_sec` is 1_000_000_000
//!   (Linux uses `sysconf(_SC_CLK_TCK)`, normally 100). Only counter
//!   differences are ever used, so the unit only affects the scale.
//! * "Resident memory" is `pti_resident_size` (resident pages of the task),
//!   the same notion as Linux `rss` pages × page size: an estimate that
//!   counts shared pages per process.
//! * macOS has no `MemAvailable`; it is approximated from free + inactive +
//!   speculative pages times the page size.
//! * `pbi_name` is truncated by the kernel to 32 bytes; `pbi_status` is a
//!   number mapped to the same letters Linux uses (`R`, `S`, `T`, `Z`, `I`).
//! * Processes whose task info cannot be read (for example another user's
//!   process on newer macOS) are skipped, exactly as unreadable `/proc` entries
//!   are on Linux: no zero values are fabricated.

use std::ffi::CString;
use std::mem::size_of;

use crate::collector::platform::{CpuTimes, HostFacts, HostSample, MemInfo, ProcInfo};

/// `PROC_PIDTASKINFO` flavour of `proc_pidinfo` (`sys/proc_info.h`).
const PROC_PIDTASKINFO: i32 = 4;
/// `PROC_PIDTBSDINFO` flavour of `proc_pidinfo`.
const PROC_PIDTBSDINFO: i32 = 3;
/// `MAXCOMLEN` from `<sys/param.h>`.
const MAXCOMLEN: usize = 16;
/// `CPUSTATES`: user, nice, system, interrupt, idle.
const CPU_STATES: usize = 5;
const CTL_KERN: i32 = 1;
/// `KERN_CPTIME`: aggregate CPU counters.
const KERN_CPTIME: i32 = 40;
/// `KERN_CPTIME2`: per-CPU counters, followed by the CPU index in the mib.
const KERN_CPTIME2: i32 = 71;

/// `struct proc_taskinfo` from `<sys/proc_info.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct ProcTaskInfo {
    pti_virtual_size: u64,
    pti_resident_size: u64,
    pti_total_user: u64,
    pti_total_system: u64,
    pti_threads_user: u64,
    pti_threads_system: u64,
    pti_policy: i32,
    pti_faults: i32,
    pti_pageins: i32,
    pti_cow_faults: i32,
    pti_messages_sent: i32,
    pti_messages_received: i32,
    pti_syscalls_mach: i32,
    pti_syscalls_unix: i32,
    pti_csw: i32,
    pti_threadnum: i32,
    pti_numrunning: i32,
    pti_priority: i32,
}

/// `struct proc_bsdinfo` from `<sys/proc_info.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ProcBsdInfo {
    pbi_flags: u32,
    pbi_status: u32,
    pbi_xstatus: u32,
    pbi_pid: u32,
    pbi_ppid: u32,
    pbi_uid: u32,
    pbi_gid: u32,
    pbi_ruid: u32,
    pbi_rgid: u32,
    pbi_svuid: u32,
    pbi_svgid: u32,
    rfu_1: u32,
    pbi_comm: [u8; MAXCOMLEN],
    pbi_name: [u8; 2 * MAXCOMLEN],
    pbi_nfiles: u32,
    pbi_pgid: u32,
    pbi_pjobc: u32,
    e_tdev: u32,
    e_tpgid: u32,
    pbi_nice: i32,
    pbi_start_tvsec: u64,
    pbi_start_tvusec: u64,
}

impl Default for ProcBsdInfo {
    fn default() -> Self {
        // SAFETY: every field is a plain integer or byte array.
        unsafe { std::mem::zeroed() }
    }
}

/// `struct xsw_usage` from `<sys/sysctl.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct XswUsage {
    xsu_total: u64,
    xsu_avail: u64,
    xsu_used: u64,
    xsu_pagesize: u32,
    xsu_encrypted: i32,
}

// Layout guards: these fail the build for the macOS target if a struct ever
// drifts from the system headers.
const _: () = {
    assert!(size_of::<ProcTaskInfo>() == 96);
    assert!(std::mem::offset_of!(ProcTaskInfo, pti_resident_size) == 8);
    assert!(std::mem::offset_of!(ProcTaskInfo, pti_total_user) == 16);
    assert!(std::mem::offset_of!(ProcTaskInfo, pti_total_system) == 24);
    assert!(std::mem::offset_of!(ProcTaskInfo, pti_threadnum) == 84);
    assert!(size_of::<ProcBsdInfo>() == 136);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_status) == 4);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_pid) == 12);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_ppid) == 16);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_comm) == 48);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_name) == 64);
    assert!(std::mem::offset_of!(ProcBsdInfo, pbi_start_tvsec) == 120);
    assert!(size_of::<XswUsage>() == 32);
};

extern "C" {
    fn proc_listallpids(buffer: *mut u8, buffersize: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, buffersize: i32) -> i32;
}

/// `pbi_status` → the single-letter state Linux reports.
fn bsd_status(status: u32) -> char {
    match status {
        1 => 'I', // SIDL
        2 => 'R', // SRUN
        3 => 'S', // SSLEEP
        4 => 'T', // SSTOP
        5 => 'Z', // SZOMB
        _ => '?',
    }
}

/// NUL-terminated fixed-size C string → `String` (truncated at the first NUL).
fn fixed_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// PID reuse discriminator: start time as one integer in microseconds.
fn start_key(tv_sec: u64, tv_usec: u64) -> u64 {
    tv_sec
        .wrapping_mul(1_000_000)
        .wrapping_add(tv_usec % 1_000_000)
}

/// Read one process. Returns `None` when the kernel reports nothing (the
/// process exited, or its task info is not readable by this user).
fn read_process(pid: u32) -> Option<ProcInfo> {
    let mut bsd = ProcBsdInfo::default();
    // SAFETY: proc_pidinfo writes at most `buffersize` bytes into `bsd`.
    let got = unsafe {
        proc_pidinfo(
            pid as i32,
            PROC_PIDTBSDINFO,
            0,
            &mut bsd as *mut ProcBsdInfo as *mut u8,
            size_of::<ProcBsdInfo>() as i32,
        )
    };
    if got != size_of::<ProcBsdInfo>() as i32 {
        return None;
    }
    let mut ti = ProcTaskInfo::default();
    // SAFETY: proc_pidinfo writes at most `buffersize` bytes into `ti`.
    let got = unsafe {
        proc_pidinfo(
            pid as i32,
            PROC_PIDTASKINFO,
            0,
            &mut ti as *mut ProcTaskInfo as *mut u8,
            size_of::<ProcTaskInfo>() as i32,
        )
    };
    if got != size_of::<ProcTaskInfo>() as i32 {
        // CPU time and RSS are unavailable for this process; skip it rather
        // than reporting zeros.
        return None;
    }
    let name = {
        let long = fixed_string(&bsd.pbi_name);
        if long.is_empty() {
            fixed_string(&bsd.pbi_comm)
        } else {
            long
        }
    };
    Some(ProcInfo {
        pid,
        ppid: bsd.pbi_ppid,
        name,
        state: bsd_status(bsd.pbi_status),
        start_key: start_key(bsd.pbi_start_tvsec, bsd.pbi_start_tvusec),
        cpu_ticks: ti.pti_total_user.saturating_add(ti.pti_total_system),
        rss_bytes: ti.pti_resident_size,
        threads: ti.pti_threadnum.max(0) as u32,
    })
}

/// Every PID the kernel lists for this user.
fn list_pids() -> Vec<u32> {
    // SAFETY: a null buffer with size 0 asks libproc for the current count.
    let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut capacity = count as usize + 64;
    let mut buf: Vec<i32> = vec![0; capacity];
    // SAFETY: `buf` holds `capacity` i32 values; the size is passed in bytes.
    let mut got = unsafe { proc_listallpids(buf.as_mut_ptr() as *mut u8, (capacity * 4) as i32) };
    if got as usize > capacity {
        // The process table grew between the two calls: retry once, larger.
        capacity = got as usize + 64;
        buf = vec![0; capacity];
        // SAFETY: as above.
        got = unsafe { proc_listallpids(buf.as_mut_ptr() as *mut u8, (capacity * 4) as i32) };
    }
    if got <= 0 {
        return Vec::new();
    }
    buf.truncate(got as usize);
    buf.into_iter()
        .filter(|pid| *pid > 0)
        .map(|pid| pid as u32)
        .collect()
}

/// One shared snapshot of the process table.
pub fn scan_processes() -> Vec<ProcInfo> {
    let mut processes: Vec<ProcInfo> = list_pids().into_iter().filter_map(read_process).collect();
    processes.sort_by_key(|p| p.pid);
    processes
}

/// `sysctl` with a numeric mib; returns the raw counters.
fn sysctl_ticks(mib: &[i32]) -> Option<Vec<libc::c_long>> {
    let mut values = [0 as libc::c_long; CPU_STATES];
    let mut size = size_of::<[libc::c_long; CPU_STATES]>();
    // SAFETY: sysctl writes at most `size` bytes into `values`.
    let rc = unsafe {
        libc::sysctl(
            mib.as_ptr() as *mut i32,
            mib.len() as u32,
            values.as_mut_ptr() as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size != size_of::<[libc::c_long; CPU_STATES]>() {
        return None;
    }
    Some(values.to_vec())
}

/// Logical CPU count (`sysconf(_SC_NPROCESSORS_ONLN)`).
pub fn cpu_count() -> usize {
    // SAFETY: sysconf is a pure libc query.
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if n > 0 {
        n as usize
    } else {
        1
    }
}

/// Host CPU counters: per-core from `KERN_CPTIME2`, aggregate from `KERN_CPTIME`.
pub fn cpu_times() -> Option<CpuTimes> {
    let ncpu = cpu_count();
    let mut per_core = Vec::with_capacity(ncpu);
    for index in 0..ncpu {
        let mib = [CTL_KERN, KERN_CPTIME2, index as i32];
        let ticks = sysctl_ticks(&mib)?;
        let total: i64 = ticks.iter().sum();
        let idle: i64 = ticks[4];
        per_core.push((total.max(0) as u64, idle.max(0) as u64));
    }
    let aggregate = sysctl_ticks(&[CTL_KERN, KERN_CPTIME])?;
    let total: i64 = aggregate.iter().sum();
    let idle: i64 = aggregate[4];
    Some(CpuTimes {
        total: total.max(0) as u64,
        idle: idle.max(0) as u64,
        per_core,
    })
}

/// Decode an integer sysctl value from the bytes `sysctlbyname` copied and the
/// size it reported: 8-byte quads (`hw.memsize`) and 4-byte (unsigned) ints
/// (`hw.pagesize`, `vm.page_free_count`, `vm.page_inactive_count`,
/// `vm.page_speculative_count`) both occur, so accepting only 8 bytes would
/// silently drop the page counters and the page size.
fn decode_sysctl_uint(buf: &[u8; 8], size: usize) -> Option<u64> {
    match size {
        8 => Some(u64::from_ne_bytes(*buf)),
        4 => Some(u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64),
        _ => None,
    }
}

/// `sysctlbyname` for an integer value (`hw.memsize`, `hw.pagesize`,
/// `vm.page_*`), 4 or 8 bytes wide.
fn sysctl_u64(name: &str) -> Option<u64> {
    let cname = CString::new(name).ok()?;
    let mut buf = [0u8; size_of::<u64>()];
    let mut size = buf.len();
    // SAFETY: sysctlbyname writes at most `size` bytes into `buf`.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    decode_sysctl_uint(&buf, size)
}

/// `sysctlbyname` for a string value (`kern.hostname`, `kern.osrelease`).
fn sysctl_string(name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let mut size: usize = 0;
    // SAFETY: a null buffer asks for the size first.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size == 0 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `buf` has `size` bytes and sysctl writes at most that many.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    buf.truncate(size.min(buf.len()));
    let text = String::from_utf8_lossy(&buf);
    Some(text.trim_end_matches('\0').trim().to_string())
}

/// Swap usage from `sysctlbyname("vm.swapusage")`.
fn swap_usage() -> XswUsage {
    let mut usage = XswUsage::default();
    let Ok(cname) = CString::new("vm.swapusage") else {
        return usage;
    };
    let mut size = size_of::<XswUsage>();
    // SAFETY: sysctlbyname writes at most `size` bytes into `usage`.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            &mut usage as *mut XswUsage as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && size == size_of::<XswUsage>() {
        usage
    } else {
        XswUsage::default()
    }
}

/// Host memory in KiB. See the module documentation for the "available"
/// approximation (macOS has no `MemAvailable`).
pub fn memory() -> MemInfo {
    let page = sysctl_u64("hw.pagesize").unwrap_or(4096);
    let total_bytes = sysctl_u64("hw.memsize").unwrap_or(0);
    let free = sysctl_u64("vm.page_free_count").unwrap_or(0);
    let inactive = sysctl_u64("vm.page_inactive_count").unwrap_or(0);
    let speculative = sysctl_u64("vm.page_speculative_count").unwrap_or(0);
    let available_bytes = free
        .saturating_add(inactive)
        .saturating_add(speculative)
        .saturating_mul(page)
        .min(total_bytes);
    let swap = swap_usage();
    MemInfo {
        total_kb: total_bytes / 1024,
        available_kb: available_bytes / 1024,
        swap_total_kb: swap.xsu_total / 1024,
        swap_free_kb: swap.xsu_avail / 1024,
    }
}

/// One, five and fifteen minute load averages.
pub fn load_average() -> (f32, f32, f32) {
    let mut values = [0.0f64; 3];
    // SAFETY: getloadavg writes at most 3 doubles into `values`.
    let n = unsafe { libc::getloadavg(values.as_mut_ptr(), 3) };
    if n == 3 {
        (values[0] as f32, values[1] as f32, values[2] as f32)
    } else {
        (0.0, 0.0, 0.0)
    }
}

/// Extract `<string>` following `<key>KEY</key>` from a plist document.
///
/// Only the two flat keys of `SystemVersion.plist` are needed, so a full XML
/// parser is not worth a dependency.
fn plist_string(text: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let after_key = text.split(&marker).nth(1)?;
    let start = after_key.find("<string>")? + "<string>".len();
    let rest = &after_key[start..];
    let end = rest.find("</string>")?;
    Some(rest[..end].trim().to_string())
}

/// Distribution name and version, e.g. "macOS 14.5".
fn os_name() -> String {
    let text = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
        .unwrap_or_default();
    let name = plist_string(&text, "ProductName").unwrap_or_else(|| "macOS".to_string());
    match plist_string(&text, "ProductVersion") {
        Some(version) if !version.is_empty() => format!("{name} {version}"),
        _ => name,
    }
}

/// Static facts about the local host.
pub fn facts() -> HostFacts {
    HostFacts {
        hostname: sysctl_string("kern.hostname").unwrap_or_default(),
        kernel: sysctl_string("kern.osrelease").unwrap_or_default(),
        os: os_name(),
    }
}

/// One normalized sample of the macOS host.
pub fn sample() -> HostSample {
    HostSample {
        processes: scan_processes(),
        cpu: cpu_times(),
        mem: memory(),
        load: load_average(),
        // `pti_total_user` / `pti_total_system` are nanoseconds.
        ticks_per_sec: 1_000_000_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::platform::{compute_cpu_pct, make_baselines};

    #[test]
    fn status_codes_map_to_linux_letters() {
        assert_eq!(bsd_status(2), 'R');
        assert_eq!(bsd_status(3), 'S');
        assert_eq!(bsd_status(4), 'T');
        assert_eq!(bsd_status(5), 'Z');
        assert_eq!(bsd_status(99), '?');
    }

    #[test]
    fn fixed_strings_stop_at_the_first_nul() {
        assert_eq!(fixed_string(b"python3\0garbage"), "python3");
        assert_eq!(fixed_string(b"\0"), "");
        assert_eq!(fixed_string(b"no-nul"), "no-nul");
    }

    #[test]
    fn start_key_encodes_seconds_and_microseconds() {
        assert_eq!(start_key(1_700_000_000, 250), 1_700_000_000_000_250);
        // Microseconds never bleed into the seconds component.
        assert_eq!(start_key(10, 2_500_000), 10_000_000);
    }

    #[test]
    fn plist_values_are_extracted() {
        let plist = "<plist><dict>\n<key>ProductName</key>\n<string>macOS</string>\n<key>ProductVersion</key>\n<string>14.5</string>\n</dict></plist>";
        assert_eq!(plist_string(plist, "ProductName").as_deref(), Some("macOS"));
        assert_eq!(
            plist_string(plist, "ProductVersion").as_deref(),
            Some("14.5")
        );
        assert_eq!(plist_string(plist, "Missing"), None);
    }

    #[test]
    fn nanosecond_counters_give_percent_of_one_core() {
        let base = ProcInfo {
            pid: 7,
            ppid: 1,
            name: "worker".into(),
            state: 'R',
            start_key: 1,
            cpu_ticks: 1_000_000_000,
            rss_bytes: 1024,
            threads: 2,
        };
        let mut cur = base.clone();
        cur.cpu_ticks += 500_000_000; // 0.5 s CPU in 1 s wall
        let prev = make_baselines(std::slice::from_ref(&base));
        let map = compute_cpu_pct(std::slice::from_ref(&cur), &prev, 1.0, 1_000_000_000);
        assert_eq!(map.get(&7).copied(), Some(50.0));
    }

    #[test]
    fn own_process_is_visible_with_metrics() {
        let procs = scan_processes();
        let me = std::process::id();
        let found = procs.iter().find(|p| p.pid == me).expect("own process");
        assert!(found.rss_bytes > 0);
        assert!(found.threads >= 1);
        assert!(found.start_key > 0);
    }

    #[test]
    fn integer_sysctls_decode_as_4_or_8_bytes() {
        let quad = 6_442_450_944u64.to_ne_bytes();
        assert_eq!(decode_sysctl_uint(&quad, 8), Some(6_442_450_944));
        let mut buf = [0u8; 8];
        buf[..4].copy_from_slice(&16384u32.to_ne_bytes());
        assert_eq!(decode_sysctl_uint(&buf, 4), Some(16384));
        assert_eq!(decode_sysctl_uint(&buf, 0), None);
        assert_eq!(decode_sysctl_uint(&buf, 2), None);
    }

    #[test]
    fn host_cpu_and_memory_are_readable() {
        let cpu = cpu_times().expect("KERN_CPTIME readable");
        assert!(cpu.total > 0);
        assert!(cpu.idle <= cpu.total);
        assert_eq!(cpu.per_core.len(), cpu_count());
        let mem = memory();
        assert!(mem.total_kb > 0);
        assert!(mem.available_kb <= mem.total_kb);
        assert!(cpu_count() >= 1);
    }
}
