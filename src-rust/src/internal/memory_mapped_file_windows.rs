extern crate alloc;

use core::ffi::c_void;

use crate::internal::memory_mapped_file::MemoryMappedFile;
use alloc::ffi::CString;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingA, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, FILE_MAP_EXECUTE,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_EXECUTE_READWRITE,
};

pub struct WindowsMemoryMappedFile {
    already_existed: bool,
    data: *mut u8,
    length: usize,
    map_handle: HANDLE,
}

impl WindowsMemoryMappedFile {
    /// Opens the named mapping, creating it if it does not exist yet.
    ///
    /// `CreateFileMapping` opens an existing mapping of that name and reports it with
    /// `ERROR_ALREADY_EXISTS`, which picks exactly one creator even when several library instances
    /// get here at the same time.
    pub fn new(name: &str, length: usize) -> Result<WindowsMemoryMappedFile, &'static str> {
        let file_name = CString::new(name).map_err(|_| "Invalid locator file name.")?;

        unsafe {
            let map_handle = CreateFileMappingA(
                INVALID_HANDLE_VALUE,
                core::ptr::null::<SECURITY_ATTRIBUTES>(),
                PAGE_EXECUTE_READWRITE,
                0,
                length as u32,
                file_name.as_ptr() as *const u8,
            );

            if map_handle == 0 {
                return Err("Failed to create the shared memory mapping.");
            }

            let already_existed = GetLastError() == ERROR_ALREADY_EXISTS;

            // The creator registers the space after the header as code buffers, so its view must be
            // executable; FILE_MAP_ALL_ACCESS alone gives a read/write view. Other instances only read
            // the header address, and do not need it (an older creator may not have made the
            // section executable).
            let access = if already_existed {
                FILE_MAP_ALL_ACCESS
            } else {
                FILE_MAP_ALL_ACCESS | FILE_MAP_EXECUTE
            };

            let data = MapViewOfFile(map_handle, access, 0, 0, length).Value as *mut u8;
            if data.is_null() {
                CloseHandle(map_handle);
                return Err("Failed to map the shared memory mapping.");
            }

            Ok(WindowsMemoryMappedFile {
                already_existed,
                data,
                length,
                map_handle,
            })
        }
    }
}

impl Drop for WindowsMemoryMappedFile {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.data as *mut c_void,
            });
            CloseHandle(self.map_handle);
        }
    }
}

impl MemoryMappedFile for WindowsMemoryMappedFile {
    fn already_existed(&self) -> bool {
        self.already_existed
    }
    unsafe fn data(&self) -> *mut u8 {
        self.data
    }
    fn length(&self) -> usize {
        self.length
    }
    fn executable(&self) -> bool {
        // PAGE_EXECUTE_READWRITE mapping; the creator's view adds FILE_MAP_EXECUTE.
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utilities::cached::get_sys_info;

    #[test]
    fn test_windows_memory_mapped_file_creation() {
        // Let's create a memory mapped file with a specific size.
        let file_name = format!(
            "/Reloaded.Memory.Buffers.MemoryBuffer.Test, PID {}",
            get_sys_info().this_process_id
        );
        let file_length = get_sys_info().allocation_granularity as usize;
        let mmf = WindowsMemoryMappedFile::new(&file_name, file_length).unwrap();

        assert_eq!(mmf.already_existed, false);
        assert_eq!(mmf.length, file_length);

        // Assert the file can be opened again (i.e., it exists)
        let mmf_existing = WindowsMemoryMappedFile::new(&file_name, file_length).unwrap();
        assert_eq!(mmf_existing.already_existed, true);
    }

    #[test]
    fn test_windows_memory_mapped_file_creator_view_is_executable() {
        use core::mem::{size_of, zeroed};
        use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION};

        let file_name = format!(
            "/Reloaded.Memory.Buffers.MemoryBuffer.ExecTest, PID {}",
            get_sys_info().this_process_id
        );
        let file_length = get_sys_info().allocation_granularity as usize;
        let mmf = WindowsMemoryMappedFile::new(&file_name, file_length).unwrap();
        assert!(!mmf.already_existed);

        unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = zeroed();
            let written = VirtualQuery(
                mmf.data as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            assert_ne!(written, 0);
            assert_eq!(info.Protect, PAGE_EXECUTE_READWRITE);
        }
    }

    #[test]
    fn test_windows_memory_mapped_file_data() {
        // Its own name, so it can't open the creation test's mapping when tests run in parallel.
        let file_name = format!(
            "/Reloaded.Memory.Buffers.MemoryBuffer.DataTest, PID {}",
            get_sys_info().this_process_id
        );

        let file_length = get_sys_info().allocation_granularity as usize;
        let mmf = WindowsMemoryMappedFile::new(&file_name, file_length).unwrap();

        // Let's test we can read and write to the data.
        unsafe {
            let data_ptr = mmf.data;
            assert_ne!(data_ptr, std::ptr::null_mut());

            // Write a value
            *data_ptr = 123;

            // Read it back
            assert_eq!(*data_ptr, 123);
        }
    }
}
