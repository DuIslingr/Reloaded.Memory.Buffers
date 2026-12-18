// Windows specific code for buffer allocator.
use crate::internal::buffer_allocator::get_possible_buffer_addresses;
use crate::structs::errors::BufferAllocationError;
use crate::structs::internal::LocatorItem;
use crate::structs::params::BufferAllocatorSettings;
use crate::utilities::cached::get_sys_info;
use crate::utilities::mathematics::min;
use crate::utilities::wrappers::Unaligned;
use core::ffi::c_void;
use core::mem::{size_of, zeroed};
use core::sync::atomic::AtomicI32;
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_FREE,
    MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
};
#[cfg(feature = "external_processes")]
use {
    windows_sys::Win32::Foundation::{CloseHandle, BOOL, HANDLE},
    windows_sys::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, VirtualQueryEx},
    windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO},
    windows_sys::Win32::System::Threading::{
        IsWow64Process, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_INFORMATION,
        PROCESS_VM_OPERATION,
    },
};

// Abstractions for kernel32 functions //
pub trait Kernel32 {
    fn virtual_query(
        &self,
        lp_address: *const c_void,
        lp_buffer: &mut MEMORY_BASIC_INFORMATION,
    ) -> usize;
    fn virtual_alloc(&self, lp_address: *const c_void, dw_size: usize) -> *mut c_void;
    fn virtual_free(&self, lp_address: *mut c_void, dw_size: usize) -> bool;
}

pub struct LocalKernel32;

impl Kernel32 for LocalKernel32 {
    fn virtual_query(
        &self,
        lp_address: *const c_void,
        lp_buffer: &mut MEMORY_BASIC_INFORMATION,
    ) -> usize {
        unsafe { VirtualQuery(lp_address, lp_buffer, size_of::<MEMORY_BASIC_INFORMATION>()) }
    }

    fn virtual_alloc(&self, lp_address: *const c_void, dw_size: usize) -> *mut c_void {
        unsafe {
            VirtualAlloc(
                lp_address,
                dw_size,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            )
        }
    }

    fn virtual_free(&self, lp_address: *mut c_void, dw_size: usize) -> bool {
        unsafe { VirtualFree(lp_address, dw_size, MEM_RELEASE) != 0 }
    }
}

#[cfg(feature = "external_processes")]
pub struct RemoteKernel32 {
    handle: HANDLE,
}

#[cfg(feature = "external_processes")]
impl Kernel32 for RemoteKernel32 {
    fn virtual_query(
        &self,
        lp_address: *const c_void,
        lp_buffer: &mut MEMORY_BASIC_INFORMATION,
    ) -> usize {
        unsafe {
            VirtualQueryEx(
                self.handle,
                lp_address,
                lp_buffer,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        }
    }

    fn virtual_alloc(&self, lp_address: *const c_void, dw_size: usize) -> *mut c_void {
        unsafe {
            VirtualAllocEx(
                self.handle,
                lp_address,
                dw_size,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_EXECUTE_READWRITE,
            )
        }
    }

    fn virtual_free(&self, lp_address: *mut c_void, dw_size: usize) -> bool {
        unsafe { VirtualFreeEx(self.handle, lp_address, dw_size, MEM_RELEASE) != 0 }
    }
}

// Abstractions for Process //
#[cfg(feature = "external_processes")]
pub(crate) struct ProcessHandle {
    handle: HANDLE,
}

#[cfg(feature = "external_processes")]
impl ProcessHandle {
    // open_process opens a new process with the given id and access rights, and returns a ProcessHandle.
    pub unsafe fn open_process(id: u32, access: PROCESS_ACCESS_RIGHTS) -> Self {
        ProcessHandle {
            handle: OpenProcess(access, 0, id),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.handle != 0
    }

    pub fn get_handle(&self) -> HANDLE {
        self.handle
    }
}

#[cfg(feature = "external_processes")]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            // Close non-null handle
            if self.handle != 0 {
                CloseHandle(self.handle);
            }
        }
    }
}

// Helpers //

/// Returns the highest address usable in another process.
#[cfg(feature = "external_processes")]
fn get_max_windows_address(handle: HANDLE) -> usize {
    unsafe {
        // Is this Windows on Windows 64? (x86 app running on x64 Windows)
        let mut is_wow64: BOOL = Default::default();
        let has_is_wow64 = IsWow64Process(handle, &mut is_wow64) != 0;

        let mut system_info: SYSTEM_INFO = zeroed();
        GetSystemInfo(&mut system_info);

        // 32-bit target: up to 4 GiB if it is large address aware, else 2 GiB. VirtualQueryEx
        // rejects addresses above the target's highest application address, so asking about the
        // first address above 2 GiB tells the two apart.
        let mut info: MEMORY_BASIC_INFORMATION = zeroed();
        let is_large_address_aware = VirtualQueryEx(
            handle,
            0x80000000usize as *const c_void,
            &mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        ) != 0;
        let mut max_address = if is_large_address_aware {
            0xFFFEFFFF
        } else {
            0x7FFEFFFF
        };

        // If target is not using WoW64 emulation layer, trust GetSystemInfo for max address.
        if is_wow64 == 0 && has_is_wow64 {
            max_address = system_info.lpMaximumApplicationAddress as usize;
        }

        max_address
    }
}

