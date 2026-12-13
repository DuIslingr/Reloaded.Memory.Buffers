using System.Diagnostics;
using System.Diagnostics.CodeAnalysis;
using System.IO.MemoryMappedFiles;
using System.Runtime.InteropServices;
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

    /// <summary>
    ///     A file older than the start of this process by more than this cannot have been created by it.
    ///     The margin absorbs the coarse resolution of the process start time.
    /// </summary>
    private static readonly TimeSpan StaleFileMargin = TimeSpan.FromSeconds(1);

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
            _stream = OpenOrCreate(_filePath, out var alreadyExisted);
            AlreadyExisted = alreadyExisted;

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
        if (disposing)
        {
            _view?.Dispose();
            _memoryMappedFile?.Dispose();
            _stream?.Dispose();
        }

        // Only the creator removes the file, and only once.
        if (_stream != null && !AlreadyExisted)
        {
#pragma warning disable RCS1075
            try { File.Delete(_filePath); }
            catch (Exception) { /* Ignored */ }
#pragma warning restore RCS1075
        }
    }

    /// <summary>
    ///     Opens the locator file, creating it if needed. Creation is exclusive (O_EXCL), so only one library
    ///     instance in this process becomes the creator. A file left behind by an earlier process that had the
    ///     same PID is removed and created anew, so its stale header address is never used.
    /// </summary>
    /// <param name="filePath">Full path of the locator file.</param>
    /// <param name="alreadyExisted">Receives false if this call created the file.</param>
    private static FileStream OpenOrCreate(string filePath, out bool alreadyExisted)
    {
        for (int attempt = 0; ; attempt++)
        {
            try
            {
                alreadyExisted = false;
                return new FileStream(filePath, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.ReadWrite | FileShare.Delete);
            }
            catch (IOException) when (attempt < MaxOpenAttempts)
            {
                // Most likely the file exists; opening it tells us for sure.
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

            if (!IsFromEarlierProcess(filePath))
            {
                alreadyExisted = true;
                return stream;
            }

            stream.Dispose();
            try { File.Delete(filePath); }
            catch (FileNotFoundException) { /* Already gone. */ }
        }
    }

    private static bool IsFromEarlierProcess(string filePath)
    {
        try
        {
            using var process = Process.GetCurrentProcess();
            var processStart = process.StartTime.ToUniversalTime();
            return File.GetLastWriteTimeUtc(filePath) < processStart - StaleFileMargin;
        }
        catch (Exception)
        {
            // Can't tell; keep the previous behaviour of trusting the file.
            return false;
        }
    }

    /// <summary>
    ///     Creates the per-user directory (mode 0700) if needed and makes sure it belongs to the current user
    ///     before anything inside it is trusted.
    /// </summary>
    /// <param name="baseDir">The locator directory; its parent is the per-user directory.</param>
    /// <exception cref="IOException">The directory could not be created.</exception>
    /// <exception cref="UnauthorizedAccessException">The directory exists but is not owned by the current user.</exception>
    private static void EnsurePrivateDirectory(string baseDir)
    {
        var userDir = Path.GetDirectoryName(baseDir)!;
        if (Posix.mkdir(userDir, PrivateDirectoryMode) != 0)
        {
            var error = Marshal.GetLastWin32Error();
            if (error != EEXIST)
                throw new IOException($"Failed to create directory '{userDir}' (errno {error}).");

            // lchown to our own uid succeeds only for the owner (and root), and does not follow symlinks,
            // so this proves the existing entry was not planted by another user.
            var uid = Posix.getuid();
            var isSymlink = (File.GetAttributes(userDir) & FileAttributes.ReparsePoint) != 0;
            if (isSymlink || Posix.lchown(userDir, uid, unchecked((uint)-1)) != 0)
                throw new UnauthorizedAccessException($"'{userDir}' is not a directory owned by the current user; refusing to use it.");

            // Fix up the mode in case it was created with a looser one.
            if (Posix.chmod(userDir, PrivateDirectoryMode) != 0)
                throw new UnauthorizedAccessException($"Failed to restrict permissions of '{userDir}' (errno {Marshal.GetLastWin32Error()}).");
        }

        Directory.CreateDirectory(baseDir);
    }
}
