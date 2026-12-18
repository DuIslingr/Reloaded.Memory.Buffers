# Buffer Locator

!!! info "The buffer locator is a shared region of memory dedicated to storing allocated memory regions within a target process."

## Structure

!!! info "Size: `4096 bytes`, to match OS page size."  

- [Header](#header) (16/24 bytes)  
- [Items[]](#item) (fill until end of buffer)  

!!! note "Atomic access on some platforms requires word alignment, thus this header must be such that items after are aligned."

### Header

!!! note "Size of this header is version dependent. Implementation should not use versions it doesn't recognise."

Size: `16/24 bytes` (Version 0).

- `u32/u64` [This Header Address](#this-header-address)  
- `u32/u64` [Next Locator Ptr](#next-locator-ptr)  
- `u32` [IsLocked](#is-locked)  
- `u3` [Version](#version)  
- `u5` Reserved  
- `u8` [NumItems](#item)
- `u8` Reserved
- `u8` Reserved (C# 3.0.x and older stored NumItems here; current C# mirrors the count into this byte and reads the larger of the two, so older copies in the same process stay consistent)

!!! note "Locks are `u32` because older .NET versions don't support `u8` atomic operations (emitting `cmpxchg` for 1 byte)."

#### This Header Address

!!! note "[This header is allocated using non-persistent Memory Mapped Files](#finding-the-locator-structure)."

Actual address of this header in memory.  
This is the address assigned by the first ever memory mapping of the file.  

For more details, see [Finding the Locator Structure](#finding-the-locator-structure).

#### Next Locator Ptr

!!! info "This is the address of the next locator structure in memory."

i.e. If this is the first locator structure, this will be the address of the second locator structure.  
If this value is non-null, it is assumed that the next locator structure is valid; and the current locator is full.  

#### Is Locked

!!! info "This is a lock, manipulated with `Interlocked.CompareExchange` (x86 `cmpxchg`)."

This lock is taken when the locator is being modified.  
If the lock is taken, the code should re-assert if modifying is still necessary after taking the lock.  

#### Version

!!! info "This stores the version of the buffer in memory."  

Size: `3 bits`, (`0-7`).  

#### Implicit Property: Max Item Count

Max item count is calculated as `(4096 - sizeof(Header)) / sizeof(Item)`.  
Rounded down, of course.  

#### Implicit Property: Is Full

!!! info "In practice for most use cases, this buffer will never be full, but just in case."

This is true when NumItems == [Max Item Count](#implicit-property-max-item-count).

### Item

!!! info "This stores region information about a single buffer."

Size: `16/20 bytes`  

- `u32/u64` Base Address (`u64` if 64-bit process)  
- `u32` IsTaken  
- `u32` Size  
- `u32` Position  

!!! tip "Remaining bytes are calculated by `Size - Position`."  

!!! info "IsTaken is a lock, manipulated with `Interlocked.CompareExchange` (x86 `cmpxchg`). If `IsTaken` is true, skip the current buffer and make another if necessary."

## Finding the Locator Structure

!!! info "The locator structure is always located at the end of the buffer."

Locators are allocated using `Memory Mapped Files`, with predefined name.  
This name is: `/Reloaded.Memory.Buffers.MemoryBuffer, PID {processId}, Start {startTime}` on Linux & OSX, where `{startTime}` identifies this run of the process: on Linux, field 22 (`starttime`, clock ticks since boot) of `/proc/self/stat`, counting fields from the last `)` because the command name may contain spaces; on OSX, `pbi_start_tvsec * 1000000 + pbi_start_tvusec` from `proc_pidinfo(getpid(), PROC_PIDTBSDINFO, ...)`; on FreeBSD (Rust only), `ki_start` (seconds * 1000000 + microseconds) from `sysctl(KERN_PROC_PID)`. All are decimal. Where the start time can't be read, no shared locator is used: the library allocates a locator private to itself, as on Android, because a name without the start time could belong to an earlier process with the same PID. With the start time in the name, a locator left by an earlier process with the same PID is never opened, even while a child that process forked keeps the locator's file (and its lock, see below) open.  
On Windows it is `/Reloaded.Memory.Buffers.MemoryBuffer.v2, PID {processId}`: older Rust releases used the original name with a different [item](#item) layout, so the name was changed to keep them from opening locators in the current layout. (On Linux & OSX, the per-user directory below keeps older releases apart.)  

!!! note "The name starts with a backslash because this is required by some OSes based off of POSIX."

Code below shows basic use of `Memory Mapped Files`:  

=== "C# (Windows)"
    
    ```csharp
    // Create or open the memory-mapped file
    // (Named mappings like this only work on Windows; Linux & OSX use a file, see below.)
    var name = $"/Reloaded.Memory.Buffers.MemoryBuffer.v2, PID {System.Environment.ProcessId}";
    
    MemoryMappedFile mmf;
    bool previouslyExisted = true;
    try { mmf = MemoryMappedFile.OpenExisting(name); }
    catch (FileNotFoundException)
    {
        mmf = MemoryMappedFile.CreateNew(name, allocationGranularity);
        previouslyExisted = false;
    }

    // Access the memory-mapped file
    var view = mmf!.CreateViewAccessor(start, length, MemoryMappedFileAccess.ReadWrite);
    var data = (byte*)view.SafeMemoryMappedViewHandle.DangerousGetHandle();

    // Pointer in `data`.
    ```

=== "C++ (Windows)"

    ```cpp
    #include <windows.h>
    #include <iostream>

    // Note: Untested AI generated code, for reference only.
    // Note: Missing error handling.
    // Construct the name
    bool previouslyExisted = true;
    int pid = GetCurrentProcessId(); // Get current process ID
    char bufferName[256];
    sprintf_s(bufferName, sizeof(bufferName), "/Reloaded.Memory.Buffers.MemoryBuffer.v2, PID %d", pid);

    // Open Memory Mapped File
    HANDLE hMapFile = OpenFileMappingA(
        FILE_MAP_ALL_ACCESS,   // read/write access
        FALSE,                 // do not inherit the name
        bufferName);           // name of mapping object

    if (hMapFile == NULL) {
        // If the file mapping object doesn't exist, create it
        hMapFile = CreateFileMappingA(
            INVALID_HANDLE_VALUE,    // use paging file
            NULL,                    // default security
            PAGE_READWRITE,          // read/write access
            0,                       // max. object size
            allocationGranularity,   // buffer size
            bufferName);             // name of mapping object

        previouslyExisted = false;
    }

    // Map the view
    void* data = MapViewOfFile(
        hMapFile,   // handle to map object
        FILE_MAP_ALL_ACCESS, // read/write permission
        0,
        0,
        allocationGranularity);
    ```

=== "C++ (OSX & LINUX)"

    ```cpp
    // Note: Untested AI generated code (with manual correction), for reference only.
    // This is same as C++ (Linux), except backed by a real file.
    #include <iostream>
    #include <fstream>
    #include <filesystem>
    #include <sys/mman.h>
    #include <fcntl.h>

    // BaseDir = `/tmp/.reloaded-<uid>/memory.buffers` (parent directory created with mode 0700)
    previouslyExisted = true;
    int pid = getpid(); // Get current process ID
    std::string name = "/Reloaded.Memory.Buffers.MemoryBuffer, PID " + std::to_string(pid)
                     + ", Start " + std::to_string(startTime); // startTime: see the name above
    std::string filePath = BaseDir + "/" + name;
    std::filesystem::create_directories(std::filesystem::path(filePath).parent_path());
    previouslyExisted = std::filesystem::exists(filePath);

    fileDescriptor = open(filePath.c_str(), O_RDWR | O_CREAT, S_IRUSR | S_IWUSR);
    if (fileDescriptor < 0)
        throw std::runtime_error("Failed to open or create the file.");

    lseek(fileDescriptor, length - 1, SEEK_SET);
    write(fileDescriptor, "", 1);

    Data = reinterpret_cast<uint8_t*>(mmap(nullptr, length, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_SHARED, fileDescriptor, 0));
    if (Data == MAP_FAILED)
    {
        close(fileDescriptor);
        throw std::runtime_error("Failed to memory map the file.");
    }
    ```

!!! tip "Memory Mapped Files on Windows respect `allocationGranularity` (usually 64KiB) which you can get from `GetSystemInfo`."

!!! tip "Register the remainder of that (usually 64K) buffer after header as first [Items](#item) in the locator."

!!! tip "On Linux & OSX we bind to real files; we use directory `/tmp/.reloaded-<uid>/memory.buffers` for this (`<uid>` is the numeric user id; the `.reloaded-<uid>` and `memory.buffers` directories must be mode 0700, owned by that user and not symlinks, and an existing locator file must be a regular file owned by that user, so other users cannot plant locators; an existing directory that is writable by group or others is refused rather than fixed, as entries may already have been planted in it), because on OSX there is no way to query open files to prevent memory leaks after crashes; and on Linux; some kernels don't allow executable shared memory objects."

For the users implementing from other languages, here are the raw OS APIs for reference:  

| Platform            | APIs                                                                       |
|---------------------|----------------------------------------------------------------------------|
| Windows             | `CreateFileMapping`, `OpenFileMapping`, `MapViewOfFile`, `UnmapViewOfFile` |
| Linux & OSX (Posix) | `open`, `close`, `mmap`, `munmap`                                          |

!!! note "Exactly one library instance must create the locator: on Windows, call `CreateFileMapping` and treat `GetLastError() == ERROR_ALREADY_EXISTS` as 'previously existed'; on Linux & OSX, create the file with `O_CREAT | O_EXCL` and open it normally if that fails with `EEXIST`."

!!! note "On Linux & OSX, the creator takes a shared `flock` on its locator file right after creating it, and holds it for as long as it keeps the file open (i.e. for the life of the process). A file on which `flock(LOCK_EX | LOCK_NB)` succeeds therefore has no live creator: it was left behind by an earlier process, so delete it and create it again. If it fails with `EWOULDBLOCK`, the creator is alive; any other error means the lock can't be checked, so fail rather than use the file (and leave it alone during cleanup). Creating, checking, and deleting locator files (including [cleanup](#cleaning-up)) are done while holding an exclusive `flock` on the `memory.buffers` directory, so library instances in the same process cannot interleave these steps. A creator that fails to map the file deletes it before releasing the directory lock and its file lock. The creator maps the file read/write/execute; if that is refused (e.g. `/tmp` mounted `noexec`), it maps it read/write and registers no items after the header."

!!! note "The creator writes [This Header Address](#this-header-address) last, after the rest of the header and items. An instance that opens an existing locator waits until that field is non-zero before reading it."

Notice the presence of `previouslyExisted` bool.  
This is used to determine if the locator structure needs to be kept alive.

Here's what to do depending on situation:  

=== "Memory File Not Previously Existed"

    - Initialize [This Header Address](#this-header-address), with current address.  
    - Do not unmap file, keep it alive, forever.  

=== "Memory Mapped File Previously Existed"

    - Fetch [This Header Address](#this-header-address), and cache into static field.  
    - Unmap the memory mapped file.  
    - Use address from static field (address of first memory map) in this and further accesses.  

The code for this might look something like the following:

=== "C#"

    ```csharp
    /// <summary>
    ///     Retrieves the address of the first locator.
    /// </summary>
    /// <returns>Address of the first locator.</returns>
    /// <exception cref="PlatformNotSupportedException">This operation is not supported on the current platform.</exception>
    internal static LocatorHeader* Find()
    {
        if (s_locatorHeaderAddress != (LocatorHeader*)0)
            return s_locatorHeaderAddress;
    
        // Create or open the memory-mapped file
        IMemoryMappedFile mmf = OpenOrCreateMemoryMappedFile();
    
        // If the MMF previously existed, we need to read the real address from the header, then close
        // our mapping.
        if (mmf.AlreadyExisted)
        {
            s_locatorHeaderAddress = ((LocatorHeader*)mmf.Data)->ThisAddress;
            mmf.Dispose();
            return s_locatorHeaderAddress;
        }
    
        Cleanup();
        s_mmf = mmf;
        s_locatorHeaderAddress = (LocatorHeader*)mmf.Data;
        s_locatorHeaderAddress->Initialize(mmf.Length);
        return s_locatorHeaderAddress;
    }
    ```

=== "C++"

    ```cpp
    // Note: Untested AI generated code (with manual correction), for reference only.
    // See original source in repo for implementation of OpenOrCreateMemoryMappedFile for different platforms.
    LocatorHeader* Find()
    {
        if (s_locatorHeaderAddress != nullptr)
            return s_locatorHeaderAddress;
    
        // Create or open the memory-mapped file
        MemoryMappedFile* mmf = OpenOrCreateMemoryMappedFile();
    
        // If the MMF previously existed, we need to read the real address from the header, then close
        // our mapping.
        if (mmf->AlreadyExisted)
        {
            s_locatorHeaderAddress = reinterpret_cast<LocatorHeader*>(mmf->Data)->ThisAddress;
            delete mmf;
            return s_locatorHeaderAddress;
        }
    
        Cleanup();
        s_mmf = mmf;
        s_locatorHeaderAddress = reinterpret_cast<LocatorHeader*>(mmf->Data);
        s_locatorHeaderAddress->Initialize(mmf->Length);
        return s_locatorHeaderAddress;
    }
    ```

### Cleaning Up

!!! warning "On Linux & OSX, Shared Memory Objects are *NOT* automatically destroyed when all processes close."

!!! warning "Given expected use is in hooking frameworks where crashes are expected to be common on dev machines."

In these scenarios, we cannot waste memory. For both OSX and Linux, we look through `/tmp/.reloaded-<uid>/memory.buffers` for any unused mapping, and delete/unlink them. A file is unused if no one holds a lock on it (`flock(LOCK_EX | LOCK_NB)` succeeds); the check and the delete are done while holding the exclusive lock on the directory, so a locator created in between is never deleted. (Checking whether the PID is still running is not enough: the PID may have been reused.)

In the reference library, the following code is ran upon successful opening of existing memory mapped file (i.e. only ever once per library instance).  

=== "C#"

    ```csharp
    private static void Cleanup()
    {
        // Keep the view around forever for other modThjers/programs/etc. to use.
    
        // Note: At runtime this is only ever executed once per library instance, so this should be okay.
        // On Linux and OSX we need to execute a runtime check to ensure that after a crash, no MMF was left over.
        // because the OS does not auto dispose them.
        CleanupPosix(UnixMemoryMappedFile.BaseDir, (path) =>
        {
            try { File.Delete(path); }
            catch (Exception) { /* Ignored */ }
        });
    }
    
    private static void CleanupPosix(string mmfDirectory, Action<string> deleteFile)
    {
        const string memoryMappedFilePrefix = "Reloaded.Memory.Buffers.MemoryBuffer, PID ";
        using var directoryLock = UnixMemoryMappedFile.LockDirectory(mmfDirectory); // flock(LOCK_EX)
        foreach (var file in Directory.EnumerateFiles(mmfDirectory))
        {
            if (!Path.GetFileName(file).StartsWith(memoryMappedFilePrefix, StringComparison.Ordinal))
                continue;

            var fd = UnixMemoryMappedFile.OpenForLockCheck(file); // open(O_RDONLY | O_CLOEXEC)
            if (fd < 0)
                continue;

            try
            {
                // Nobody holds a lock on it, so its creator is gone.
                if (UnixMemoryMappedFile.GetLockState(fd) == UnixMemoryMappedFile.LockState.Abandoned) // flock(LOCK_EX | LOCK_NB) == 0
                    deleteFile(file); // full path, not the bare file name
            }
            finally
            {
                Posix.close(fd);
            }
        }
    }
    ```

=== "C++"

    ```cpp
    // AI Generated.
    // Note: This is untested code, for reference only.
    // Note: This will only build on a Linux/OSX box due to included headers. You'll need to compile guard this.
    // Note: Outdated: check for a lock on the file under the directory lock, as the C# version does, instead of the PID.
    #include <dirent.h>
    #include <sys/stat.h>
    #include <unistd.h>
    #include <iostream>
    #include <cstring>
    #include <cstdlib>
    #include <pwd.h>
    #include <signal.h>
    #include <sys/mman.h>
    
    void Cleanup();
    void CleanupPosix(const std::string& mmfDirectory);
    bool IsProcessRunning(pid_t pid);
    
    void Cleanup() {
        CleanupPosix("/tmp/.reloaded-" + std::to_string(getuid()) + "/memory.buffers");
    }
    
    void CleanupPosix(const std::string& mmfDirectory) {
        const std::string memoryMappedFilePrefix = "Reloaded.Memory.Buffers.MemoryBuffer, PID ";
    
        DIR *dir;
        struct dirent *ent;
        struct stat st;
    
        if ((dir = opendir(mmfDirectory.c_str())) != nullptr) {
            while ((ent = readdir(dir)) != nullptr) {
                std::string fileName = ent->d_name;
    
                if (fileName.find(memoryMappedFilePrefix) != 0)
                    continue;
    
                std::string pidStr = fileName.substr(memoryMappedFilePrefix.length());
                pid_t pid = std::stoi(pidStr);
    
                if (!IsProcessRunning(pid)) {
                    std::string filePath = mmfDirectory + "/" + fileName;
                    std::remove(filePath.c_str());
                }
            }
            closedir(dir);
        } else {
            perror("");
        }
    }
    
    bool IsProcessRunning(pid_t pid) {
        return kill(pid, 0) == 0;
    }
    ```

## Supporting Concurrency

!!! info "Only one user may use a buffer at any time."

Access to all buffers should look something like:  

```csharp
// Ensure safe disposal of buffer 
// - `using` in C#
// - RAII in C++
// - Drop trait in Rust
// etc.
using var buffer = BufferHelper.GetOrAllocateBuffer(minAddress, maxAddress, size);
```

When the buffer is acquired, a the [IsTaken](#item) field is set to `1` using `cmpxchg`.  

```csharp
// C#
item->IsTaken = Interlocked.CompareExchange(ref item->IsTaken, 1, 0);
```

When the buffer is released, the `IsTaken` field is set to `0`.  

```csharp
item->IsTaken = 0;
```

## Allocating Buffers

!!! tip "[Allocation algorithm is documented here](./allocation-algorithm.md)"

!!! tip "Use C# high level API (detailed in [usage](../index.md#usage)) for additional reference."

If an additional buffer requires to be allocated, the following steps are taken:

- If an existing buffer is not taken, and has sufficient space, [lock it](#supporting-concurrency) and use it.  

or...

- If no unlocked buffer exists, and `header.NumItems` < [MaxItemCount](#implicit-property-max-item-count), allocate a new buffer.  
    - Lock the [allocator structure](#is-locked).  
    - Allocate memory (multiple of 4096 sufficient to fit content).  
    - Write buffer to end of header and increment `NumItems`.

or...

- If no unlocked buffer exists, and `header.NumItems` >= [MaxItemCount](#implicit-property-max-item-count)...

=== "Next Locator Ptr is 0"
 
    - Allocate new locator (malloc 4096 bytes) and initialize [header](#structure).  
    - Initialize new locator. 
    - Assign [Next Locator Ptr](#next-locator-ptr).  
    - Operate on [Next Locator Ptr]

=== "Next Locator Ptr is not 0"

    - Visit [Next Locator Ptr](#next-locator-ptr) and try finding an unlocked buffer.

!!! note "In practice, it's expected another locator will probably never be allocated."