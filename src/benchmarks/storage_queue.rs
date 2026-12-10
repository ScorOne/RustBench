use super::{Sample, ALIGNMENT, FILE_BYTES, RANDOM};
use crate::cancellation;
use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::null_mut,
    time::{Duration, Instant},
};

const DEPTH: usize = 8;
const REQUEST_LIMIT: usize = 256;
type Handle = *mut c_void;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

#[link(name = "kernel32")]
extern "system" {
    fn ReOpenFile(file: Handle, access: u32, sharing: u32, flags: u32) -> Handle;
    fn CreateEventW(attributes: Handle, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn ResetEvent(event: Handle) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn ReadFile(
        file: Handle,
        data: *mut u8,
        size: u32,
        bytes: *mut u32,
        op: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        file: Handle,
        data: *const u8,
        size: u32,
        bytes: *mut u32,
        op: *mut Overlapped,
    ) -> i32;
    fn WaitForMultipleObjects(count: u32, events: *const Handle, all: i32, timeout: u32) -> u32;
    fn GetOverlappedResult(file: Handle, op: *mut Overlapped, bytes: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(file: Handle, op: *mut Overlapped) -> i32;
}

struct Slot {
    memory: Vec<u8>,
    padding: usize,
    op: Overlapped,
    issued: Option<Instant>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.op.event) };
    }
}

pub(super) struct Queue {
    file: File,
    slots: Box<[Slot]>,
    pattern: [u8; RANDOM],
}

impl Queue {
    pub(super) fn open(file: &File, direct: bool, pattern: &[u8]) -> io::Result<Self> {
        let flags = 0x4000_0000 | if direct { 0xa000_0000 } else { 0 };
        let handle = unsafe { ReOpenFile(file.as_raw_handle(), 0xc000_0000, 7, flags) };
        if handle == (-1_isize) as Handle {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_handle(handle) };
        let mut slots = Vec::with_capacity(DEPTH);
        for _ in 0..DEPTH {
            let event = unsafe { CreateEventW(null_mut(), 1, 0, std::ptr::null()) };
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let memory = vec![0; ALIGNMENT + RANDOM];
            let padding = (ALIGNMENT - memory.as_ptr() as usize % ALIGNMENT) % ALIGNMENT;
            slots.push(Slot {
                memory,
                padding,
                op: Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    event,
                },
                issued: None,
            });
        }
        Ok(Self {
            file,
            slots: slots.into_boxed_slice(),
            pattern: pattern.try_into().expect("one 4 KiB block"),
        })
    }

    pub(super) fn sample(
        &mut self,
        write: bool,
        duration: Duration,
        sample: usize,
    ) -> io::Result<Sample> {
        if write {
            for slot in &mut self.slots {
                slot.memory[slot.padding..][..RANDOM].copy_from_slice(&self.pattern);
            }
        }
        let handle = self.file.as_raw_handle();
        let mut latencies = Vec::with_capacity(REQUEST_LIMIT);
        let start = Instant::now();
        for first in (0..REQUEST_LIMIT).step_by(DEPTH) {
            let mut events = [null_mut(); DEPTH];
            let mut indices = [0; DEPTH];
            for (index, slot) in self.slots.iter_mut().enumerate() {
                cancellation::check()?;
                let offset =
                    ((first + index) * 4051 + sample * 809) % (FILE_BYTES / RANDOM) * RANDOM;
                let op = &mut slot.op;
                if unsafe { ResetEvent(op.event) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                op.internal = 0;
                op.internal_high = 0;
                op.offset = offset as u32;
                let data = slot.memory[slot.padding..].as_mut_ptr();
                let issued = Instant::now();
                // Boxed slots and their buffers stay at fixed addresses through completion.
                let status = unsafe {
                    if write {
                        WriteFile(handle, data, RANDOM as u32, null_mut(), op)
                    } else {
                        ReadFile(handle, data, RANDOM as u32, null_mut(), op)
                    }
                };
                if status == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(997) {
                        return Err(error);
                    }
                    slot.issued = Some(issued);
                    events[index] = op.event;
                    indices[index] = index;
                } else {
                    latencies.push(issued.elapsed().as_secs_f64() * 1e9);
                    let mut bytes = 0;
                    if unsafe { GetOverlappedResult(handle, op, &mut bytes, 0) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    check_size(bytes)?;
                }
            }
            let mut pending = 0;
            for index in 0..DEPTH {
                if !events[index].is_null() {
                    indices[pending] = indices[index];
                    events[pending] = events[index];
                    pending += 1;
                }
            }
            while pending > 0 {
                cancellation::check()?;
                let ready =
                    unsafe { WaitForMultipleObjects(pending as u32, events.as_ptr(), 0, 50) };
                if ready == 258 {
                    if start.elapsed() > duration + Duration::from_secs(5) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "overlapped I/O completion deadline exceeded",
                        ));
                    }
                    continue;
                }
                if ready as usize >= pending {
                    return Err(io::Error::last_os_error());
                }
                let ready = ready as usize;
                let slot = &mut self.slots[indices[ready]];
                let mut bytes = 0;
                if unsafe { GetOverlappedResult(handle, &mut slot.op, &mut bytes, 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                let issued = slot.issued.take().expect("pending request");
                check_size(bytes)?;
                latencies.push(issued.elapsed().as_secs_f64() * 1e9);
                pending -= 1;
                events.swap(ready, pending);
                indices.swap(ready, pending);
            }
            if start.elapsed() >= duration {
                break;
            }
        }
        Ok(Sample {
            elapsed: start.elapsed(),
            latencies,
        })
    }
}

fn check_size(bytes: u32) -> io::Result<()> {
    if bytes as usize == RANDOM {
        Ok(())
    } else {
        Err(io::Error::other("short overlapped benchmark transfer"))
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        let handle = self.file.as_raw_handle();
        // Request cancellation first, then drain each operation before releasing its buffers.
        unsafe { CancelIoEx(handle, null_mut()) };
        for slot in &mut self.slots {
            if slot.issued.is_some() {
                let mut bytes = 0;
                unsafe { GetOverlappedResult(handle, &mut slot.op, &mut bytes, 1) };
            }
        }
    }
}
