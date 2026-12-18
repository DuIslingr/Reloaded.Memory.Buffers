extern crate alloc;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicPtr, Ordering};

use crate::structs::internal::LocatorHeader;
use crate::utilities::cached::get_sys_info;

use spin::Mutex;

#[cfg(not(feature = "all_private"))]
use {
    crate::internal::memory_mapped_file::MemoryMappedFile, alloc::boxed::Box, alloc::string::String,
};

#[cfg(unix)]
#[cfg(not(feature = "all_private"))]
use {
    super::memory_mapped_file_unix::base_dir,
    crate::internal::memory_mapped_file_unix::{
        lock_state, DirectoryLock, LockState, UnixMemoryMappedFile,
    },
};

#[cfg(target_os = "windows")]
#[cfg(not(feature = "all_private"))]
use crate::internal::memory_mapped_file_windows::WindowsMemoryMappedFile;

pub struct LocatorHeaderFinder {}

/// Address of the first locator. Read without the lock on the fast path, so it is only stored
/// (with release ordering) once the header is ready.
static LOCATOR_HEADER_ADDRESS: AtomicPtr<LocatorHeader> = AtomicPtr::new(null_mut());

/// Only accessed while holding [`GLOBAL_LOCK`].
#[cfg(not(feature = "all_private"))]
static mut MMF: Option<Box<dyn MemoryMappedFile>> = None;

static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

/// Makes [`LocatorHeaderFinder::locator_name`] act as if the process start time could not be read.
#[cfg(test)]
#[cfg(unix)]
#[cfg(not(any(target_os = "android", feature = "all_private")))]
static NO_START_TIME_FOR_TEST: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// How long to wait for another library instance to finish initialising a locator it created,
/// in sleeps of about a millisecond (after a few plain yields).
#[cfg(not(feature = "all_private"))]
const INITIALISATION_WAIT_ATTEMPTS: u32 = 5000;

#[cfg(test)]
std::thread_local! {
    /// The reason the locator was last found by this thread. Kept per thread so that tests calling
    /// `find` from several threads at once do not race on it.
    static LAST_FIND_REASON: core::cell::Cell<FindReason> =
        const { core::cell::Cell::new(FindReason::Cached) };
}

impl LocatorHeaderFinder {
    pub unsafe fn find() -> Result<*mut LocatorHeader, &'static str> {
        #[cfg(test)]
        LocatorHeaderFinder::set_last_find_reason(FindReason::Cached);

        // If in cache, return the cached address.
        let cached = LOCATOR_HEADER_ADDRESS.load(Ordering::Acquire);
        if !cached.is_null() {
            return Ok(cached);
        }

        // Lock initial acquisiton. This is so we don't create two buffers at once.
        let _unused = GLOBAL_LOCK.lock();

        // Another thread may have finished while we waited for the lock.
        let cached = LOCATOR_HEADER_ADDRESS.load(Ordering::Acquire);
        if !cached.is_null() {
            return Ok(cached);
        }

        #[cfg(any(target_os = "android", feature = "all_private"))]
        return init_locatorheader_memorymappedfiles_unsupported();

