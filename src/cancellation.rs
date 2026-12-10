use std::io;
use std::sync::atomic::{AtomicU8, Ordering};

static CANCELLED: AtomicU8 = AtomicU8::new(0);

pub fn request() {
    let _ = CANCELLED.compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed);
}

pub fn reset() {
    CANCELLED.store(0, Ordering::Relaxed);
}

pub fn requested() -> bool {
    CANCELLED.load(Ordering::Relaxed) != 0
}

pub fn request_thermal() {
    let _ = CANCELLED.compare_exchange(0, 2, Ordering::Relaxed, Ordering::Relaxed);
}

pub fn thermal_requested() -> bool {
    CANCELLED.load(Ordering::Relaxed) == 2
}

pub fn check() -> io::Result<()> {
    if requested() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            if thermal_requested() {
                "benchmark cancelled by Radeon temperature guard"
            } else {
                "benchmark cancelled"
            },
        ));
    }
    Ok(())
}

pub struct Handler;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
}

#[cfg(windows)]
extern "system" fn on_control(event: u32) -> i32 {
    if event <= 1 {
        request();
        return 1;
    }
    0
}

pub fn install() -> io::Result<Handler> {
    // On other platforms Ctrl+C retains the process's default SIGINT behavior.
    #[cfg(windows)]
    {
        if unsafe { SetConsoleCtrlHandler(Some(on_control), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // A launcher can pass down the process-wide "ignore Ctrl+C" flag.
        if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
            let error = io::Error::last_os_error();
            drop(Handler);
            return Err(error);
        }
    }
    Ok(Handler)
}

impl Drop for Handler {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            SetConsoleCtrlHandler(Some(on_control), 0);
        }
    }
}
