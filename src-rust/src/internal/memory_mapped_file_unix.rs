extern crate alloc;

use alloc::ffi::CString;
use core::ffi::CStr;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

#[cfg(not(feature = "std"))]
use alloc::string::String;

use errno::errno;
use libc::{
    c_int, c_uint, c_void, chmod, close, flock, fstat, ftruncate, getuid, lstat, mkdir, mmap,
    munmap, off_t, open, stat, unlink, EEXIST, EINTR, ENOENT, LOCK_EX, LOCK_NB, LOCK_SH,
    MAP_SHARED, O_CLOEXEC, O_CREAT, O_EXCL, O_NOFOLLOW, O_RDONLY, O_RDWR, PROT_READ, PROT_WRITE,
    S_IFDIR, S_IFMT, S_IFREG, S_IRWXU,
};

use crate::internal::memory_mapped_file::MemoryMappedFile;

/// How many times to retry when the locator file disappears between the exclusive create and the
/// open, or turns out to be stale.
const MAX_OPEN_ATTEMPTS: usize = 4;

/// Directory holding the per-process locator files: `/tmp/.reloaded-<uid>/memory.buffers`.
///
/// The `.reloaded-<uid>` directory is private to the current user (mode 0700), so other users
/// cannot plant or replace a locator that this process would then trust. The C# library uses the
/// same directory, so both implementations find each other's locators.
#[cfg(not(target_os = "android"))]
pub fn base_dir() -> String {
    let mut buffer = itoa::Buffer::new();
    let mut dir = String::from("/tmp/.reloaded-");
    dir.push_str(buffer.format(unsafe { getuid() }));
    dir.push_str("/memory.buffers");
    dir
}

/// Directory holding the per-process locator files.
#[cfg(target_os = "android")] // needs storage permission, no idea if it will even allow it though
pub fn base_dir() -> String {
    String::from("/sdcard/.reloaded/memory.buffers")
}

pub struct UnixMemoryMappedFile {
    pub file_descriptor: i32,
    pub already_existed: bool,
    pub data: *mut u8,
    pub length: usize,
    pub file_path: CString,
    /// True if the mapping could be made executable, so code can be written past the header.
    pub executable: bool,
}

impl UnixMemoryMappedFile {
    /// Opens the locator file `name` (which starts with `/`) in [`base_dir`], creating it if needed,
    /// and maps `length` bytes of it.
    ///
    /// Creation is exclusive (`O_EXCL`), so exactly one library instance becomes the creator
    /// (`already_existed` is false). The creator holds a shared `flock` on the file for as long as it
    /// keeps it open; a file nobody holds a lock on was left behind by a process that has exited,
    /// and is removed and created again. These steps run under an exclusive `flock` on [`base_dir`],
    /// which the C# library takes too, so two library instances cannot both decide a file is stale
    /// and replace it, and cleanup cannot remove a file that was just created.
    pub fn new(name: &str, length: usize) -> Result<UnixMemoryMappedFile, &'static str> {
        let mut path = base_dir();
        unsafe { ensure_private_directory(&path)? };
        let directory_lock = unsafe { DirectoryLock::acquire(&path)? };
        path.push_str(name);

        let file_path = CString::new(path).map_err(|_| "Invalid locator file name.")?;
        let (file_descriptor, already_existed) = unsafe { open_or_create(&file_path)? };
        drop(directory_lock);

        match unsafe { map_file(file_descriptor, length) } {
            Ok((data, executable)) => Ok(UnixMemoryMappedFile {
                file_descriptor,
                already_existed,
                data,
                length,
                file_path,
                executable,
            }),
            Err(error) => {
                // Release what was opened, and remove the file if we created it, so it is not left
                // uninitialised for later lookups.
                unsafe {
                    close(file_descriptor);
                    if !already_existed {
                        unlink(file_path.as_ptr());
                    }
                }

                Err(error)
            }
        }
    }
}

/// Exclusive `flock` on the locator directory, released when dropped.
///
/// Held while locator files are classified, removed and created, and while stale files are cleaned
/// up; the C# library locks the same directory for the same steps.
pub(crate) struct DirectoryLock(c_int);

impl DirectoryLock {
    pub(crate) unsafe fn acquire(directory: &str) -> Result<DirectoryLock, &'static str> {
        let c_directory = CString::new(directory).map_err(|_| "Invalid locator directory.")?;
        let fd = open(c_directory.as_ptr(), O_RDONLY | O_CLOEXEC);
        if fd == -1 {
            return Err("Failed to open the locator directory.");
        }