        #[cfg(not(any(target_os = "android", feature = "all_private")))]
        return init_locatorheader_standard(); // OSes with unsupported Memory Mapped Files
    }

    /// Name of this process's locator.
    ///
    /// On Unix the name also holds the process start time (see
    /// [`process_start_time`](crate::internal::memory_mapped_file_unix::process_start_time)), so
    /// a locator left by an earlier process with the same PID is never opened, even while a child
    /// it forked keeps that locator's file locked. The C# library builds the same name.
    ///
    /// Returns `None` on Unix where the start time can't be read: a name with only the PID could
    /// belong to such an earlier process, so no shared locator is used then.
    #[cfg(not(feature = "all_private"))]
    pub(crate) fn locator_name() -> Option<String> {
        // no_std
        // Older Rust releases opened the original Windows name and laid out locator items
        // differently, so Windows uses a new name to keep them away from this layout. (The per-user
        // directory does the same on Linux and macOS.)
        #[cfg(target_os = "windows")]
        let mut name = String::from("/Reloaded.Memory.Buffers.MemoryBuffer.v2, PID ");
        #[cfg(not(target_os = "windows"))]
        let mut name = String::from("/Reloaded.Memory.Buffers.MemoryBuffer, PID ");
        let mut buffer = itoa::Buffer::new();
        name.push_str(buffer.format(get_sys_info().this_process_id));

        #[cfg(unix)]
        {
            #[cfg(test)]
            #[cfg(not(target_os = "android"))]
            if NO_START_TIME_FOR_TEST.load(Ordering::Relaxed) {
                return None;
            }

            let start_time = crate::internal::memory_mapped_file_unix::process_start_time()?;
            name.push_str(", Start ");
            name.push_str(buffer.format(start_time));
        }

        Some(name)
    }

    #[cfg_attr(feature = "size_opt", optimize(size))]
    #[cfg(not(feature = "all_private"))]
    fn open_or_create_memory_mapped_file(
        name: &str,
    ) -> Result<Box<dyn MemoryMappedFile>, &'static str> {
        let sys_info = get_sys_info();

        #[cfg(target_os = "windows")]
        return Ok(Box::new(WindowsMemoryMappedFile::new(
            name,
            sys_info.allocation_granularity as usize,
        )?));

        #[cfg(unix)]
        return Ok(Box::new(UnixMemoryMappedFile::new(
            name,
            sys_info.allocation_granularity as usize,
        )?));
    }

    #[cfg(test)]
    pub(crate) unsafe fn reset() {
        LOCATOR_HEADER_ADDRESS.store(null_mut(), Ordering::Release);

        #[cfg(not(feature = "all_private"))]
        {
            MMF = None;
        }
    }

    #[cfg(test)]
    fn set_last_find_reason(reason: FindReason) {
        LAST_FIND_REASON.with(|x| x.set(reason));
    }

    /// The reason the locator was last found by the calling thread.
    #[cfg(test)]
    pub(crate) fn last_find_reason() -> FindReason {
        LAST_FIND_REASON.with(|x| x.get())
    }

    /// Serialises tests that use the process-wide locator. Some of them reset it, which unmaps the
    /// header other tests are still using, so they can't run in parallel with each other.
    #[cfg(test)]
    pub(crate) fn lock_for_test() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(unix)]
    #[cfg(not(feature = "all_private"))]
    fn cleanup() {
        Self::cleanup_directory(&base_dir());
    }

    /// Removes locator files in `directory` that no library instance holds open any more, i.e. that
    /// were left behind by processes that exited without removing them.
    ///
    /// Runs under the directory lock that creation takes too, so a file can't be replaced by a new
    /// locator between the check and its removal.
    #[cfg(unix)]
    #[cfg(not(feature = "all_private"))]
    fn cleanup_directory(directory: &str) {
        use alloc::ffi::CString;
        use core::ffi::CStr;
        use libc::{opendir, readdir};

        const MEMORY_MAPPED_FILE_PREFIX: &str = "Reloaded.Memory.Buffers.MemoryBuffer, PID ";

        let Ok(c_mmf_directory) = CString::new(directory) else {
            return;
        };
        let Ok(_lock) = (unsafe { DirectoryLock::acquire(directory) }) else {
            return;
        };
        let dir = unsafe { opendir(c_mmf_directory.as_ptr()) };

        if dir.is_null() {
            return;
        }

        loop {
            let entry_ptr = unsafe { readdir(dir) };
            if entry_ptr.is_null() {
                break;
            }

            let entry = unsafe { &*entry_ptr };
            let file_name_cstr = unsafe { CStr::from_ptr(entry.d_name.as_ptr()) };
            let file_name = match file_name_cstr.to_str() {
                Ok(str) => str,
                Err(_) => continue,
            };

            if !file_name.starts_with(MEMORY_MAPPED_FILE_PREFIX) {
                continue;
            }

            // The name is relative to the directory being scanned, not to the current directory.
            let mut path = String::with_capacity(directory.len() + 1 + file_name.len());
            path.push_str(directory);
            path.push('/');
            path.push_str(file_name);
            let Ok(c_path) = CString::new(path) else {
                continue;
            };

            unsafe {
                let fd = libc::open(
                    c_path.as_ptr(),
                    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                );
                if fd == -1 {
                    continue;
                }

                // Every creator keeps a lock on its file until it removes it, so an unlocked file
                // belongs to a process that has exited, even if its PID has been reused since.
                // A file whose lock can't be checked is kept.
                if lock_state(fd) == LockState::Abandoned {
                    libc::unlink(c_path.as_ptr());
                }

                libc::close(fd);
            }
        }

        unsafe { libc::closedir(dir) };
    }
}

