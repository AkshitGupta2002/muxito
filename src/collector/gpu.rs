//! Optional NVIDIA GPU monitoring through NVML.
//!
//! NVML is loaded lazily the first time a GPU sample is requested and is
//! never required: any failure degrades to [`GpuState::Unavailable`] and the
//! rest of muxito keeps working. No `nvidia-smi` subprocesses are spawned.
//!
//! Only *device-wide* utilization is reported. Per-process GPU memory is
//! attributed by PID; per-process GPU *compute* utilization is not exposed by
//! NVML in a portable way and is therefore never presented as a per-session
//! number.

use crate::model::GpuState;

#[cfg(all(feature = "gpu", target_os = "linux"))]
mod imp {
    use std::collections::HashMap;

    use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
    use nvml_wrapper::enums::device::UsedGpuMemory;
    use nvml_wrapper::Nvml;

    use super::*;
    use crate::model::{now_ms, GpuDevice, GpuProcess};

    /// Maximum number of devices queried (bounds work on exotic systems).
    const MAX_DEVICES: u32 = 16;

    pub struct GpuSampler {
        nvml: Option<Nvml>,
        failure: Option<String>,
        enabled: bool,
    }

    impl GpuSampler {
        pub fn new(enabled: bool) -> Self {
            Self {
                nvml: None,
                failure: None,
                enabled,
            }
        }

        fn fail(&mut self, msg: String) -> GpuState {
            self.failure = Some(msg.clone());
            GpuState::Unavailable(msg)
        }

        /// Take one GPU sample. Never panics, never blocks for long.
        pub fn sample(&mut self) -> GpuState {
            if !self.enabled {
                return GpuState::Disabled;
            }
            if let Some(f) = &self.failure {
                return GpuState::Unavailable(f.clone());
            }
            if self.nvml.is_none() {
                match Nvml::init() {
                    Ok(n) => self.nvml = Some(n),
                    Err(e) => return self.fail(format!("NVML unavailable ({e})")),
                }
            }
            let Some(nvml) = self.nvml.as_ref() else {
                return GpuState::Unavailable("NVML unavailable".to_string());
            };
            let count = match nvml.device_count() {
                Ok(c) => c.min(MAX_DEVICES),
                Err(e) => return self.fail(format!("NVML device count failed ({e})")),
            };
            let mut devices = Vec::new();
            let mut proc_mem: HashMap<u32, u64> = HashMap::new();
            for index in 0..count {
                let Ok(dev) = nvml.device_by_index(index) else {
                    continue;
                };
                let name = dev.name().unwrap_or_else(|_| format!("GPU {index}"));
                let util = dev.utilization_rates().ok().map(|u| u.gpu);
                let mem = dev.memory_info().ok();
                let temp = dev.temperature(TemperatureSensor::Gpu).ok();
                let power = dev.power_usage().ok().map(|mw| mw as f64 / 1000.0);
                devices.push(GpuDevice {
                    index,
                    name,
                    util_pct: util,
                    mem_used_bytes: mem.as_ref().map(|m| m.used),
                    mem_total_bytes: mem.as_ref().map(|m| m.total),
                    temp_c: temp,
                    power_w: power,
                });
                // Compute and graphics process lists; each is optional.
                for list in [
                    dev.running_compute_processes().unwrap_or_default(),
                    dev.running_graphics_processes().unwrap_or_default(),
                ] {
                    for p in list {
                        if let UsedGpuMemory::Used(bytes) = p.used_gpu_memory {
                            if bytes > 0 {
                                *proc_mem.entry(p.pid).or_insert(0) += bytes;
                            }
                        }
                    }
                }
            }
            let mut processes: Vec<GpuProcess> = proc_mem
                .into_iter()
                .map(|(pid, mem_bytes)| GpuProcess { pid, mem_bytes })
                .collect();
            processes.sort_by_key(|p| p.pid);
            GpuState::Ready {
                ts_ms: now_ms(),
                devices,
                processes,
            }
        }
    }
}

#[cfg(not(all(feature = "gpu", target_os = "linux")))]
mod imp {
    use super::*;

    /// Stub used when muxito is built without the `gpu` feature.
    pub struct GpuSampler {
        enabled: bool,
    }

    impl GpuSampler {
        pub fn new(enabled: bool) -> Self {
            Self { enabled }
        }

        pub fn sample(&mut self) -> GpuState {
            if !self.enabled {
                return GpuState::Disabled;
            }
            if cfg!(feature = "gpu") {
                // The feature is on, but this target has no local NVML support.
                GpuState::Unavailable("local GPU monitoring is only supported on Linux".to_string())
            } else {
                GpuState::Unavailable("built without the `gpu` feature".to_string())
            }
        }
    }
}

pub use imp::GpuSampler;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_sampler_reports_disabled() {
        let mut s = GpuSampler::new(false);
        assert!(matches!(s.sample(), GpuState::Disabled));
    }

    #[test]
    fn unavailable_and_disabled_states_are_not_ready() {
        let st = GpuState::Unavailable("no nvml".into());
        assert!(!st.is_ready());
        assert!(matches!(GpuState::default(), GpuState::Disabled));
        assert!(!GpuState::default().is_ready());
    }

    #[cfg(all(feature = "gpu", target_os = "linux"))]
    #[test]
    fn sampling_on_a_host_without_nvidia_is_graceful() {
        // On CI / WSL without an NVIDIA GPU this returns Unavailable; on a GPU
        // host it returns Ready. Either way it must not panic and a second call
        // must stay cheap.
        let mut s = GpuSampler::new(true);
        let first = s.sample();
        let second = s.sample();
        assert!(matches!(
            first,
            GpuState::Unavailable(_) | GpuState::Ready { .. }
        ));
        assert!(matches!(
            second,
            GpuState::Unavailable(_) | GpuState::Ready { .. }
        ));
    }
}