        while flock(fd, LOCK_EX) != 0 {
            if errno().0 != EINTR {
                close(fd);
                return Err("Failed to lock the locator directory.");
            }
        }

        Ok(DirectoryLock(fd))
    }
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        unsafe { close(self.0) };
    }
}

/// Opens `path`, creating it exclusively if it does not exist. Call with the [`DirectoryLock`]
/// held.
///
/// Returns the descriptor and whether the file already existed.
unsafe fn open_or_create(path: &CStr) -> Result<(c_int, bool), &'static str> {
    for _ in 0..MAX_OPEN_ATTEMPTS {
        let fd = open(
            path.as_ptr(),
            O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC,
            S_IRWXU as c_uint,
        );
        if fd != -1 {
            // Marks the file as in use for as long as this descriptor stays open.
            if flock(fd, LOCK_SH) != 0 {
                close(fd);
                unlink(path.as_ptr());
                return Err("Failed to lock the shared memory file.");
            }

            return Ok((fd, false));
        }

        if errno().0 != EEXIST {
            return Err("Failed to create the shared memory file.");
        }

        let fd = open(path.as_ptr(), O_RDWR | O_CLOEXEC | O_NOFOLLOW);
        if fd == -1 {
            if errno().0 == ENOENT {
                // Removed between the two calls; try creating it again.
                continue;
            }

            return Err("Failed to open the shared memory file.");
        }

        // A file we did not create, or one whose creator has exited (for example an earlier
        // process with our PID, whose header points into that process), is replaced.
        if is_owned_by_us(fd, S_IFREG) && !is_abandoned(fd) {
            return Ok((fd, true));
        }

        close(fd);
        unlink(path.as_ptr());
    }

    Err("Failed to open or create the shared memory file.")
}

/// Returns true if no other open descriptor holds a lock on the file, i.e. the library instance
/// that created it has closed it or exited. Call with the [`DirectoryLock`] held.
pub(crate) unsafe fn is_abandoned(fd: c_int) -> bool {
    // Errors other than "locked" (e.g. a file system without flock) keep the file.
    flock(fd, LOCK_EX | LOCK_NB) == 0
}

/// Returns true if the open file is of type `file_type` (`S_IFREG`, `S_IFDIR`) and owned by the
/// current user.
unsafe fn is_owned_by_us(fd: c_int, file_type: libc::mode_t) -> bool {
    let mut file_info = MaybeUninit::<stat>::uninit();
    if fstat(fd, file_info.as_mut_ptr()) != 0 {
        return false;
    }

    let file_info = file_info.assume_init();
    file_info.st_mode & S_IFMT == file_type && file_info.st_uid == getuid()
}

/// Maps `length` bytes of the file, first growing it to that length if needed.
///
/// Returns the mapping and whether it is executable. It is mapped read/write/execute so that the
/// space after the header can hold code buffers; where that is not allowed (e.g. `/tmp` mounted
/// `noexec`), it is mapped read/write and the caller must keep code out of it.
unsafe fn map_file(fd: c_int, length: usize) -> Result<(*mut u8, bool), &'static str> {
    // A creator that has not resized the file yet leaves it shorter than the mapping, and touching
    // a mapped page past the end of the file raises SIGBUS. Resizing to the same length is harmless
    // for both sides.
    let mut file_info = MaybeUninit::<stat>::uninit();
    if fstat(fd, file_info.as_mut_ptr()) != 0 {
        return Err("Failed to query the shared memory file.");
    }

    if (file_info.assume_init().st_size as u64) < length as u64
        && ftruncate(fd, length as off_t) != 0
    {
        return Err("Failed to resize the shared memory file.");
    }

    // macOS on Apple Silicon enforces W^X, so the header there is never mapped executable and the
    // space after it holds more headers instead of buffers.
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        let data = mmap(
            null_mut::<c_void>(),
            length,
            PROT_READ | PROT_WRITE | libc::PROT_EXEC,
            MAP_SHARED,
            fd,
            0,
        );

        if data != libc::MAP_FAILED {
            return Ok((data as *mut u8, true));
        }
    }

    let data = mmap(
        null_mut::<c_void>(),
        length,
        PROT_READ | PROT_WRITE,
        MAP_SHARED,
        fd,
        0,
    );

    if data == libc::MAP_FAILED {
        return Err("Failed to mmap shared memory file.");
    }

    Ok((data as *mut u8, false))
}

