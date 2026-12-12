//! Process CPU time and memory (Windows: GetProcessTimes, K32GetProcessMemoryInfo).

use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub at: Instant,
    /// User plus kernel CPU time of the whole process, in seconds.
    pub cpu_seconds: f64,
}

pub fn sample() -> Sample {
    Sample { at: Instant::now(), cpu_seconds: cpu_seconds() }
}

/// CPU use between two samples, in percent of one logical core.
pub fn percent_of_core(from: Sample, to: Sample) -> f64 {
    let wall = to.at.duration_since(from.at).as_secs_f64();
    if wall <= 0.0 {
        0.0
    } else {
        100.0 * (to.cpu_seconds - from.cpu_seconds) / wall
    }
}

pub fn logical_cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Default)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetCurrentProcess() -> isize;
        pub fn GetProcessTimes(
            process: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
}

#[cfg(windows)]
pub fn cpu_seconds() -> f64 {
    use sys::*;
    let (mut c, mut e, mut k, mut u) =
        (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    // SAFETY: plain Win32 call with valid out pointers for the current process pseudo-handle.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    if ok == 0 {
        return 0.0;
    }
    let ticks = |t: &FileTime| ((t.high as u64) << 32 | t.low as u64) as f64;
    (ticks(&k) + ticks(&u)) / 10_000_000.0
}

/// Peak working set in bytes.
#[cfg(windows)]
pub fn peak_working_set() -> u64 {
    use sys::*;
    let mut counters =
        ProcessMemoryCounters { cb: std::mem::size_of::<ProcessMemoryCounters>() as u32, ..Default::default() };
    // SAFETY: the structure is sized correctly and lives for the duration of the call.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        0
    } else {
        counters.peak_working_set_size as u64
    }
}

#[cfg(not(windows))]
pub fn cpu_seconds() -> f64 {
    0.0
}

#[cfg(not(windows))]
pub fn peak_working_set() -> u64 {
    0
}