#[cfg(not(feature = "all_private"))]
unsafe fn init_locatorheader_standard() -> Result<*mut LocatorHeader, &'static str> {
    // Without a name that only this run of the process uses, keep the locator private to this
    // library instance rather than risk opening one left behind by an earlier process.
    let Some(name) = LocatorHeaderFinder::locator_name() else {
        #[cfg(unix)]
        return init_locatorheader_memorymappedfiles_unsupported();
        #[cfg(not(unix))]
        return Err("Failed to name the shared buffer locator.");
    };

    let mmf = LocatorHeaderFinder::open_or_create_memory_mapped_file(&name)?;

    // If the MMF previously existed, we need to read the real address from
    // the header, then close our mapping.
    if mmf.already_existed() {
        let header = wait_for_initialised_header(mmf.data() as *mut LocatorHeader);
        drop(mmf);
        let header = header?;
        LOCATOR_HEADER_ADDRESS.store(header, Ordering::Release);

        #[cfg(test)]
        LocatorHeaderFinder::set_last_find_reason(FindReason::PreviouslyExisted);

        return Ok(header);
    }

    // Otherwise, we got a new MMF going, keep it alive forever.
    let header = mmf.data() as *mut LocatorHeader;

    // Code buffers can only go after the header if the mapping is executable. (On macOS on Apple
    // Silicon the space after it holds more headers instead.)
    let length = if mmf.executable() || cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        mmf.length()
    } else {
        crate::structs::internal::locator_header::LENGTH
    };
    (*header).initialize(length);
    MMF = Some(mmf);
    LOCATOR_HEADER_ADDRESS.store(header, Ordering::Release);

    // Initialise first: other instances wait on the header while this runs.
    #[cfg(unix)]
    LocatorHeaderFinder::cleanup();

    #[cfg(test)]
    LocatorHeaderFinder::set_last_find_reason(FindReason::Created);
    Ok(header)
}

/// Waits for the library instance that created the shared mapping to finish initialising it, and
/// returns the address of the header in that instance's view.
///
/// The mapping starts zeroed and [`LocatorHeader::initialize`] writes `this_address` last, so a
/// non-null value means the header is ready.
#[cfg(not(feature = "all_private"))]
unsafe fn wait_for_initialised_header(
    mapped: *mut LocatorHeader,
) -> Result<*mut LocatorHeader, &'static str> {
    for attempt in 0..INITIALISATION_WAIT_ATTEMPTS {
        let address = (*mapped).this_address.load(Ordering::Acquire);
        if !address.is_null() {
            return Ok(address);
        }

        if attempt < 16 {
            yield_thread();
        } else {
            sleep_a_millisecond();
        }
    }

    // The creator may have finished during the last sleep.
    let address = (*mapped).this_address.load(Ordering::Acquire);
    if !address.is_null() {
        return Ok(address);
    }

    Err("Timed out waiting for another instance of Reloaded.Memory.Buffers to initialise the shared buffer locator.")
}

