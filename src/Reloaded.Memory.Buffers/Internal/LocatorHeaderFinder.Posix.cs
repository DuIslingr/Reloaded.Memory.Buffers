using Reloaded.Memory.Buffers.Native;
using Reloaded.Memory.Buffers.Utilities;
using Posix = Reloaded.Memory.Buffers.Native.Posix;

namespace Reloaded.Memory.Buffers.Internal;

/// <summary>
///     Class that locates the buffer locator.
/// </summary>
internal static partial class LocatorHeaderFinder
{
    private static void Cleanup()
    {
        // Keep the view around forever for other mods/programs/etc. to use.

        // Note: At runtime this is only ever executed once per library instance, so this should be okay.
        // On Linux and OSX we need to execute a runtime check to ensure that after a crash, no MMF was left over.
        // because the OS does not auto dispose them.
#pragma warning disable RCS1075
#pragma warning disable CA1416
        if (Polyfills.IsMacOS() || Polyfills.IsLinux())
        {
            // Best effort: a failure here must not stop the caller from using the locator it just created.
            try
            {
                CleanupPosix(UnixMemoryMappedFile.BaseDir, (path) =>
                {
                    try { File.Delete(path); }
                    catch (Exception) { /* Ignored */ }
                });
            }
            catch (Exception) { /* Ignored */ }
        }
#pragma warning restore RCS1075
#pragma warning restore CA1416
    }

    /// <summary>
    ///     Removes locator files in <paramref name="mmfDirectory" /> that no library instance holds open any more,
    ///     i.e. that were left behind by processes that exited without removing them.
    /// </summary>
    /// <remarks>
    ///     Every creator keeps a lock on its file until it removes it, so an unlocked file belongs to a process
    ///     that has exited, even if its PID has been reused since. Runs under the directory lock that creation
    ///     takes too, so a file can't be replaced by a new locator between the check and its removal.
    /// </remarks>
    /// <param name="mmfDirectory">Directory holding the locator files.</param>
    /// <param name="deleteFile">Deletes the file at the given full path.</param>
    /// <exception cref="IOException">The directory could not be locked.</exception>
#pragma warning disable CA1416 // Only called on Linux and macOS.
    internal static void CleanupPosix(string mmfDirectory, Action<string> deleteFile)
    {
        const string memoryMappedFilePrefix = "Reloaded.Memory.Buffers.MemoryBuffer, PID ";
        using var directoryLock = UnixMemoryMappedFile.LockDirectory(mmfDirectory);
        foreach (var file in Directory.EnumerateFiles(mmfDirectory))
        {
            if (!Path.GetFileName(file).StartsWith(memoryMappedFilePrefix, StringComparison.Ordinal))
                continue;

            var fd = UnixMemoryMappedFile.OpenForLockCheck(file);
            if (fd < 0)
                continue;

            try
            {
                // A file whose lock can't be checked is kept.
                if (UnixMemoryMappedFile.GetLockState(fd) == UnixMemoryMappedFile.LockState.Abandoned)
                    deleteFile(file);
            }
            finally
            {
                Posix.close(fd);
            }
        }
    }
#pragma warning restore CA1416
}