// Implementation //
pub fn allocate_windows(
    settings: &BufferAllocatorSettings,
) -> Result<LocatorItem, BufferAllocationError> {
    // Our own process needs no handle.
    if settings.target_process_id == get_sys_info().this_process_id {
        // Note: In WOW64 mode, the following rules apply:
        // - If current process is large address aware, this will return 0xFFFEFFFF.
        // - If it is not LAA, this should return 0x7FFEFFFF.
        return allocate_fast(&LocalKernel32 {}, get_sys_info().max_address, settings);
    }

    #[cfg(feature = "external_processes")]
    unsafe {
        // Only the rights the allocator uses: VirtualQueryEx and IsWow64Process need
        // PROCESS_QUERY_INFORMATION, VirtualAllocEx/VirtualFreeEx need PROCESS_VM_OPERATION.
        let process_handle = ProcessHandle::open_process(
            settings.target_process_id,
            PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION,
        );

        if !process_handle.is_valid() {
            return Err(BufferAllocationError::new(
                *settings,
                "Failed to open process",
            ));
        }

        let handle = process_handle.get_handle();
        let max_address = get_max_windows_address(handle);
        allocate_fast(&RemoteKernel32 { handle }, max_address, settings)
    }

    // Without the feature, the local allocator would hand back memory in the wrong process.
    #[cfg(not(feature = "external_processes"))]
    Err(BufferAllocationError::new(
        *settings,
        "Allocating in another process requires the external_processes feature",
    ))
}

fn allocate_fast<T: Kernel32>(
    k32: &T,
    mut max_address: usize,
    settings: &BufferAllocatorSettings,
) -> Result<LocatorItem, BufferAllocationError> {
    max_address = min(max_address, settings.max_address);

    for _ in 0..settings.retry_count {
        // Until we get all of the pages.
        let mut current_address = settings.min_address;
        let mut memory_information: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        while current_address <= max_address {
            // Get our info from VirtualQueryEx.
            let has_page =
                k32.virtual_query(current_address as *const c_void, &mut memory_information);

            if has_page == 0 {
                break;
            }

            // Add the page and increment address iterator to go to next page.
            match try_allocate_buffer(k32, &mut memory_information, settings) {
                Some(item) => return Ok(item),
                None => {
                    current_address += memory_information.RegionSize;
                }
            };
        }
    }

    // See remarks on 'BruteForce' in BufferAllocatorSettings, as for why this code exists.
    // I'm not particularly fond of it, but what can you do?
    if settings.brute_force {
        let mut current_address = settings.min_address;
        let mut memory_information = unsafe { zeroed() };
        while current_address <= max_address {
            let has_item =
                k32.virtual_query(current_address as *const c_void, &mut memory_information);
            if has_item == 0 {
                break;
            }

            match try_allocate_buffer(k32, &mut memory_information, settings) {
                Some(item) => return Ok(item),
                None => {
                    current_address += get_sys_info().allocation_granularity as usize;
                }
            };
        }
    }

    Err(BufferAllocationError::new(
        *settings,
        "Failed to allocate buffer on Windows",
    ))
}

fn try_allocate_buffer<T: Kernel32>(
    k32: &T,
    page_info: &mut MEMORY_BASIC_INFORMATION,
    settings: &BufferAllocatorSettings,
) -> Option<LocatorItem> {
    // Fast return if page is not free.
    if page_info.State != MEM_FREE {
        return None;
    }

    let mut results = [0; 4];
    for addr in get_buffer_pointers_in_page_range(
        page_info,
        settings.size as usize,
        settings.min_address,
        settings.max_address,
        &mut results,
    ) {
        let allocated = k32.virtual_alloc(*addr as *const c_void, settings.size as usize);

        if allocated.is_null() {
            continue;
        }

        // Sanity test just in case.
        if allocated as usize != *addr {
            k32.virtual_free(allocated, settings.size as usize);
            continue;
        }

        return Some(LocatorItem {
            base_address: Unaligned::new(allocated as usize),
            size: settings.size,
            position: 0,
            is_taken: AtomicI32::from(0),
        });
    }

    None
}

fn get_buffer_pointers_in_page_range<'a>(
    page_info: &mut MEMORY_BASIC_INFORMATION,
    buffer_size: usize,
    minimum_ptr: usize,
    maximum_ptr: usize,
    results: &'a mut [usize; 4],
) -> &'a [usize] {
    let page_start = page_info.BaseAddress as usize;
    let page_end = page_info.BaseAddress as usize + page_info.RegionSize;
    let allocation_granularity = get_sys_info().allocation_granularity;

    unsafe {
        get_possible_buffer_addresses(
            minimum_ptr,
            maximum_ptr,
            page_start,
            page_end,
            buffer_size,
            allocation_granularity as usize,
            results,
        )
    }
}
