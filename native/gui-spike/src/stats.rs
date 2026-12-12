//! Frame timing, process CPU/memory sampling and the JSON bench report.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// Summary of a series of samples in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl Summary {
    pub fn of(samples: &[f32]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut v: Vec<f64> = samples.iter().map(|&x| f64::from(x)).collect();
        v.sort_by(f64::total_cmp);
        let pct = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        Self {
            n: v.len(),
            mean: v.iter().sum::<f64>() / v.len() as f64,
            p50: pct(0.50),
            p95: pct(0.95),
            p99: pct(0.99),
            max: *v.last().unwrap(),
        }
    }

    fn json(&self) -> String {
        format!(
            "{{\"n\": {}, \"mean\": {:.3}, \"p50\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}}}",
            self.n, self.mean, self.p50, self.p95, self.p99, self.max
        )
    }
}

/// Rolling statistics for the on-screen overlay plus full series during a bench window.
#[derive(Default)]
pub struct FrameStats {
    last_frame: Option<Instant>,
    recent: VecDeque<(Instant, f32, f32)>,
    pub recording: bool,
    pub interval_ms: Vec<f32>,
    pub frame_cpu_ms: Vec<f32>,
    pub ui_ms: Vec<f32>,
    pub upload_ms: Vec<f32>,
    pub uploaded_frames: u64,
    pub uploaded_bytes: u64,
}

impl FrameStats {
    /// Call at the start of every UI pass. `cpu_usage` is eframe's time of the previous frame
    /// (UI + tessellation + texture upload + render encoding/submit, excluding the vsync wait).
    pub fn begin(&mut self, cpu_usage: Option<f32>) {
        let now = Instant::now();
        let interval = self.last_frame.map(|t| (now - t).as_secs_f32() * 1000.0);
        self.last_frame = Some(now);
        let cpu = cpu_usage.map_or(0.0, |s| s * 1000.0);
        if let Some(interval) = interval {
            self.recent.push_back((now, interval, cpu));
            if self.recording {
                self.interval_ms.push(interval);
                if cpu_usage.is_some() {
                    self.frame_cpu_ms.push(cpu);
                }
            }
        }
        while self.recent.front().is_some_and(|(t, _, _)| now - *t > Duration::from_secs(2)) {
            self.recent.pop_front();
        }
    }

    pub fn record_work(&mut self, ui_ms: f32, upload_ms: f32, frames: u64, bytes: u64) {
        if self.recording {
            self.ui_ms.push(ui_ms);
            self.upload_ms.push(upload_ms);
            self.uploaded_frames += frames;
            self.uploaded_bytes += bytes;
        }
    }

    /// (fps, mean frame CPU ms, p95 frame CPU ms) over the last two seconds.
    pub fn overlay(&self) -> (f32, f32, f32) {
        if self.recent.len() < 2 {
            return (0.0, 0.0, 0.0);
        }
        let span = (self.recent.back().unwrap().0 - self.recent.front().unwrap().0).as_secs_f32();
        let fps = (self.recent.len() - 1) as f32 / span.max(1e-3);
        let cpu: Vec<f32> = self.recent.iter().map(|r| r.2).collect();
        let s = Summary::of(&cpu);
        (fps, s.mean as f32, s.p95 as f32)
    }
}

/// CPU time (user + kernel) and memory of the current process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessSample {
    pub cpu_time: Duration,
    pub working_set: u64,
    pub private_bytes: u64,
    pub peak_working_set: u64,
}

#[cfg(windows)]
pub fn process_sample() -> ProcessSample {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    // SAFETY: plain Win32 calls on the current process with valid out pointers.
    unsafe {
        let process = GetCurrentProcess();
        GetProcessTimes(process, &mut c, &mut e, &mut k, &mut u);
        let mut mem: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(
            process,
            (&raw mut mem).cast::<PROCESS_MEMORY_COUNTERS>(),
            mem.cb,
        );
        ProcessSample {
            cpu_time: Duration::from_nanos((ft(k) + ft(u)) * 100),
            working_set: mem.WorkingSetSize as u64,
            private_bytes: mem.PrivateUsage as u64,
            peak_working_set: mem.PeakWorkingSetSize as u64,
        }
    }
}

#[cfg(not(windows))]
pub fn process_sample() -> ProcessSample {
    ProcessSample::default()
}

/// (idle, busy) CPU time of the whole machine, summed over all logical CPUs.
#[cfg(windows)]
pub fn system_times() -> (Duration, Duration) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut idle, mut kernel, mut user) = (zero, zero, zero);
    // SAFETY: valid out pointers. Kernel time includes idle time.
    unsafe {
        GetSystemTimes(&mut idle, &mut kernel, &mut user);
    }
    let (idle, total) = (ft(idle), ft(kernel) + ft(user));
    (Duration::from_nanos(idle * 100), Duration::from_nanos(total.saturating_sub(idle) * 100))
}

#[cfg(not(windows))]
pub fn system_times() -> (Duration, Duration) {
    (Duration::ZERO, Duration::ZERO)
}

/// Everything the bench report contains besides the frame series.
#[derive(Clone, Debug, Default)]
pub struct ReportMeta {
    pub label: String,
    pub path: String,
    pub naive_upload: bool,
    pub gpu_upload: String,
    pub tiles: usize,
    pub shares: usize,
    pub fps: f64,
    pub zoom: f32,
    pub pixels_per_point: f32,
    pub window_px: [u32; 2],
    pub adapter: String,
    pub backend: String,
    pub driver: String,
    pub target_format: String,
    pub present: String,
    pub logical_cpus: usize,
    pub accesskit: bool,
    pub duration_s: f64,
    pub cpu_time_s: f64,
    /// Load of the whole machine during the window (all processes, all logical CPUs).
    pub system_cpu_pct: f64,
    pub working_set_mb: Summary,
    pub private_mb: Summary,
    pub peak_working_set_mb: f64,
    pub produced: u64,
    pub overwritten: u64,
    pub late: u64,
    pub gen_ms_per_frame: f64,
    pub convert_ms_per_frame: f64,
    pub texture_allocations: u64,
}