/// Creates the per-user directory (mode 0700) if needed and makes sure it belongs to the current
/// user before anything inside it is trusted, then creates `base_dir` inside it.
unsafe fn ensure_private_directory(base_dir: &str) -> Result<(), &'static str> {
    let user_dir = match base_dir.rfind('/') {
        Some(index) => &base_dir[..index],
        None => return Err("Invalid locator directory."),
    };

    let c_user_dir = CString::new(user_dir).map_err(|_| "Invalid locator directory.")?;
    if mkdir(c_user_dir.as_ptr(), S_IRWXU) != 0 {
        if errno().0 != EEXIST {
            return Err("Failed to create the locator directory.");
        }

        // lstat does not follow symlinks, so a symlink planted in its place is rejected too.
        let mut dir_info = MaybeUninit::<stat>::uninit();
        if lstat(c_user_dir.as_ptr(), dir_info.as_mut_ptr()) != 0 {
            return Err("Failed to query the locator directory.");
        }

        let dir_info = dir_info.assume_init();
        if dir_info.st_mode & S_IFMT != S_IFDIR || dir_info.st_uid != getuid() {
            return Err("The locator directory is not a directory owned by the current user.");
        }

        // Fix up the mode in case it was created with a looser one.
        if chmod(c_user_dir.as_ptr(), S_IRWXU) != 0 {
            return Err("Failed to restrict permissions of the locator directory.");
        }
    }

    // The per-user directory may have been writable by others before the chmod above, so check
    // an existing locator directory too; locator files are checked when they are opened.
    let c_base_dir = CString::new(base_dir).map_err(|_| "Invalid locator directory.")?;
    if mkdir(c_base_dir.as_ptr(), S_IRWXU) != 0 {
        if errno().0 != EEXIST {
            return Err("Failed to create the locator directory.");
        }

        let mut dir_info = MaybeUninit::<stat>::uninit();
        if lstat(c_base_dir.as_ptr(), dir_info.as_mut_ptr()) != 0 {
            return Err("Failed to query the locator directory.");
        }

        let dir_info = dir_info.assume_init();
        if dir_info.st_mode & S_IFMT != S_IFDIR || dir_info.st_uid != getuid() {
            return Err("The locator directory is not a directory owned by the current user.");
        }

        if dir_info.st_mode & 0o077 != 0 && chmod(c_base_dir.as_ptr(), S_IRWXU) != 0 {
            return Err("Failed to restrict permissions of the locator directory.");
        }
    }

    Ok(())
}

// Implement Dispose
impl Drop for UnixMemoryMappedFile {
    fn drop(&mut self) {
        let _ = unsafe { munmap(self.data as *mut c_void, self.length) };

        // Remove the file while still holding its lock, so nothing can replace it with a new
        // locator in between and have that one removed instead.
        if !self.already_existed {
            unsafe {
                unlink(self.file_path.as_ptr());
            }
        }

        unsafe { close(self.file_descriptor) };
    }
}

impl MemoryMappedFile for UnixMemoryMappedFile {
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
        self.executable
    }
}

#[cfg(test)]
#[cfg(not(target_os = "android"))]
mod tests {
    use super::*;
    use crate::utilities::cached::get_sys_info;
    use std::fs::{self, File};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;
    use std::sync::{Arc, Barrier};

    fn test_file_name(test: &str) -> String {
        format!("/{} PID {}", test, get_sys_info().this_process_id)
    }

    fn test_file_path(name: &str) -> String {
        format!("{}{}", base_dir(), name)
    }

    #[test]
    fn test_memory_mapped_file_creation() {
        // Let's create a memory mapped file with a specific size.
        let file_name = format!(
            "/Reloaded.Memory.Buffers.MemoryBuffer.Test, PID {}",
            get_sys_info().this_process_id
        );
        let file_length = get_sys_info().allocation_granularity as usize;
        let mmf = UnixMemoryMappedFile::new(&file_name, file_length).unwrap();

        assert!(!mmf.already_existed);
        assert_eq!(mmf.length, file_length);

        // Assert the file can be opened again (i.e., it exists)
        let mmf_existing = UnixMemoryMappedFile::new(&file_name, file_length).unwrap();
        assert!(mmf_existing.already_existed);
    }

    #[test]
    fn test_memory_mapped_file_data() {
        let file_name = format!(
            "/test_memory_mapped_file_data PID {}",
            get_sys_info().this_process_id
        );

        let file_length = get_sys_info().allocation_granularity as usize;
        println!("file_length: {:?}", file_length);
        let mmf = UnixMemoryMappedFile::new(&file_name, file_length).unwrap();

        // Let's test we can read and write to the data.
        unsafe {
            let data_ptr = mmf.data();
            assert_ne!(data_ptr, std::ptr::null_mut::<u8>());
            println!("data_ptr: {:?}", data_ptr);

            // Write a value
            *data_ptr = 123;

            // Read it back
            assert_eq!(*data_ptr, 123);
        }
    }

