#[cfg(all(windows, target_arch = "x86_64"))]
mod adlx;
#[cfg(all(windows, target_arch = "x86_64"))]
mod library;
#[cfg(all(windows, target_arch = "x86_64"))]
mod nvml;

use std::sync::Mutex;

// Only the GPU workload owns a target. CPU, storage and GPU initialization
// must never be interrupted by a reading from an unrelated graphics device.
static ACTIVE_GPU: Mutex<Option<String>> = Mutex::new(None);

pub struct ActiveGpu;

impl ActiveGpu {
    pub fn register(info: &wgpu::AdapterInfo, unique_amd_adapter: bool) -> Self {
        *ACTIVE_GPU.lock().unwrap_or_else(|e| e.into_inner()) =
            (info.vendor == 0x1002 && unique_amd_adapter).then(|| info.name.clone());
        Self
    }
}

impl Drop for ActiveGpu {
    fn drop(&mut self) {
        *ACTIVE_GPU.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn matches_unique_adapter(count: u32, name: &str, target: &str) -> bool {
    count == 1 && !name.is_empty() && name.trim().eq_ignore_ascii_case(target.trim())
}

pub const GPU_METRICS: [(&str, &str); 9] = [
    ("GPU utilization", "%"),
    ("GPU core clock", " MHz"),
    ("GPU memory clock", " MHz"),
    ("GPU edge temperature", " °C"),
    ("GPU hotspot temperature", " °C"),
    ("GPU chip power", " W"),
    ("GPU board power", " W"),
    ("GPU fan speed", " RPM"),
    ("GPU VRAM used (driver MB)", " MB"),
];

#[derive(Default)]
pub struct GpuSample {
    pub values: [Option<f64>; 9],
    pub edge_max: Option<f64>,
    pub hotspot_max: Option<f64>,
    pub vram_mib: Option<f64>,
    pub memory_load: Option<f64>,
    pub fan_percent: Option<f64>,
    pub clock_event_bits: Option<u64>,
    pub driver_timestamp_ms: Option<i64>,
}

#[derive(Default)]
pub struct ThermalGuard {
    consecutive: [u8; 2],
    last_timestamp_ms: Option<i64>,
}

impl ThermalGuard {
    pub fn observe(&mut self, sample: &GpuSample) -> Option<String> {
        let fresh = sample.driver_timestamp_ms.is_some_and(|timestamp| {
            self.last_timestamp_ms
                .is_none_or(|previous| timestamp > previous)
        });
        if !fresh {
            self.consecutive = [0; 2];
            return None;
        }
        self.last_timestamp_ms = sample.driver_timestamp_ms;
        for (index, (name, reading, limit)) in [
            ("edge", sample.values[3], sample.edge_max),
            ("hotspot", sample.values[4], sample.hotspot_max),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some((reading, limit)) = reading.zip(limit).filter(|(reading, limit)| {
                reading.is_finite() && (50.0..=140.0).contains(limit) && *reading >= *limit - 5.0
            }) {
                self.consecutive[index] = self.consecutive[index].saturating_add(1);
                if reading >= limit || self.consecutive[index] >= 2 {
                    return Some(format!("Radeon {name} temperature {reading:.1} °C approached the ADLX maximum of {limit:.0} °C"));
                }
            } else {
                self.consecutive[index] = 0;
            }
        }
        None
    }
}

pub struct GpuProvider {
    #[cfg(all(windows, target_arch = "x86_64"))]
    amd: Option<adlx::Amd>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    nvidia: Option<nvml::Nvidia>,
    pub source: String,
}

impl GpuProvider {
    pub fn open() -> Self {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            match adlx::Amd::open() {
                Ok(amd) => Self {
                    source: format!("AMD ADLX ({})", amd.name),
                    amd: Some(amd),
                    nvidia: None,
                },
                Err(amd_error) => match nvml::Nvidia::open() {
                    Ok(nvidia) => Self {
                        source: format!("NVIDIA NVML (index 0, {})", nvidia.name),
                        amd: None,
                        nvidia: Some(nvidia),
                    },
                    Err(error) => Self {
                        source: format!("N/A ({amd_error}, {error})"),
                        amd: None,
                        nvidia: None,
                    },
                },
            }
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        Self {
            source: "N/A (no provider on this platform)".into(),
        }
    }

    pub fn sample(&self) -> GpuSample {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(amd) = &self.amd {
            return amd.sample();
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(nvidia) = &self.nvidia {
            return nvidia.sample();
        }
        GpuSample::default()
    }

    pub fn check_thermal(
        &self,
        guard: &mut ThermalGuard,
        sample: &GpuSample,
    ) -> (bool, Option<String>) {
        let target = ACTIVE_GPU.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some((amd, target)) = self.amd.as_ref().zip(target.as_deref()) {
            if matches_unique_adapter(amd.adapter_count, &amd.name, target) {
                let trip = guard.observe(sample);
                if trip.is_some() {
                    crate::cancellation::request_thermal();
                }
                let available = sample.driver_timestamp_ms.is_some()
                    && (sample.values[3].zip(sample.edge_max).is_some()
                        || sample.values[4].zip(sample.hotspot_max).is_some());
                return (available, trip);
            }
        }
        let _ = (sample, target);
        *guard = ThermalGuard::default();
        (false, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_matching_rejects_ambiguous_or_different_devices() {
        assert!(matches_unique_adapter(
            1,
            "AMD Radeon RX 7800 XT",
            "AMD Radeon RX 7800 XT"
        ));
        assert!(!matches_unique_adapter(
            2,
            "AMD Radeon RX 7800 XT",
            "AMD Radeon RX 7800 XT"
        ));
        assert!(!matches_unique_adapter(
            1,
            "AMD Radeon RX 7800 XT",
            "AMD Radeon Graphics"
        ));
        assert!(!matches_unique_adapter(1, "", ""));
    }

    #[test]
    fn thermal_guard_requires_repeat_and_actual_driver_limit() {
        let mut guard = ThermalGuard::default();
        let mut sample = GpuSample::default();
        sample.values[4] = Some(106.0);
        sample.driver_timestamp_ms = Some(1000);
        assert!(guard.observe(&sample).is_none());
        sample.hotspot_max = Some(110.0);
        sample.driver_timestamp_ms = Some(2000);
        assert!(guard.observe(&sample).is_none());
        assert!(guard.observe(&sample).is_none());
        sample.driver_timestamp_ms = Some(3000);
        assert!(guard.observe(&sample).is_none());
        sample.driver_timestamp_ms = Some(4000);
        assert!(guard.observe(&sample).unwrap().contains("hotspot"));
        assert!(guard.observe(&GpuSample::default()).is_none());
        sample.driver_timestamp_ms = Some(5000);
        assert!(guard.observe(&sample).is_none());
        sample.values[4] = Some(f64::NAN);
        sample.driver_timestamp_ms = Some(6000);
        assert!(guard.observe(&sample).is_none());
    }
}
