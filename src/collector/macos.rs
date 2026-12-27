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
//! | host CPU (per core + total) | `host_processor_info(PROCESSOR_CPU_LOAD_INFO)`, `host_statistics(HOST_CPU_LOAD_INFO)` | scheduler ticks (`natural_t`) |
//! | memory | `sysctlbyname("hw.memsize", "vm.page_*", "vm.swapusage")` | bytes |
//! | load | `getloadavg()` | as reported |
//! | hostname / kernel | `sysctlbyname("kern.hostname", "kern.osrelease")` | strings |
//!
//! Differences from Linux that the normalized layer hides:
//!
//! * CPU time arrives in nanoseconds, so `ticks_per_sec` is 1_000_000_000
//!   (Linux uses `sysconf(_SC_CLK_TCK)`, normally 100). Only counter
//!   differences are ever used, so the unit only affects the scale.
//! * Host CPU counters come from Mach, not from `sysctl(KERN_CPTIME)`: on
//!   Apple Silicon the `kern.cp_time` sysctl does not return the
//!   `CPUSTATES`-worth of `long`s the BSD layout implies, so the read failed
//!   there. `host_statistics(HOST_CPU_LOAD_INFO)` and
//!   `host_processor_info(PROCESSOR_CPU_LOAD_INFO)` are the interfaces `top`
//!   and psutil use on both architectures. The kernel computes those counters
//!   on demand from the scheduler's periodic processor-usage recount
//!   (`processor_cpu_load_info`), in 10 ms ticks, as 32-bit `natural_t`
//!   values, so they advance roughly once a second rather than at every tick;
//!   a sampling interval that does not cross a recount shows a zero delta,
//!   which the engine reports as unknown rather than 0 %. Only deltas are
//!   used, so the tick unit does not matter. The width does: `CpuAccumulator`
//!   takes per-state deltas with `wrapping_sub` (a rollover is a small
//!   positive step, not a negative jump) and sums them into monotonic 64-bit
//!   counters.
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
use std::sync::Mutex;

use crate::collector::platform::{CpuTimes, HostFacts, HostSample, MemInfo, ProcInfo};

/// `PROC_PIDTASKINFO` flavour of `proc_pidinfo` (`sys/proc_info.h`).
const PROC_PIDTASKINFO: i32 = 4;
/// `PROC_PIDTBSDINFO` flavour of `proc_pidinfo`.
const PROC_PIDTBSDINFO: i32 = 3;
/// `MAXCOMLEN` from `<sys/param.h>`.
const MAXCOMLEN: usize = 16;
/// `HOST_CPU_LOAD_INFO` flavor of `host_statistics` (`<mach/host_info.h>`).
const HOST_CPU_LOAD_INFO: libc::host_flavor_t = libc::HOST_CPU_LOAD_INFO;
/// `PROCESSOR_CPU_LOAD_INFO` flavor of `host_processor_info`
/// (`<mach/host_info.h>`).
const PROCESSOR_CPU_LOAD_INFO: libc::processor_flavor_t = libc::PROCESSOR_CPU_LOAD_INFO;
/// Index of each counter in a Mach CPU load record (`<mach/machine.h>`):
/// user, system, idle, nice. This is *not* the BSD `CP_USER/CP_NICE/CP_SYS/
/// CP_INTR/CP_IDLE` order `KERN_CPTIME` used; `CPU_STATE_*` is verified against
/// libc below, so a swap would fail to build.
const CPU_STATE_USER: usize = 0;
const CPU_STATE_SYSTEM: usize = 1;
const CPU_STATE_IDLE: usize = 2;
const CPU_STATE_NICE: usize = 3;
/// `CPU_STATE_MAX` from `<mach/machine.h>`.
const CPU_STATE_MAX: usize = 4;
/// Sanity bound for the processor count `host_processor_info` reports; a
/// larger value means a corrupt reply, not a real machine.
const MAX_REPORTED_CPUS: usize = 4096;

