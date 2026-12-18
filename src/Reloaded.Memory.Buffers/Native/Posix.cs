using System.Runtime.InteropServices;
using Reloaded.Memory.Buffers.Utilities;
// ReSharper disable PartialTypeWithSinglePart

namespace Reloaded.Memory.Buffers.Native;

internal static partial class Posix
{
#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int shm_open(string name, int oflag, int mode);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int shm_open(string name, int oflag, int mode);
#endif
#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int shm_unlink(string name);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int shm_unlink(string name);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true)]
    public static partial int ftruncate(int fd, long length);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int ftruncate(int fd, long length);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc")]
    public static partial uint getuid();
#else
    [DllImport("libc")]
    public static extern uint getuid();
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int mkdir(string path, uint mode);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int mkdir(string path, uint mode);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int chmod(string path, uint mode);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int chmod(string path, uint mode);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int lchown(string path, uint owner, uint group);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int lchown(string path, uint owner, uint group);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true)]
    public static partial int fchown(int fd, uint owner, uint group);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int fchown(int fd, uint owner, uint group);
#endif

    // macOS: fills in information about a process; PROC_PIDTBSDINFO gives a proc_bsdinfo.
#if NET7_0_OR_GREATER
    [LibraryImport("libc")]
    public static unsafe partial int proc_pidinfo(int pid, int flavor, ulong arg, byte* buffer, int bufferSize);
#else
    [DllImport("libc")]
    public static extern unsafe int proc_pidinfo(int pid, int flavor, ulong arg, byte* buffer, int bufferSize);
#endif

    // open is variadic; without O_CREAT no mode is passed, so this declaration is safe on all ABIs.
#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static partial int open(string path, int flags);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int open(string path, int flags);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true)]
    public static partial int close(int fd);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int close(int fd);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libc", SetLastError = true)]
    public static partial int flock(int fd, int operation);
#else
    [DllImport("libc", SetLastError = true)]
    public static extern int flock(int fd, int operation);
#endif

    // The .NET runtime's own stat wrappers. Unlike libc's stat, their output (FileStatus) has the
    // same layout on every platform: int Flags, int Mode, uint Uid, uint Gid, then fields we don't
    // read. Not available outside .NET (Core) and Mono.
#if NET7_0_OR_GREATER
    [LibraryImport("libSystem.Native", EntryPoint = "SystemNative_LStat", SetLastError = true, StringMarshalling = StringMarshalling.Utf8)]
    public static unsafe partial int SystemNativeLStat(string path, byte* output);
#elif NET5_0_OR_GREATER
    [DllImport("libSystem.Native", EntryPoint = "SystemNative_LStat", SetLastError = true)]
    public static extern unsafe int SystemNativeLStat(string path, byte* output);
#else
    // .NET Core 3.1 and older name the library System.Native (and Mono maps that name to its own copy);
    // .NET 5 added the lib prefix. These builds can run on either, so try both names.
    private static volatile bool s_useOldSystemNativeName;

    public static unsafe int SystemNativeLStat(string path, byte* output)
    {
        if (!s_useOldSystemNativeName)
        {
            try { return SystemNativeLStatNew(path, output); }
            catch (DllNotFoundException) { s_useOldSystemNativeName = true; }
        }

        return SystemNativeLStatOld(path, output);
    }

    [DllImport("libSystem.Native", EntryPoint = "SystemNative_LStat", SetLastError = true)]
    private static extern unsafe int SystemNativeLStatNew(string path, byte* output);

    [DllImport("System.Native", EntryPoint = "SystemNative_LStat", SetLastError = true)]
    private static extern unsafe int SystemNativeLStatOld(string path, byte* output);
#endif

#if NET7_0_OR_GREATER
    [LibraryImport("libSystem.Native", EntryPoint = "SystemNative_FStat", SetLastError = true)]
    public static unsafe partial int SystemNativeFStat(nint fd, byte* output);
#elif NET5_0_OR_GREATER
    [DllImport("libSystem.Native", EntryPoint = "SystemNative_FStat", SetLastError = true)]
    public static extern unsafe int SystemNativeFStat(nint fd, byte* output);
#else
    public static unsafe int SystemNativeFStat(nint fd, byte* output)
    {
        if (!s_useOldSystemNativeName)
        {
            try { return SystemNativeFStatNew(fd, output); }
            catch (DllNotFoundException) { s_useOldSystemNativeName = true; }
        }

        return SystemNativeFStatOld(fd, output);
    }

    [DllImport("libSystem.Native", EntryPoint = "SystemNative_FStat", SetLastError = true)]
    private static extern unsafe int SystemNativeFStatNew(nint fd, byte* output);

    [DllImport("System.Native", EntryPoint = "SystemNative_FStat", SetLastError = true)]
    private static extern unsafe int SystemNativeFStatOld(nint fd, byte* output);
#endif

    public const int LOCK_SH = 1;
    public const int LOCK_EX = 2;
    public const int LOCK_NB = 4;
    public const int EINTR = 4; // Same value on Linux and macOS.
    public const int PROC_PIDTBSDINFO = 3;
    public const int ProcBsdInfoSize = 136; // sizeof(struct proc_bsdinfo); all of its fields have fixed sizes.
    public const int ProcBsdInfoStartSecondsOffset = 120; // pbi_start_tvsec, then pbi_start_tvusec, both u64.

    /// <summary>
    ///     errno from a non-blocking flock on a file someone else holds a lock on (EWOULDBLOCK, which is EAGAIN).
    /// </summary>
    public static int EWOULDBLOCK => Polyfills.IsMacOS() ? 35 : 11;
}
