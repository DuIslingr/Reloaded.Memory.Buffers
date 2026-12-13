using System.Diagnostics.CodeAnalysis;
using System.IO.MemoryMappedFiles;
using System.Runtime.InteropServices;
using Reloaded.Memory.Buffers.Utilities;
#if NET5_0_OR_GREATER
using System.Runtime.Versioning;
#endif

namespace Reloaded.Memory.Buffers.Native;

#if NET5_0_OR_GREATER
[SupportedOSPlatform("macos")]
#endif
[SuppressMessage("ReSharper", "BuiltInTypeReferenceStyleForMemberAccess")]
[SuppressMessage("ReSharper", "PartialTypeWithSinglePart")]
internal class UnixMemoryMappedFile : IMemoryMappedFile
{
    private const int EEXIST = 17; // Same value on Linux and macOS.
    private const uint PrivateDirectoryMode = 0x1C0; // 0700
    private const int MaxOpenAttempts = 4;
    private const int S_IFMT = 0xF000;
    private const int S_IFDIR = 0x4000;
    private const int S_IFREG = 0x8000;
    private const int FileStatusSize = 256; // Larger than the runtime's FileStatus on any version.

    /// <summary>
    ///     Directory holding the per-process locator files. Private to the current user (mode 0700), so other
    ///     users cannot plant or replace a locator that this process would then trust.
    /// </summary>
    public static readonly string BaseDir;

    static UnixMemoryMappedFile() => BaseDir = $"/tmp/.reloaded-{Posix.getuid().ToString()}/memory.buffers";

    public bool AlreadyExisted { get; }
    public unsafe byte* Data { get; }
    public int Length { get; }
    public string FileName { get; }

    private readonly string _filePath;
    private readonly MemoryMappedFile? _memoryMappedFile;
    private readonly MemoryMappedViewAccessor? _view;
    private readonly FileStream? _stream;
    private bool _disposed;

    public unsafe UnixMemoryMappedFile(string name, int length)
    {
        name = name.TrimStart('/');
        FileName = name;
        Length = length;
        _filePath = Path.Combine(BaseDir, name);

        try
        {
            EnsurePrivateDirectory(BaseDir);
            using (LockDirectory(BaseDir))
            {
                _stream = OpenOrCreate(_filePath, out var alreadyExisted);
                AlreadyExisted = alreadyExisted;
            }

            // A creator that has not resized the file yet leaves it shorter than the mapping;
            // resizing to the same length is harmless for both.
            if (_stream.Length < length)
                _stream.SetLength(length);

            _memoryMappedFile = MemoryMappedFile.CreateFromFile(
                _stream,
                null,
                length,
                MemoryMappedFileAccess.ReadWriteExecute,
                HandleInheritability.Inheritable,
                true);

            _view = _memoryMappedFile.CreateViewAccessor(0, Length, MemoryMappedFileAccess.ReadWriteExecute);
            Data = (byte*)_view.SafeMemoryMappedViewHandle.DangerousGetHandle();
        }
        catch
        {
            // Release what was opened, and remove the file if we created it, so it is not left
            // uninitialised for later lookups.
            Dispose();
            throw;
        }
    }

    ~UnixMemoryMappedFile() => Dispose(false);

    /// <inheritdoc />
    public void Dispose()
    {
        Dispose(true);
        GC.SuppressFinalize(this);
    }

    private void Dispose(bool disposing)
    {
        if (_disposed)
            return;

        _disposed = true;

        // Only the creator removes the file, and only once. It does so while its stream still holds the
        // file's lock, so nothing can replace the file in between and have the replacement removed instead.
        if (_stream != null && !AlreadyExisted)
        {
#pragma warning disable RCS1075
            try { File.Delete(_filePath); }
            catch (Exception) { /* Ignored */ }
#pragma warning restore RCS1075
        }

        if (disposing)
        {
            _view?.Dispose();
            _memoryMappedFile?.Dispose();
            _stream?.Dispose();
        }
    }