#[cfg(not(feature = "all_private"))]
fn yield_thread() {
    #[cfg(unix)]
    unsafe {
        libc::sched_yield();
    }

    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Threading::SwitchToThread();
    }
}

#[cfg(not(feature = "all_private"))]
fn sleep_a_millisecond() {
    #[cfg(unix)]
    unsafe {
        libc::usleep(1000);
    }

    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Threading::Sleep(1);
    }
}

/// Allocates a locator private to this library instance. Used where memory mapped files are not
/// supported, and on Unix where the locator can't be given a name unique to this process run.
#[cfg(any(unix, feature = "all_private"))]
unsafe fn init_locatorheader_memorymappedfiles_unsupported(
) -> Result<*mut LocatorHeader, &'static str> {
    use crate::{internal::buffer_allocator::allocate, structs::params::BufferAllocatorSettings};

    let sys_info = get_sys_info();
    let mut settings = BufferAllocatorSettings {
        min_address: 0,
        max_address: sys_info.max_address,
        size: sys_info.allocation_granularity as u32,
        target_process_id: sys_info.this_process_id,
        retry_count: 8,
        brute_force: true,
    };

    // This call is slow but saves on code space. Also handles case of
    // using part of the allocation as buffers well.
    let allocation =
        allocate(&mut settings).map_err(|_| "Failed to allocate memory for the buffer locator.")?;
    let header = allocation.base_address.value as *mut LocatorHeader;
    (*header).initialize(allocation.size as usize);
    LOCATOR_HEADER_ADDRESS.store(header, Ordering::Release);

    #[cfg(test)]
    LocatorHeaderFinder::set_last_find_reason(FindReason::Created);
    Ok(header)
}

#[cfg(test)]
#[derive(Debug, PartialEq, Copy, Clone)]
pub(crate) enum FindReason {
    Cached,
    #[cfg(not(feature = "all_private"))]
    PreviouslyExisted,
    Created,
}

#[cfg(test)]
mod tests {
    use super::FindReason;
    use super::LocatorHeaderFinder;
    use crate::structs::internal::locator_header::LENGTH_OF_PREALLOCATED_CHUNKS;
    use crate::structs::internal::LocatorHeader;
    use crate::utilities::cached::get_sys_info;
    use core::sync::atomic::Ordering;

    #[test]
    #[cfg(not(target_os = "android"))]
    #[cfg(not(feature = "all_private"))]
    fn find_should_return_address_when_previously_exists() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();

            // Another library instance created and initialised the locator.
            let name = LocatorHeaderFinder::locator_name().unwrap();
            let map = LocatorHeaderFinder::open_or_create_memory_mapped_file(&name).unwrap();
            assert!(!map.already_existed());
            let header = map.data() as *mut LocatorHeader;
            (*header).initialize(map.length());

