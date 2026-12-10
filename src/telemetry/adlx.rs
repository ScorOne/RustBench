use super::{library::Library, GpuSample};
use std::{
    ffi::{c_void, CStr},
    io,
    ptr::{null_mut, NonNull},
};

type Raw = *mut c_void;
type Terminate = unsafe extern "C" fn() -> i32;

// These are indices in AMD's documented C vtables. Each call declares its exact
// signature. Objects are used on their creating thread and never shared.
macro_rules! method {
    ($object:expr, $index:expr, $sig:ty) => {{
        let object: Raw = $object;
        let table = *object.cast::<*const *const c_void>();
        std::mem::transmute::<*const c_void, $sig>(*table.add($index))
    }};
}

struct Session {
    end: Terminate,
    _dll: Library,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: All ref-counted objects are dropped before the session.
        unsafe { (self.end)() };
    }
}

struct Object(NonNull<c_void>);

impl Object {
    fn receive(call: impl FnOnce(*mut Raw) -> i32) -> io::Result<Self> {
        let mut object = null_mut();
        let status = call(&mut object);
        if status != 0 {
            return Err(io::Error::other(format!(
                "AMD ADLX returned status {status}"
            )));
        }
        NonNull::new(object)
            .map(Self)
            .ok_or_else(|| io::Error::other("AMD ADLX returned no object"))
    }

    fn ptr(&self) -> Raw {
        self.0.as_ptr()
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: All wrapped interfaces derive from IADLXInterface. Slot 1 releases
        // the one reference returned by the corresponding factory call.
        unsafe {
            method!(self.ptr(), 1, unsafe extern "system" fn(Raw) -> i32)(self.ptr());
        }
    }
}

pub(super) struct Amd {
    gpu: Object,
    service: Object,
    _session: Session,
    supported: [bool; 9],
    edge_max: Option<f64>,
    hotspot_max: Option<f64>,
    pub(super) name: String,
    pub(super) adapter_count: u32,
}

impl Amd {
    pub(super) fn open() -> io::Result<Self> {
        let dll = Library::system("amdadlx64.dll")?;
        // SAFETY: Named exports and the C vtable signatures below follow ADLX.h,
        // ISystem.h and IPerformanceMonitoring.h. Successful calls own one reference.
        unsafe {
            let query = std::mem::transmute::<*const c_void, unsafe extern "C" fn(*mut u64) -> i32>(
                dll.symbol(c"ADLXQueryFullVersion")?,
            );
            let init = std::mem::transmute::<
                *const c_void,
                unsafe extern "C" fn(u64, *mut Raw) -> i32,
            >(dll.symbol(c"ADLXInitialize")?);
            let end =
                std::mem::transmute::<*const c_void, Terminate>(dll.symbol(c"ADLXTerminate")?);
            let mut version = 0;
            let mut system = null_mut();
            if query(&mut version) != 0 || version >> 48 != 1 || init(version, &mut system) != 0 {
                return Err(io::Error::other(
                    "AMD ADLX initialization or ABI version unsupported",
                ));
            }
            let session = Session { end, _dll: dll };
            if system.is_null() {
                return Err(io::Error::other("AMD ADLX system interface unavailable"));
            }
            let list = Object::receive(|out| {
                method!(system, 1, unsafe extern "system" fn(Raw, *mut Raw) -> i32)(system, out)
            })?;
            let count = method!(list.ptr(), 3, unsafe extern "system" fn(Raw) -> u32)(list.ptr());
            if count == 0 {
                return Err(io::Error::other("AMD ADLX found no GPU"));
            }
            // Prefer a discrete adapter (ADLX_GPU_TYPE GPUTYPE_DISCRETE = 2).
            let mut selected = None;
            for index in 0..count.min(32) {
                let Ok(gpu) = Object::receive(|out| {
                    method!(
                        list.ptr(),
                        11,
                        unsafe extern "system" fn(Raw, u32, *mut Raw) -> i32
                    )(list.ptr(), index, out)
                }) else {
                    continue;
                };
                let mut kind = 0;
                if method!(
                    gpu.ptr(),
                    5,
                    unsafe extern "system" fn(Raw, *mut i32) -> i32
                )(gpu.ptr(), &mut kind)
                    == 0
                    && kind == 2
                {
                    selected = Some(gpu);
                    break;
                }
                if selected.is_none() {
                    selected = Some(gpu);
                }
            }
            let gpu = selected.ok_or_else(|| io::Error::other("AMD ADLX adapter unavailable"))?;
            let mut name = std::ptr::null();
            let name = if method!(
                gpu.ptr(),
                7,
                unsafe extern "system" fn(Raw, *mut *const i8) -> i32
            )(gpu.ptr(), &mut name)
                == 0
                && !name.is_null()
            {
                CStr::from_ptr(name)
                    .to_string_lossy()
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(100)
                    .collect()
            } else {
                String::new()
            };
            let service = Object::receive(|out| {
                method!(system, 9, unsafe extern "system" fn(Raw, *mut Raw) -> i32)(system, out)
            })?;
            let support = Object::receive(|out| {
                method!(
                    service.ptr(),
                    21,
                    unsafe extern "system" fn(Raw, Raw, *mut Raw) -> i32
                )(service.ptr(), gpu.ptr(), out)
            })?;
            let supported = std::array::from_fn(|i| {
                let mut yes = 0_u8;
                method!(
                    support.ptr(),
                    i + 3,
                    unsafe extern "system" fn(Raw, *mut u8) -> i32
                )(support.ptr(), &mut yes)
                    == 0
                    && yes == 1
            });
            let limit = |slot| {
                let (mut min, mut max) = (0, 0);
                let result = method!(
                    support.ptr(),
                    slot,
                    unsafe extern "system" fn(Raw, *mut i32, *mut i32) -> i32
                )(support.ptr(), &mut min, &mut max);
                (result == 0 && min < max && (50..=140).contains(&max)).then_some(f64::from(max))
            };
            let edge_max = supported[3].then(|| limit(16)).flatten();
            let hotspot_max = supported[4].then(|| limit(17)).flatten();
            Ok(Self {
                gpu,
                service,
                _session: session,
                supported,
                edge_max,
                hotspot_max,
                name,
                adapter_count: count,
            })
        }
    }

