using System.Runtime.InteropServices;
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

    public const int LOCK_SH = 1;
    public const int LOCK_EX = 2;
    public const int LOCK_NB = 4;
    public const int EINTR = 4; // Same value on Linux and macOS.
}