/// Raw CPU counters of one logical CPU (or the aggregate row): user, system,
/// idle and nice ticks in the kernel's scheduler ticks.
type CpuTicks = [u32; CPU_STATE_MAX];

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
    // Mach host statistics: `host_cpu_load_info` is `CPU_STATE_MAX` counters,
    // and the `CPU_STATE_*` values this module indexes with match the header.
    assert!(size_of::<libc::host_cpu_load_info>() == CPU_STATE_MAX * size_of::<libc::natural_t>());
    assert!(libc::HOST_CPU_LOAD_INFO_COUNT as usize == CPU_STATE_MAX);
    assert!(libc::CPU_STATE_USER as usize == CPU_STATE_USER);
    assert!(libc::CPU_STATE_SYSTEM as usize == CPU_STATE_SYSTEM);
    assert!(libc::CPU_STATE_IDLE as usize == CPU_STATE_IDLE);
    assert!(libc::CPU_STATE_NICE as usize == CPU_STATE_NICE);
    assert!(libc::CPU_STATE_MAX as usize == CPU_STATE_MAX);
};

extern "C" {
    fn proc_listallpids(buffer: *mut u8, buffersize: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, buffersize: i32) -> i32;
    /// `mach_port_deallocate(ipc_space_t task, mach_port_name_t name)`
    /// (`<mach/mach_port.h>`): two `mach_port_t`/`natural_t` (32-bit) inputs,
    /// `kern_return_t` (32-bit) result. libc declares the other Mach calls
    /// used here but not this one, so it is declared by hand with the exact
    /// C types.
    fn mach_port_deallocate(
        task: libc::mach_port_t,
        name: libc::mach_port_t,
    ) -> libc::kern_return_t;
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

/// `(total, idle)` of one raw counter snapshot.
///
/// `total` sums every state (user + system + idle + nice) and `idle` is the
/// idle part of it, so `idle <= total` holds for any number of summed deltas.
fn ticks_to_total_idle(ticks: &CpuTicks) -> (u64, u64) {
    let total: u64 = ticks.iter().map(|&t| u64::from(t)).sum();
    (total, u64::from(ticks[CPU_STATE_IDLE]))
}

/// Delta of one raw snapshot against the previous one, per state.
///
/// The kernel keeps 64-bit counters, but the Mach records carry them as
/// `natural_t` (32-bit) truncations, so after a wrap a small value follows a
/// large one. `wrapping_sub` per state recovers the true delta as long as
/// fewer than 2^32 ticks of that state elapsed between two samples, which is
/// hours to years at any real tick rate.
fn tick_delta(prev: &CpuTicks, cur: &CpuTicks) -> (u64, u64) {
    let total: u64 = prev
        .iter()
        .zip(cur.iter())
        .map(|(&p, &c)| u64::from(c.wrapping_sub(p)))
        .sum();
    let idle = u64::from(cur[CPU_STATE_IDLE].wrapping_sub(prev[CPU_STATE_IDLE]));
    (total, idle)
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

/// Turns the 32-bit Mach snapshots into monotonic 64-bit counters.
///
/// The engine differences consecutive `CpuTimes` with `saturating_sub`, so raw
/// 32-bit counters that wrap would read as "no progress" (0 % or unknown) for
/// one cycle. Keeping the last raw snapshot and adding `tick_delta` to its own
/// sums keeps the counters monotonic for the lifetime of the process. A
/// changed processor count restarts the per-CPU baselines instead of mixing up
/// snapshots that do not line up.
#[derive(Default)]
struct CpuAccumulator {
    prev_per_core: Vec<CpuTicks>,
    per_core: Vec<(u64, u64)>,
    prev_aggregate: Option<CpuTicks>,
    aggregate: (u64, u64),
}

impl CpuAccumulator {
    fn update(&mut self, raw_per_core: &[CpuTicks], raw_aggregate: &CpuTicks) -> CpuTimes {
        if self.prev_per_core.len() == raw_per_core.len() && !raw_per_core.is_empty() {
            for (slot, (prev, raw)) in self
                .per_core
                .iter_mut()
                .zip(self.prev_per_core.iter().zip(raw_per_core))
            {
                let (total, idle) = tick_delta(prev, raw);
                slot.0 = slot.0.saturating_add(total);
                slot.1 = slot.1.saturating_add(idle);
            }
        } else {
            // First sample, or the CPU topology changed: fresh baselines.
            self.per_core = raw_per_core.iter().map(ticks_to_total_idle).collect();
        }
        self.prev_per_core.clear();
        self.prev_per_core.extend_from_slice(raw_per_core);

        match self.prev_aggregate {
            Some(prev) => {
                let (total, idle) = tick_delta(&prev, raw_aggregate);
                self.aggregate.0 = self.aggregate.0.saturating_add(total);
                self.aggregate.1 = self.aggregate.1.saturating_add(idle);
            }
            None => self.aggregate = ticks_to_total_idle(raw_aggregate),
        }
        self.prev_aggregate = Some(*raw_aggregate);

        CpuTimes {
            total: self.aggregate.0,
            idle: self.aggregate.1,
            per_core: self.per_core.clone(),
        }
    }
}

/// Counters of the previous `cpu_times()` call. A `Mutex` because one process
/// can create more than one collector over its lifetime (tests, one-shot
/// commands); poisoning is irrelevant for plain counters.
static CPU_ACCUMULATOR: Mutex<Option<CpuAccumulator>> = Mutex::new(None);

fn accumulate(raw_per_core: &[CpuTicks], raw_aggregate: &CpuTicks) -> CpuTimes {
    let mut guard = match CPU_ACCUMULATOR.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard
        .get_or_insert_with(CpuAccumulator::default)
        .update(raw_per_core, raw_aggregate)
}

/// `mach_task_self()`: the task port of this process.
///
/// libc marks its Mach helpers as deprecated in favour of the `mach2` crate.
/// muxito deliberately avoids that extra dependency and takes the two calls it
/// needs (`mach_task_self`, `mach_host_self`) straight from libc.
#[allow(deprecated)]
fn task_self_port() -> libc::mach_port_t {
    // SAFETY: `mach_task_self()` simply reads the task's own port name.
    unsafe { libc::mach_task_self() }
}

/// `mach_host_self()`: a send right for this task's host port, or
/// `MACH_PORT_NULL`. The caller releases the right with `mach_port_deallocate`.
#[allow(deprecated)]
fn host_port() -> libc::host_t {
    // SAFETY: `mach_host_self()` is a Mach trap that returns a port name.
    unsafe { libc::mach_host_self() }
}

/// Aggregate counters: `host_statistics(host, HOST_CPU_LOAD_INFO)`.
fn read_aggregate_ticks(host: libc::host_t) -> Option<CpuTicks> {
    let mut info = libc::host_cpu_load_info {
        cpu_ticks: [0; CPU_STATE_MAX],
    };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `host_statistics` writes at most `count` `integer_t` words into
    // `info`, and `host_cpu_load_info` is exactly that many words wide.
    let rc = unsafe {
        libc::host_statistics(
            host,
            HOST_CPU_LOAD_INFO,
            &mut info as *mut libc::host_cpu_load_info as libc::host_info_t,
            &mut count,
        )
    };
    if rc != libc::KERN_SUCCESS || count != libc::HOST_CPU_LOAD_INFO_COUNT {
        return None;
    }
    let mut ticks = [0u32; CPU_STATE_MAX];
    ticks.copy_from_slice(&info.cpu_ticks);
    Some(ticks)
}

/// Per-CPU counters: `host_processor_info(host, PROCESSOR_CPU_LOAD_INFO)`.
///
/// The kernel allocates `info_count` `integer_t` words in this task's address
/// space; they are released with `vm_deallocate` on every path after a
/// successful call, including the ones that reject the reply.
fn read_per_core_ticks(host: libc::host_t) -> Option<Vec<CpuTicks>> {
    let mut cpu_count: libc::natural_t = 0;
    let mut info: libc::processor_info_array_t = std::ptr::null_mut();
    let mut info_count: libc::mach_msg_type_number_t = 0;
    // SAFETY: the three out-parameters are valid for writing; on success the
    // kernel has allocated `info_count` `integer_t` words at `info`.
    let rc = unsafe {
        libc::host_processor_info(
            host,
            PROCESSOR_CPU_LOAD_INFO,
            &mut cpu_count,
            &mut info,
            &mut info_count,
        )
    };
    if rc != libc::KERN_SUCCESS || info.is_null() {
        return None;
    }
    // Every processor contributes `CPU_STATE_MAX` `integer_t` counters.
    let shape_ok = cpu_count != 0
        && cpu_count as usize <= MAX_REPORTED_CPUS
        && (cpu_count as usize).checked_mul(CPU_STATE_MAX) == Some(info_count as usize);
    let result = if shape_ok {
        // SAFETY: `info_count` words were allocated at `info` by the kernel.
        let words = unsafe { std::slice::from_raw_parts(info, info_count as usize) };
        Some(
            words
                .chunks_exact(CPU_STATE_MAX)
                .map(|chunk| {
                    let mut ticks = [0u32; CPU_STATE_MAX];
                    for (slot, &word) in ticks.iter_mut().zip(chunk) {
                        // `natural_t` counters travel in `integer_t` words:
                        // keep the bit pattern, not the signed value.
                        *slot = word as u32;
                    }
                    ticks
                })
                .collect(),
        )
    } else {
        None
    };
    // SAFETY: releases the kernel-allocated array the call above returned.
    unsafe {
        libc::vm_deallocate(
            task_self_port(),
            info as libc::vm_address_t,
            (info_count as usize).saturating_mul(size_of::<libc::integer_t>()),
        );
    }
    result
}

/// Host CPU counters: per core from `host_processor_info`, aggregate from
/// `host_statistics`, both in the kernel's scheduler ticks.
pub fn cpu_times() -> Option<CpuTimes> {
    let host = host_port();
    if host == libc::MACH_PORT_NULL as libc::host_t {
        return None;
    }
    let per_core = read_per_core_ticks(host);
    let aggregate = read_aggregate_ticks(host);
    // SAFETY: releases the send right `host_port()` handed out, so continuous
    // sampling does not accumulate port references.
    unsafe {
        mach_port_deallocate(task_self_port(), host);
    }
    let per_core = per_core?;
    let aggregate = aggregate?;
    Some(accumulate(&per_core, &aggregate))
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
        // An out-of-range sub-second value is clamped by the modulo, so it can
        // never carry into the seconds part: 10 s plus 2_500_000 us is 10 s
        // and 500_000 us (10_500_000), not 12.5 s.
        assert_eq!(start_key(10, 2_500_000), 10_500_000);
        // The last microsecond of a second stays below the next second.
        assert!(start_key(10, 999_999) < start_key(11, 0));
    }

    #[test]
    fn start_keys_distinguish_processes_started_in_the_same_second() {
        // Two processes starting 1 us apart in the same second have distinct
        // keys: microsecond resolution is what PID-reuse detection relies on.
        let a = start_key(1_700_000_000, 250);
        let b = start_key(1_700_000_000, 251);
        let c = start_key(1_700_000_000, 999_999);
        let next = start_key(1_700_000_001, 0);
        assert_eq!(b - a, 1);
        assert!(a < b && b < c && c < next);
        assert_ne!(a, start_key(1_700_000_001, 250));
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
    fn raw_counters_convert_to_total_and_idle() {
        // Mach record order: user, system, idle, nice.
        let ticks = [10, 5, 100, 3];
        assert_eq!(ticks_to_total_idle(&ticks), (118, 100));
        assert_eq!(ticks_to_total_idle(&[0; CPU_STATE_MAX]), (0, 0));
    }

    #[test]
    fn tick_delta_counts_each_state_and_handles_rollover() {
        // 40 user + 10 system + 50 idle ticks since the previous sample.
        let prev = [1_000, 200, 5_000, 20];
        let cur = [1_040, 210, 5_050, 20];
        let (total, idle) = tick_delta(&prev, &cur);
        assert_eq!((total, idle), (100, 50));

        // No progress yields a zero delta; the engine reports "unknown" rather
        // than 0 % for that sample.
        assert_eq!(tick_delta(&cur, &cur), (0, 0));

        // A 32-bit counter that wraps still yields the true small delta.
        let user_wrap = tick_delta(&[u32::MAX - 31, 0, 0, 0], &[0, 0, 0, 0]);
        assert_eq!(user_wrap, (32, 0));
        let idle_wrap = tick_delta(&[0, 0, u32::MAX - 9, 0], &[0, 0, 5, 0]);
        assert_eq!(idle_wrap, (15, 15));
        // Nice time is part of the total but never of the idle part.
        let nice = tick_delta(&[0, 0, 0, 7], &[0, 0, 0, 10]);
        assert_eq!(nice, (3, 0));
    }

    #[test]
    fn accumulator_keeps_counters_monotonic() {
        let mut acc = CpuAccumulator::default();

        // First sample: raw values become the baseline.
        let first = acc.update(&[[100, 10, 890, 0]], &[100, 10, 890, 0]);
        assert_eq!((first.total, first.idle), (1_000, 890));
        assert_eq!(first.per_core, vec![(1_000, 890)]);

        // Normal progress: deltas are added, so the totals never go back.
        let second = acc.update(&[[150, 15, 935, 0]], &[150, 15, 935, 0]);
        assert_eq!((second.total, second.idle), (1_100, 935));
        assert_eq!(second.per_core, vec![(1_100, 935)]);

        // A topology change (different processor count) restarts the per-CPU
        // baselines instead of mixing up snapshots that do not line up; the
        // aggregate row continues from its own last value (+10 user, +5
        // system, +55 idle ticks).
        let third = acc.update(&[[0, 0, 10, 0], [0, 0, 20, 0]], &[160, 20, 990, 0]);
        assert_eq!(third.per_core, vec![(10, 10), (20, 20)]);
        assert_eq!((third.total, third.idle), (1_170, 990));
    }

    #[test]
    fn accumulator_survives_a_32_bit_rollover() {
        let mut acc = CpuAccumulator::default();
        // Both the aggregate and the core counter start just below the 2^32
        // wrap: user 4294967286, idle 4294967291 / 4294967291.
        let first = acc.update(
            &[[u32::MAX - 9, 0, 0, 0]],
            &[u32::MAX - 9, 0, u32::MAX - 4, 0],
        );
        // The next sample sees the wrapped, small values: +15 user ticks on
        // the core, +15 user and +9 idle ticks in the aggregate.
        let second = acc.update(&[[5, 0, 0, 0]], &[5, 0, 4, 0]);
        assert_eq!(second.total - first.total, 24);
        assert_eq!(second.idle - first.idle, 9);
        assert_eq!(second.per_core[0].0 - first.per_core[0].0, 15);
        assert!(
            second.total > first.total && second.idle > first.idle,
            "counters must not jump backwards across a rollover"
        );
    }

    #[test]
    fn host_cpu_and_memory_are_readable() {
        let cpu = cpu_times().expect("Mach host CPU statistics readable");
        assert!(cpu.total > 0);
        assert!(cpu.idle <= cpu.total);
        assert_eq!(cpu.per_core.len(), cpu_count());
        assert!(cpu.per_core.iter().all(|&(total, idle)| idle <= total));
        let mem = memory();
        assert!(mem.total_kb > 0);
        assert!(mem.available_kb <= mem.total_kb);
        assert!(cpu_count() >= 1);
    }

    #[test]
    fn repeated_samples_never_go_backwards() {
        // The kernel refreshes the host CPU counters at a host-dependent
        // cadence; on virtualised macOS they can advance only about once per
        // second, so a single short window is not guaranteed to show progress.
        // Poll for it (up to 4.5 s) and check monotonicity on every sample.
        let first = cpu_times().expect("first sample");
        let baseline_total = first.total;
        let mut previous = first;
        let mut advanced = false;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let current = cpu_times().expect("later sample");
            assert!(
                current.total >= previous.total,
                "host CPU total went backwards: {} -> {}",
                previous.total,
                current.total
            );
            assert!(
                current.idle >= previous.idle,
                "host CPU idle went backwards: {} -> {}",
                previous.idle,
                current.idle
            );
            assert_eq!(
                current.per_core.len(),
                previous.per_core.len(),
                "processor count changed while sampling"
            );
            for (before, after) in previous.per_core.iter().zip(&current.per_core) {
                assert!(
                    after.0 >= before.0 && after.1 >= before.1,
                    "per-core counters went backwards: {before:?} -> {after:?}"
                );
                assert!(after.1 <= after.0);
            }
            let progressed = current.total > baseline_total;
            previous = current;
            if progressed {
                advanced = true;
                break;
            }
        }
        assert!(
            advanced,
            "host CPU counters did not advance in 4.5 s (total stayed at {baseline_total})"
        );
    }
}