    pub(super) fn sample(&self) -> GpuSample {
        // SAFETY: service and GPU belong to this initialized session. The returned
        // metrics object and all scalar outputs remain valid through each call.
        unsafe {
            let Ok(metrics) = Object::receive(|out| {
                method!(
                    self.service.ptr(),
                    18,
                    unsafe extern "system" fn(Raw, Raw, *mut Raw) -> i32
                )(self.service.ptr(), self.gpu.ptr(), out)
            }) else {
                return GpuSample::default();
            };
            let mut timestamp = -1;
            let status = method!(
                metrics.ptr(),
                3,
                unsafe extern "system" fn(Raw, *mut i64) -> i32
            )(metrics.ptr(), &mut timestamp);
            let values = std::array::from_fn(|i| {
                if !self.supported[i] {
                    return None;
                }
                if matches!(i, 1 | 2 | 7 | 8) {
                    let mut value = -1;
                    let result = method!(
                        metrics.ptr(),
                        i + 4,
                        unsafe extern "system" fn(Raw, *mut i32) -> i32
                    )(metrics.ptr(), &mut value);
                    (result == 0 && value >= 0).then_some(f64::from(value))
                } else {
                    let mut value = f64::NAN;
                    let result = method!(
                        metrics.ptr(),
                        i + 4,
                        unsafe extern "system" fn(Raw, *mut f64) -> i32
                    )(metrics.ptr(), &mut value);
                    let range = match i {
                        0 => 0.0..=100.0,
                        3 | 4 => -40.0..=150.0,
                        _ => 0.0..=2000.0,
                    };
                    (result == 0 && range.contains(&value)).then_some(value)
                }
            });
            GpuSample {
                values,
                edge_max: self.edge_max,
                hotspot_max: self.hotspot_max,
                driver_timestamp_ms: (status == 0 && timestamp >= 0).then_some(timestamp),
                ..GpuSample::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_system_library_is_recoverable() {
        assert!(Library::system("RustBench-test-no-such-driver-90c26b54.dll").is_err());
    }
}