            let address = LocatorHeaderFinder::find().unwrap();
            assert_eq!(LocatorHeaderFinder::last_find_reason(), FindReason::PreviouslyExisted);
            assert_eq!(address, header);
            LocatorHeaderFinder::reset();
        }
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    #[cfg(not(feature = "all_private"))]
    fn find_should_wait_for_the_creator_to_finish_initialising() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();

            // Another library instance created the locator but has not initialised it yet.
            let name = LocatorHeaderFinder::locator_name().unwrap();
            let map = LocatorHeaderFinder::open_or_create_memory_mapped_file(&name).unwrap();
            let header = map.data() as usize;
            let length = map.length();
            let creator = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                (*(header as *mut LocatorHeader)).initialize(length);
            });

            let address = LocatorHeaderFinder::find().unwrap();
            creator.join().unwrap();
            assert_eq!(LocatorHeaderFinder::last_find_reason(), FindReason::PreviouslyExisted);
            assert_eq!(address as usize, header);
            LocatorHeaderFinder::reset();
        }
    }

    #[test]
    fn find_should_return_address_when_created() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();

            let address = LocatorHeaderFinder::find().unwrap();
            assert!(!address.is_null());

            assert_eq!(LocatorHeaderFinder::last_find_reason(), FindReason::Created);
            assert_eq!((*address).this_address.load(Ordering::Acquire), address);
        }
    }

    #[test]
    fn find_should_return_cached_address_when_called_twice() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();

            let first_address = LocatorHeaderFinder::find().unwrap();
            let first_reason = LocatorHeaderFinder::last_find_reason();

            let second_address = LocatorHeaderFinder::find().unwrap();
            let second_reason = LocatorHeaderFinder::last_find_reason();

            assert!(!first_address.is_null());
            assert_eq!(first_reason, FindReason::Created);

            assert!(!second_address.is_null());
            assert_eq!(second_reason, FindReason::Cached);

            assert_eq!(first_address, second_address);
        }
    }

    #[test]
    fn find_should_create_one_locator_for_concurrent_callers() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();
        }

        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| unsafe { LocatorHeaderFinder::find().unwrap() as usize })
            })
            .collect();
        let addresses: Vec<_> = threads.into_iter().map(|x| x.join().unwrap()).collect();
        assert!(addresses.iter().all(|&x| x == addresses[0]));
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[cfg(not(feature = "all_private"))]
    fn find_should_ignore_a_locked_locator_from_an_earlier_process_with_our_pid() {
        use crate::internal::memory_mapped_file_unix::{base_dir, process_start_time};
        use std::os::unix::io::AsRawFd;

        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe { LocatorHeaderFinder::reset() };

        // The name carries our start time, so an earlier process with our PID used another name.
        let start_time = process_start_time().unwrap();
        let name = LocatorHeaderFinder::locator_name().unwrap();
        assert!(name.ends_with(&format!(", Start {}", start_time)));

        // That process's locator, still locked by a child it forked before exiting, and pointing
        // into the exited process.
        unsafe { LocatorHeaderFinder::find().unwrap() }; // creates the directory
        unsafe { LocatorHeaderFinder::reset() };
        let stale_path = format!(
            "{}/Reloaded.Memory.Buffers.MemoryBuffer, PID {}, Start {}",
            base_dir(),
            get_sys_info().this_process_id,
            start_time.wrapping_sub(1)
        );
        let mut contents = vec![0u8; get_sys_info().allocation_granularity as usize];
        contents[..core::mem::size_of::<usize>()].copy_from_slice(&0x1234usize.to_ne_bytes());
        std::fs::write(&stale_path, &contents).unwrap();
        let child = std::fs::File::open(&stale_path).unwrap();
        assert_eq!(unsafe { libc::flock(child.as_raw_fd(), libc::LOCK_SH) }, 0);

        let address = unsafe { LocatorHeaderFinder::find().unwrap() };
        assert_eq!(LocatorHeaderFinder::last_find_reason(), FindReason::Created);
        assert_ne!(address as usize, 0x1234);

        drop(child);
        std::fs::remove_file(&stale_path).unwrap();
        unsafe { LocatorHeaderFinder::reset() };
    }

    #[test]
    #[cfg(unix)]
    #[cfg(not(any(target_os = "android", feature = "all_private")))]
    fn find_should_keep_the_locator_private_without_a_start_time() {
        use crate::internal::memory_mapped_file_unix::base_dir;
        use std::os::unix::io::AsRawFd;

        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe { LocatorHeaderFinder::reset() };
        let pid = get_sys_info().this_process_id;

        // An earlier process with our PID that couldn't read its start time either left its
        // locator under the PID-only name, still locked by a child it forked, and pointing into
        // the exited process.
        unsafe { LocatorHeaderFinder::find().unwrap() }; // creates the directory
        unsafe { LocatorHeaderFinder::reset() };
        let stale_path = format!(
            "{}/Reloaded.Memory.Buffers.MemoryBuffer, PID {}",
            base_dir(),
            pid
        );
        let mut contents = vec![0u8; get_sys_info().allocation_granularity as usize];
        contents[..core::mem::size_of::<usize>()].copy_from_slice(&0x1234usize.to_ne_bytes());
        std::fs::write(&stale_path, &contents).unwrap();
        let child = std::fs::File::open(&stale_path).unwrap();
        assert_eq!(unsafe { libc::flock(child.as_raw_fd(), libc::LOCK_SH) }, 0);

        super::NO_START_TIME_FOR_TEST.store(true, Ordering::Relaxed);
        let address = unsafe { LocatorHeaderFinder::find() };
        super::NO_START_TIME_FOR_TEST.store(false, Ordering::Relaxed);
        let address = address.unwrap();

        // A private locator: usable, not the stale one, and no shared locator file for us.
        assert_eq!(LocatorHeaderFinder::last_find_reason(), FindReason::Created);
        assert_ne!(address as usize, 0x1234);
        assert_eq!(
            unsafe { (*address).this_address.load(Ordering::Acquire) },
            address
        );
        let own_prefix = format!("Reloaded.Memory.Buffers.MemoryBuffer, PID {}, ", pid);
        assert!(!std::fs::read_dir(base_dir()).unwrap().any(|x| x
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(&own_prefix)));
        assert_eq!(
            std::fs::read(&stale_path).unwrap()[..core::mem::size_of::<usize>()],
            0x1234usize.to_ne_bytes()
        );

        drop(child);
        std::fs::remove_file(&stale_path).unwrap();
        unsafe { LocatorHeaderFinder::reset() };
    }

    #[test]
    #[cfg(unix)]
    #[cfg(not(feature = "all_private"))]
    fn cleanup_removes_abandoned_files_from_the_scanned_directory() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        use std::os::unix::io::AsRawFd;

        let directory = std::env::temp_dir().join(format!(
            "reloaded-buffers-cleanup-test-{}",
            get_sys_info().this_process_id
        ));
        std::fs::create_dir_all(&directory).unwrap();

        // A file whose creator has exited (or whose PID now belongs to another process), and one
        // whose creator still holds it open and locked.
        let prefix = "Reloaded.Memory.Buffers.MemoryBuffer, PID ";
        let abandoned_file = directory.join(format!("{}{}", prefix, 1));
        let live_file = directory.join(format!("{}{}", prefix, get_sys_info().this_process_id));
        std::fs::write(&abandoned_file, []).unwrap();
        std::fs::write(&live_file, []).unwrap();
        let live = std::fs::File::open(&live_file).unwrap();
        assert_eq!(unsafe { libc::flock(live.as_raw_fd(), libc::LOCK_SH) }, 0);

        LocatorHeaderFinder::cleanup_directory(directory.to_str().unwrap());

        assert!(!abandoned_file.exists());
        assert!(live_file.exists());
        drop(live);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    // This is a placeholder test to test initialization. It's not a 1:1
    // translation of the C# test because Rust memory management is
    // different, so you'll need to adjust it to match your requirements.
    #[test]
    fn find_should_initialize_correctly_when_created() {
        let _guard = LocatorHeaderFinder::lock_for_test();
        unsafe {
            LocatorHeaderFinder::reset();

            let address = LocatorHeaderFinder::find().unwrap();
            assert!(!address.is_null());

            let header = &*address;
            let expected_num_items = ((get_sys_info().allocation_granularity
                - std::mem::size_of::<LocatorHeader>() as i32)
                as f64
                / LENGTH_OF_PREALLOCATED_CHUNKS as f64)
                .round() as u8;

            assert_eq!(header.num_items(), expected_num_items);

            for i in 0..header.num_items() {
                let item = header.get_item(i as usize);
                assert_eq!((*item).position, 0);

                let base_address = (*item).base_address.value;
                assert_ne!(0, base_address);
                assert!((*item).size > 0);
            }
        }
    }
}
