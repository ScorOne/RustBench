use std::{ffi::c_void, io, ptr::null_mut};

type Handle = *mut c_void;
const CHANNEL_PATH: u32 = 1;
const REVERSE: u32 = 0x200;
const NO_MORE_ITEMS: i32 = 259;
pub(super) const LIMIT: usize = 16;

pub(super) const FILTERS: [(&str, &str); 3] = [
    ("WHEA events", "Provider[@Name='Microsoft-Windows-WHEA-Logger']"),
    ("graphics resets", "(Provider[@Name='Display'] and EventID=4101)"),
    ("storage/driver errors", "((Provider[@Name='disk'] or Provider[@Name='stornvme'] or Provider[@Name='storahci'] or Provider[@Name='Microsoft-Windows-Ntfs']) and (Level=1 or Level=2 or Level=3))"),
];

#[link(name = "wevtapi", kind = "raw-dylib")]
extern "system" {
    fn EvtQuery(session: Handle, path: *const u16, query: *const u16, flags: u32) -> Handle;
    fn EvtNext(
        query: Handle,
        capacity: u32,
        handles: *mut Handle,
        timeout: u32,
        flags: u32,
        returned: *mut u32,
    ) -> i32;
    fn EvtClose(handle: Handle) -> i32;
}

struct OwnedEventHandle(Handle);

impl Drop for OwnedEventHandle {
    fn drop(&mut self) {
        // SAFETY: Each wrapper uniquely owns a non-null query or event handle.
        unsafe { EvtClose(self.0) };
    }
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millisecond: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemTime(output: *mut SystemTime);
}

pub(super) fn utc_now() -> String {
    let mut time = SystemTime::default();
    // SAFETY: buffer matches Win32 SYSTEMTIME layout and is writable.
    unsafe { GetSystemTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.year, time.month, time.day, time.hour, time.minute, time.second, time.millisecond
    )
}

pub(super) fn count(filter: &str, from: &str, to: &str, history: bool) -> io::Result<usize> {
    let path: Vec<u16> = "System".encode_utf16().chain([0]).collect();
    let condition = if history {
        format!("@SystemTime < '{from}' and timediff(@SystemTime) <= 604800000")
    } else {
        format!("@SystemTime >= '{from}' and @SystemTime < '{to}'")
    };
    let query: Vec<u16> = format!("*[System[{filter} and TimeCreated[{condition}]]]")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: UTF-16 inputs are NUL-terminated and live through the synchronous query.
    let handle = unsafe {
        EvtQuery(
            null_mut(),
            path.as_ptr(),
            query.as_ptr(),
            CHANNEL_PATH | REVERSE,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = OwnedEventHandle(handle);
    for count in 0..LIMIT {
        crate::cancellation::check()?;
        let mut event = null_mut();
        let mut returned = 0;
        // SAFETY: The query is owned on this thread. Output capacity is one handle.
        if unsafe { EvtNext(handle.0, 1, &mut event, 250, 0, &mut returned) } == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(NO_MORE_ITEMS) {
                Ok(count)
            } else {
                Err(error)
            };
        }
        if returned != 1 || event.is_null() {
            return Err(io::Error::other("Windows returned an invalid event handle"));
        }
        drop(OwnedEventHandle(event));
    }
    Ok(LIMIT)
}
