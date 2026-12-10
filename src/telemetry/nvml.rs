use super::GpuSample;
use std::{ffi::c_void, io, ptr::NonNull};

type Device = *mut c_void;
type Status = i32;
type Query<T> = unsafe extern "C" fn(Device, *mut T) -> Status;
type IndexedQuery = unsafe extern "C" fn(Device, u32, *mut u32) -> Status;
type SessionCall = unsafe extern "C" fn() -> Status;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

struct Session {
    shutdown: SessionCall,
    _library: super::library::Library,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: An initialized session owns one NVML reference, and its DLL
        // remains loaded until after shutdown returns.
        unsafe { (self.shutdown)() };
    }
}

pub(super) struct Nvidia {
    device: NonNull<c_void>,
    pub(super) name: String,
    utilization: Option<Query<Utilization>>,
    memory: Option<Query<Memory>>,
    clock: Option<IndexedQuery>,
    temperature: Option<IndexedQuery>,
    power: Option<Query<u32>>,
    fan: Option<Query<u32>>,
    reasons: Option<Query<u64>>,
    _session: Session,
}

fn check(status: Status) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("NVML returned status {status}")))
    }
}

impl Nvidia {
    pub(super) fn open() -> io::Result<Self> {
        let library = super::library::Library::nvidia()?;
        // SAFETY: These exports and C signatures are from the NVML API.
        // They are called only with initialized handles and writable output buffers.
        unsafe {
            macro_rules! symbol {
                ($name:literal, $signature:ty) => {
                    library
                        .symbol($name)
                        .ok()
                        .map(|address| std::mem::transmute::<*const c_void, $signature>(address))
                };
            }
            let missing = || io::Error::other("Required NVML export unavailable");
            let init = symbol!(c"nvmlInit_v2", SessionCall).ok_or_else(missing)?;
            let shutdown = symbol!(c"nvmlShutdown", SessionCall).ok_or_else(missing)?;
            let device_at = symbol!(
                c"nvmlDeviceGetHandleByIndex_v2",
                unsafe extern "C" fn(u32, *mut Device) -> Status
            )
            .ok_or_else(missing)?;
            let name_of = symbol!(
                c"nvmlDeviceGetName",
                unsafe extern "C" fn(Device, *mut std::ffi::c_char, u32) -> Status
            )
            .ok_or_else(missing)?;
            let utilization = symbol!(c"nvmlDeviceGetUtilizationRates", Query<Utilization>);
            let memory = symbol!(c"nvmlDeviceGetMemoryInfo", Query<Memory>);
            let clock = symbol!(c"nvmlDeviceGetClockInfo", IndexedQuery);
            let temperature = symbol!(c"nvmlDeviceGetTemperature", IndexedQuery);
            let power = symbol!(c"nvmlDeviceGetPowerUsage", Query<u32>);
            let fan = symbol!(c"nvmlDeviceGetFanSpeed", Query<u32>);
            let reasons = symbol!(c"nvmlDeviceGetCurrentClocksEventReasons", Query<u64>)
                .or_else(|| symbol!(c"nvmlDeviceGetCurrentClocksThrottleReasons", Query<u64>));
            check(init())?;
            let session = Session {
                shutdown,
                _library: library,
            };
            let mut device = std::ptr::null_mut();
            check(device_at(0, &mut device))?;
            let device = NonNull::new(device)
                .ok_or_else(|| io::Error::other("NVML returned no device handle"))?;
            let mut buffer = [0_u8; 128];
            check(name_of(device.as_ptr(), buffer.as_mut_ptr().cast(), 128))?;
            let name = std::ffi::CStr::from_bytes_until_nul(&buffer)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .chars()
                .filter(|ch| !ch.is_control())
                .collect();
            Ok(Self {
                device,
                name,
                utilization,
                memory,
                clock,
                temperature,
                power,
                fan,
                reasons,
                _session: session,
            })
        }
    }

    pub(super) fn sample(&self) -> GpuSample {
        let device = self.device.as_ptr();
        let indexed = |function: Option<IndexedQuery>, index| {
            // SAFETY: The handle is borrowed from the live session and the
            // documented selector is passed with a writable scalar output.
            read(|value| unsafe { function.map_or(-1, |query| query(device, index, value)) })
        };
        let mut sample = GpuSample::default();
        let load = query(device, self.utilization);
        sample.values[0] = load.as_ref().and_then(|v| percent(v.gpu));
        sample.values[1] = indexed(self.clock, 0).map(f64::from);
        sample.values[2] = indexed(self.clock, 2).map(f64::from);
        sample.values[3] = indexed(self.temperature, 0)
            .filter(|v| *v <= 150)
            .map(f64::from);
        sample.values[6] = query(device, self.power).map(|mw| f64::from(mw) / 1000.0);
        sample.vram_mib = query(device, self.memory)
            .filter(|value| {
                value.total > 0 && value.used <= value.total && value.free <= value.total
            })
            .map(|value| value.used as f64 / 1048576.0);
        sample.memory_load = load.and_then(|v| percent(v.memory));
        // The driver can report over 100% on cards that support it.
        sample.fan_percent = query(device, self.fan).map(f64::from);
        sample.clock_event_bits = query(device, self.reasons);
        sample
    }
}

fn query<T: Default>(device: Device, function: Option<Query<T>>) -> Option<T> {
    let function = function?;
    // SAFETY: The caller supplies a handle from a live session. The function
    // pointer type matches the exact C layout of its output parameter.
    read(|value| unsafe { function(device, value) })
}

fn read<T: Default>(call: impl FnOnce(*mut T) -> Status) -> Option<T> {
    let mut value = T::default();
    (call(&mut value) == 0).then_some(value)
}

fn percent(value: u32) -> Option<f64> {
    (value <= 100).then_some(f64::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_native_call_discards_partial_output() {
        let mock = |status| {
            read(|value: *mut u32| {
                // SAFETY: read supplies a live writable u32.
                unsafe { *value = 42 };
                status
            })
        };
        assert_eq!(mock(0), Some(42));
        assert_eq!(mock(3), None);
        assert_eq!(percent(0), Some(0.0));
        assert_eq!(percent(101), None);
    }
}