pub fn report_json(meta: &ReportMeta, stats: &FrameStats) -> String {
    let cpu_pct_core = meta.cpu_time_s / meta.duration_s.max(1e-6) * 100.0;
    let mut s = String::from("{\n");
    let esc = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
    let _ = writeln!(s, "  \"label\": \"{}\",", esc(&meta.label));
    let _ = writeln!(s, "  \"path\": \"{}\",", meta.path);
    let _ = writeln!(s, "  \"naive_upload\": {},", meta.naive_upload);
    let _ = writeln!(s, "  \"gpu_upload\": \"{}\",", meta.gpu_upload);
    let _ = writeln!(s, "  \"tiles\": {},", meta.tiles);
    let _ = writeln!(s, "  \"shares\": {},", meta.shares);
    let _ = writeln!(s, "  \"source_fps\": {},", meta.fps);
    let _ = writeln!(s, "  \"zoom\": {},", meta.zoom);
    let _ = writeln!(s, "  \"pixels_per_point\": {},", meta.pixels_per_point);
    let _ = writeln!(s, "  \"window_px\": [{}, {}],", meta.window_px[0], meta.window_px[1]);
    let _ = writeln!(s, "  \"adapter\": \"{}\",", esc(&meta.adapter));
    let _ = writeln!(s, "  \"backend\": \"{}\",", meta.backend);
    let _ = writeln!(s, "  \"driver\": \"{}\",", esc(&meta.driver));
    let _ = writeln!(s, "  \"target_format\": \"{}\",", meta.target_format);
    let _ = writeln!(s, "  \"present\": \"{}\",", meta.present);
    let _ = writeln!(s, "  \"logical_cpus\": {},", meta.logical_cpus);
    let _ = writeln!(s, "  \"accesskit_forced\": {},", meta.accesskit);
    let _ = writeln!(s, "  \"duration_s\": {:.3},", meta.duration_s);
    let _ = writeln!(s, "  \"process_cpu_time_s\": {:.3},", meta.cpu_time_s);
    let _ = writeln!(s, "  \"process_cpu_pct_of_one_core\": {cpu_pct_core:.1},");
    let _ = writeln!(
        s,
        "  \"process_cpu_pct_of_machine\": {:.2},",
        cpu_pct_core / meta.logical_cpus.max(1) as f64
    );
    let _ = writeln!(s, "  \"system_cpu_pct_all_processes\": {:.1},", meta.system_cpu_pct);
    let _ = writeln!(s, "  \"working_set_mb\": {},", meta.working_set_mb.json());
    let _ = writeln!(s, "  \"private_mb\": {},", meta.private_mb.json());
    let _ = writeln!(s, "  \"peak_working_set_mb\": {:.1},", meta.peak_working_set_mb);
    let _ = writeln!(s, "  \"ui_frames\": {},", stats.interval_ms.len());
    let _ = writeln!(
        s,
        "  \"ui_fps\": {:.2},",
        stats.interval_ms.len() as f64 / meta.duration_s.max(1e-6)
    );
    let _ = writeln!(s, "  \"frame_cpu_ms\": {},", Summary::of(&stats.frame_cpu_ms).json());
    let _ = writeln!(s, "  \"frame_interval_ms\": {},", Summary::of(&stats.interval_ms).json());
    let _ = writeln!(s, "  \"ui_pass_ms\": {},", Summary::of(&stats.ui_ms).json());
    let _ = writeln!(s, "  \"upload_ms\": {},", Summary::of(&stats.upload_ms).json());
    let _ = writeln!(s, "  \"video_frames_displayed\": {},", stats.uploaded_frames);
    let _ = writeln!(
        s,
        "  \"video_frames_displayed_per_s\": {:.1},",
        stats.uploaded_frames as f64 / meta.duration_s.max(1e-6)
    );
    let _ = writeln!(
        s,
        "  \"upload_mb_per_s\": {:.1},",
        stats.uploaded_bytes as f64 / 1e6 / meta.duration_s.max(1e-6)
    );
    let _ = writeln!(s, "  \"video_frames_produced\": {},", meta.produced);
    let _ = writeln!(s, "  \"video_frames_overwritten\": {},", meta.overwritten);
    let _ = writeln!(s, "  \"video_frames_late\": {},", meta.late);
    let _ = writeln!(s, "  \"synth_generate_ms_per_frame\": {:.3},", meta.gen_ms_per_frame);
    let _ = writeln!(s, "  \"cpu_convert_ms_per_frame\": {:.3},", meta.convert_ms_per_frame);
    let _ = writeln!(s, "  \"gpu_texture_allocations\": {}", meta.texture_allocations);
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let v: Vec<f32> = (1..=100).map(|x| x as f32).collect();
        let s = Summary::of(&v);
        assert_eq!(s.n, 100);
        assert!((s.mean - 50.5).abs() < 1e-9);
        assert_eq!(s.p95, 95.0);
        assert_eq!(s.max, 100.0);
    }

    #[test]
    fn process_sample_reports_memory() {
        let s = process_sample();
        if cfg!(windows) {
            assert!(s.working_set > 0);
        }
    }
}