    /// <summary>
    ///     Opens the locator file, creating it if needed. Call with <see cref="LockDirectory" /> held.
    /// </summary>
    /// <param name="filePath">Full path of the locator file.</param>
    /// <param name="alreadyExisted">Receives false if this call created the file.</param>
    /// <exception cref="IOException">The file could not be created, opened or locked.</exception>
    /// <remarks>
    ///     Creation is exclusive (O_EXCL), so only one library instance in this process becomes the creator.
    ///     The creator holds a shared flock on the file for as long as it keeps it open, so a file nobody holds
    ///     a lock on was left behind by a process that exited (possibly an earlier one with our PID, whose
    ///     header points into that process); it is removed and created anew. A file that is not a regular
    ///     file owned by us is replaced too. The Rust library follows the same protocol under the same lock.
    /// </remarks>
    private static FileStream OpenOrCreate(string filePath, out bool alreadyExisted)
    {
        for (int attempt = 0; ; attempt++)
        {
            FileStream? created = null;
            try
            {
                created = new FileStream(filePath, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.ReadWrite | FileShare.Delete);
            }
            catch (IOException) when (attempt < MaxOpenAttempts)
            {
                // Most likely the file exists; opening it tells us for sure.
            }

            if (created != null)
            {
                // Marks the file as in use for as long as this stream stays open.
                if (Posix.flock(GetDescriptor(created), Posix.LOCK_SH) != 0)
                {
                    var error = Marshal.GetLastWin32Error();
                    created.Dispose();
                    File.Delete(filePath);
                    throw new IOException($"Failed to lock '{filePath}' (errno {error}).");
                }

                alreadyExisted = false;
                return created;
            }

            FileStream stream;
            try
            {
                stream = new FileStream(filePath, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite | FileShare.Delete);
            }
            catch (FileNotFoundException)
            {
                // Removed between the two calls, try creating it again.
                continue;
            }

            if (IsOwnedByUs(stream) && !IsAbandoned(GetDescriptor(stream)))
            {
                alreadyExisted = true;
                return stream;
            }

            stream.Dispose();
            try { File.Delete(filePath); }
            catch (FileNotFoundException) { /* Already gone. */ }
        }
    }

    /// <summary>
    ///     Takes an exclusive flock on <paramref name="directory" />, held until the result is disposed.
    /// </summary>
    /// <remarks>
    ///     Held while locator files are classified, removed and created, and during cleanup, so these can't
    ///     interleave between library instances. The Rust library locks the same directory.
    /// </remarks>
    /// <param name="directory">The directory to lock.</param>
    /// <exception cref="IOException">The directory could not be opened or locked.</exception>
    internal static DirectoryLock LockDirectory(string directory)
    {
        var fd = Posix.open(directory, OpenCloseOnExec);
        if (fd < 0)
            throw new IOException($"Failed to open '{directory}' (errno {Marshal.GetLastWin32Error()}).");

        while (Posix.flock(fd, Posix.LOCK_EX) != 0)
        {
            var error = Marshal.GetLastWin32Error();
            if (error == Posix.EINTR)
                continue;

            Posix.close(fd);
            throw new IOException($"Failed to lock '{directory}' (errno {error}).");
        }

        return new DirectoryLock(fd);
    }

    /// <summary>
    ///     Returns true if no other open descriptor holds a lock on the file, i.e. the library instance that
    ///     created it has closed it or exited. Call with <see cref="LockDirectory" /> held.
    /// </summary>
    /// <param name="fd">Descriptor of the file, opened by the caller.</param>
    internal static bool IsAbandoned(int fd)
    {
        // Errors other than "locked" (e.g. a file system without flock) keep the file.
        return Posix.flock(fd, Posix.LOCK_EX | Posix.LOCK_NB) == 0;
    }

    /// <summary>
    ///     Opens <paramref name="path" /> read only, for <see cref="IsAbandoned" />. Returns -1 on failure.
    /// </summary>
    /// <param name="path">Full path of the file.</param>
    internal static int OpenForLockCheck(string path) => Posix.open(path, OpenCloseOnExec);