    #[test]
    fn base_dir_is_per_user() {
        let expected = format!("/tmp/.reloaded-{}/memory.buffers", unsafe { getuid() });
        assert_eq!(base_dir(), expected);
    }

    #[test]
    fn user_directory_is_private() {
        let name = test_file_name("user_directory_is_private");
        let user_dir = base_dir().rsplit_once('/').unwrap().0.to_string();

        // Loosen the mode as if an older version had created the directory.
        let _ = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        fs::set_permissions(&user_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let _mmf = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        let mode = fs::metadata(&user_dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn only_one_concurrent_opener_creates_the_file() {
        const THREADS: usize = 8;
        let name = test_file_name("only_one_concurrent_opener_creates_the_file");
        let start = Arc::new(Barrier::new(THREADS));
        let opened = Arc::new(Barrier::new(THREADS));

        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                let name = name.clone();
                let start = start.clone();
                let opened = opened.clone();
                std::thread::spawn(move || {
                    start.wait();
                    let mmf = UnixMemoryMappedFile::new(&name, 4096);

                    // Keep every mapping alive until all are open, so the creator does not remove
                    // the file early. Wait even if opening failed, so the other workers don't block
                    // forever and the error is reported below.
                    opened.wait();
                    mmf.map(|mmf| !mmf.already_existed)
                })
            })
            .collect();

        let creators = threads
            .into_iter()
            .map(|x| x.join().unwrap().unwrap())
            .filter(|&created| created)
            .count();
        assert_eq!(creators, 1);
    }

    #[test]
    fn abandoned_file_is_replaced() {
        let name = test_file_name("abandoned_file_is_replaced");
        let path = test_file_path(&name);
        UnixMemoryMappedFile::new(&name, 4096).unwrap(); // creates the directory

        // A file left behind by an earlier process with our PID, holding a header address. No
        // library instance holds it open, so nothing holds a lock on it.
        fs::write(&path, 0x1234usize.to_ne_bytes()).unwrap();

        let mmf = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        assert!(!mmf.already_existed);
        assert_eq!(unsafe { *(mmf.data as *const usize) }, 0);
    }

    #[test]
    fn file_held_by_its_creator_is_joined() {
        let name = test_file_name("file_held_by_its_creator_is_joined");
        let creator = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        unsafe { *(creator.data as *mut usize) = 0x1234 };

        let joiner = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        assert!(joiner.already_existed);
        assert_eq!(unsafe { *(joiner.data as *const usize) }, 0x1234);
    }

    #[test]
    fn short_existing_file_is_grown_before_mapping() {
        let name = test_file_name("short_existing_file_is_grown_before_mapping");
        let path = test_file_path(&name);
        UnixMemoryMappedFile::new(&name, 4096).unwrap(); // creates the directory

        // A creator that has created (and locked) the file but not resized it yet.
        let creator = File::create(&path).unwrap();
        assert_eq!(unsafe { flock(creator.as_raw_fd(), LOCK_SH) }, 0);

        let length = 4096 * 2;
        let mmf = UnixMemoryMappedFile::new(&name, length).unwrap();
        assert!(mmf.already_existed);

        // Reading past the end of the file would raise SIGBUS.
        unsafe { assert_eq!(*mmf.data.add(length - 1), 0) };
        fs::remove_file(&path).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn executable_flag_matches_the_mapping() {
        let name = test_file_name("executable_flag_matches_the_mapping");
        let mmf = UnixMemoryMappedFile::new(&name, 4096).unwrap();

        let address = mmf.data as usize;
        let maps = fs::read_to_string("/proc/self/maps").unwrap();
        let line = maps
            .lines()
            .find(|line| {
                let (range, _) = line.split_once(' ').unwrap();
                let (start, end) = range.split_once('-').unwrap();
                let start = usize::from_str_radix(start, 16).unwrap();
                let end = usize::from_str_radix(end, 16).unwrap();
                (start..end).contains(&address)
            })
            .unwrap();

        let permissions = line.split(' ').nth(1).unwrap();
        assert_eq!(permissions.as_bytes()[2] == b'x', mmf.executable);
    }

    #[test]
    fn dropping_the_creator_removes_the_file() {
        let name = test_file_name("dropping_the_creator_removes_the_file");
        let path = test_file_path(&name);

        let mmf = UnixMemoryMappedFile::new(&name, 4096).unwrap();
        assert!(fs::metadata(&path).is_ok());
        drop(mmf);
        assert!(fs::metadata(&path).is_err());
    }
}
