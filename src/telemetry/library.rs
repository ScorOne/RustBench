use std::{
    ffi::{c_void, CStr},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    ptr::NonNull,
};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetFolderPathW(
        window: *mut c_void,
        folder: i32,
        token: *mut c_void,
        flags: u32,
        path: *mut u16,
    ) -> i32;
}

pub(super) struct Library(NonNull<c_void>);

impl Library {
    pub(super) fn system(name: &str) -> io::Result<Self> {
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        // SAFETY: The UTF-16 name is terminated. System32-only lookup excludes
        // the executable directory, working directory and PATH.
        NonNull::new(unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x800) })
            .map(Self)
            .ok_or_else(|| io::Error::other(format!("{name} unavailable in System32")))
    }

    pub(super) fn nvidia() -> io::Result<Self> {
        Self::system("nvml.dll").or_else(|_| {
            let mut folder = [0_u16; 260];
            // SAFETY: The documented CSIDL_PROGRAM_FILES call accepts null
            // handles and writes at most MAX_PATH characters to this buffer.
            let result = unsafe {
                SHGetFolderPathW(
                    std::ptr::null_mut(),
                    0x26,
                    std::ptr::null_mut(),
                    0,
                    folder.as_mut_ptr(),
                )
            };
            if result != 0 {
                return Err(io::Error::other(format!(
                    "Program Files location unavailable (HRESULT {result:#x})"
                )));
            }
            let end = folder
                .iter()
                .position(|&word| word == 0)
                .ok_or_else(|| io::Error::other("Unterminated Program Files path"))?;
            let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&folder[..end]));
            if !path.is_absolute() {
                return Err(io::Error::other("Program Files location is not absolute"));
            }
            let path = path
                .join("NVIDIA Corporation")
                .join("NVSMI")
                .join("nvml.dll");
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: The system-supplied absolute path is NUL terminated.
            // Dependencies are resolved only beside the optional DLL and in System32.
            NonNull::new(unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0x900) })
                .map(Self)
                .ok_or_else(|| {
                    io::Error::other("NVML unavailable in System32 and the NVIDIA driver directory")
                })
        })
    }

    pub(super) fn symbol(&self, name: &CStr) -> io::Result<*const c_void> {
        // SAFETY: The module stays loaded and the name is NUL-terminated.
        let address = unsafe { GetProcAddress(self.0.as_ptr(), name.as_ptr().cast()) };
        if address.is_null() {
            Err(io::Error::other(format!(
                "Missing export {}",
                name.to_string_lossy()
            )))
        } else {
            Ok(address)
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: We own one load reference.
        unsafe { FreeLibrary(self.0.as_ptr()) };
    }
}