    // O_RDONLY (0) | O_CLOEXEC, so a child process can't inherit the descriptor and with it a lock.
    private static int OpenCloseOnExec => Polyfills.IsMacOS() ? 0x1000000 : 0x80000;

    private static int GetDescriptor(FileStream stream) => (int)stream.SafeFileHandle.DangerousGetHandle();

    internal readonly struct DirectoryLock : IDisposable
    {
        private readonly int _fd;

        public DirectoryLock(int fd) => _fd = fd;

        public void Dispose() => Posix.close(_fd);
    }

    /// <summary>
    ///     Creates the per-user directory (mode 0700) if needed and makes sure it belongs to the current user
    ///     before anything inside it is trusted, then does the same for <paramref name="baseDir" />.
    /// </summary>
    /// <param name="baseDir">The locator directory; its parent is the per-user directory.</param>
    /// <exception cref="IOException">The directory could not be created.</exception>
    /// <exception cref="UnauthorizedAccessException">The directory exists but is not owned by the current user.</exception>
    private static void EnsurePrivateDirectory(string baseDir)
    {
        // The locator directory is checked too: the per-user directory may have been writable by others
        // before its mode was fixed. Locator files are checked when they are opened.
        EnsurePrivateDirectoryEntry(Path.GetDirectoryName(baseDir)!);
        EnsurePrivateDirectoryEntry(baseDir);
    }

    private static void EnsurePrivateDirectoryEntry(string directory)
    {
        if (Posix.mkdir(directory, PrivateDirectoryMode) == 0)
            return;

        var error = Marshal.GetLastWin32Error();
        if (error != EEXIST)
            throw new IOException($"Failed to create directory '{directory}' (errno {error}).");

        if (!IsOwnedDirectory(directory))
            throw new UnauthorizedAccessException($"'{directory}' is not a directory owned by the current user; refusing to use it.");

        // Fix up the mode in case it was created with a looser one.
        if (Posix.chmod(directory, PrivateDirectoryMode) != 0)
            throw new UnauthorizedAccessException($"Failed to restrict permissions of '{directory}' (errno {Marshal.GetLastWin32Error()}).");
    }

    /// <summary>
    ///     True if <paramref name="path" /> is a directory (not a symlink to one) owned by the current user.
    /// </summary>
    /// <param name="path">Path of the directory.</param>
    private static unsafe bool IsOwnedDirectory(string path)
    {
        var uid = Posix.getuid();
        var status = stackalloc byte[FileStatusSize];
        try
        {
            if (Posix.SystemNativeLStat(path, status) != 0)
                return false;

            return (GetMode(status) & S_IFMT) == S_IFDIR && GetUid(status) == uid;
        }
        catch (Exception e) when (e is DllNotFoundException or EntryPointNotFoundException)
        {
            // Without stat, change the owner to ourselves: that only succeeds for the owner, and lchown does
            // not follow symlinks. Root may change any owner, so this proves nothing for root.
            var isSymlink = (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
            return uid != 0 && !isSymlink && Posix.lchown(path, uid, unchecked((uint)-1)) == 0;
        }
    }

    /// <summary>
    ///     True if the open file is a regular file owned by the current user.
    /// </summary>
    /// <param name="stream">The open file.</param>
    private static unsafe bool IsOwnedByUs(FileStream stream)
    {
        var status = stackalloc byte[FileStatusSize];
        try
        {
            if (Posix.SystemNativeFStat(stream.SafeFileHandle.DangerousGetHandle(), status) != 0)
                return false;

            return (GetMode(status) & S_IFMT) == S_IFREG && GetUid(status) == Posix.getuid();
        }
        catch (Exception e) when (e is DllNotFoundException or EntryPointNotFoundException)
        {
            // Only we can create entries in the directories checked above.
            return true;
        }
    }

    private static unsafe int GetMode(byte* status) => *(int*)(status + 4);

    private static unsafe uint GetUid(byte* status) => *(uint*)(status + 8);
}
