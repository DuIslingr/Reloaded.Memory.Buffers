using System.Diagnostics;
using System.Globalization;
using Reloaded.Memory.Buffers.Exceptions;
using Reloaded.Memory.Buffers.Native;
using Reloaded.Memory.Buffers.Structs.Internal;
using Reloaded.Memory.Buffers.Utilities;

namespace Reloaded.Memory.Buffers.Internal;

/// <summary>
///     Class that locates the buffer locator.
/// </summary>
internal static unsafe partial class LocatorHeaderFinder
{
    // Read without the lock on the fast path, so it is written with Volatile.Write once the header is ready.
    private static nint s_locatorHeaderAddress;
    private static IMemoryMappedFile? s_mmf;
    private static object _lock = new();
    private const int InitialisationTimeoutMs = 5000;

    /// <summary>
    ///     Retrieves the address of the first locator.
    /// </summary>
    /// <returns>Address of the first locator.</returns>
    internal static LocatorHeader* Find() => Find(out _);

    /// <summary>
    ///     Retrieves the address of the first locator.
    /// </summary>
    /// <param name="reason">The reason the element was found.</param>
    /// <returns>Address of the first locator.</returns>
    /// <exception cref="PlatformNotSupportedException">This operation is not supported on the current platform.</exception>
    internal static LocatorHeader* Find(out FindReason reason)
    {
        var cached = (LocatorHeader*)Volatile.Read(ref s_locatorHeaderAddress);
        if (cached != null)
        {
            reason = FindReason.Cached;
            return cached;
        }

        // Create or open the memory-mapped file
        lock (_lock)
        {
            // Another thread may have finished while we waited for the lock.
            cached = (LocatorHeader*)Volatile.Read(ref s_locatorHeaderAddress);
            if (cached != null)
            {
                reason = FindReason.Cached;
                return cached;
            }

            IMemoryMappedFile mmf = OpenOrCreateMemoryMappedFile();

            // If the MMF previously existed, we need to read the real address from the header, then close
            // our mapping.
            LocatorHeader* header;
            if (mmf.AlreadyExisted)
            {
                try { header = WaitForInitialisedHeader((LocatorHeader*)mmf.Data); }
                finally { mmf.Dispose(); }

                reason = FindReason.PreviouslyExisted;
                Volatile.Write(ref s_locatorHeaderAddress, (nint)header);
                return header;
            }

            s_mmf = mmf;
            header = (LocatorHeader*)mmf.Data;
            header->Initialize(mmf.Length);
            reason = FindReason.Created;
            Volatile.Write(ref s_locatorHeaderAddress, (nint)header);

            // Initialise first: other instances wait on the header while this runs.
            Cleanup();
            return header;
        }
    }

    /// <summary>
    ///     Waits for the library instance that created the shared mapping to finish initialising it.
    /// </summary>
    /// <param name="mapped">Our own view of the shared header.</param>
    /// <returns>The address of the header in the creator's view.</returns>
    /// <exception cref="InvalidOperationException">The creator did not finish in time.</exception>
    /// <remarks>
    ///     The mapping starts zeroed and <see cref="LocatorHeader.Initialize" /> writes ThisAddress last,
    ///     so a non-zero ThisAddress means the header is ready.
    /// </remarks>
    private static LocatorHeader* WaitForInitialisedHeader(LocatorHeader* mapped)
    {
        var spinner = new SpinWait();
        var timer = Stopwatch.StartNew();
        while (true)
        {
            var address = LocatorHeader.ReadThisAddress(mapped);
            if (address != null)
                return address;

            if (timer.ElapsedMilliseconds > InitialisationTimeoutMs)
                throw new InvalidOperationException("Timed out waiting for another instance of Reloaded.Memory.Buffers to initialise the shared buffer locator.");

            spinner.SpinOnce();
        }
    }

    internal static IMemoryMappedFile OpenOrCreateMemoryMappedFile()
    {
        var name = GetLocatorName();

#pragma warning disable CA1416
        if (Polyfills.IsWindows())
            return new WindowsMemoryMappedFile(name, Cached.GetAllocationGranularity());

        if (Polyfills.IsMacOS() || Polyfills.IsLinux())
            return new UnixMemoryMappedFile(name, Cached.GetAllocationGranularity());

        ThrowHelpers.ThrowPlatformNotSupportedException();
        return null!;
#pragma warning restore CA1416
    }

    /// <summary>
    ///     Name of this process's locator.
    /// </summary>
    /// <remarks>
    ///     On Linux and macOS the name also holds the process start time (see <see cref="GetProcessStartTime" />),
    ///     so a locator left by an earlier process with the same PID is never opened, even while a child it forked
    ///     keeps that locator's file locked. The Rust library builds the same name.
    /// </remarks>
    internal static string GetLocatorName()
    {
        // Older Rust releases opened the original Windows name and laid out locator items differently, so
        // Windows uses a new name to keep them away from this layout. (The per-user directory does the same
        // on Linux and macOS.)
        if (Polyfills.IsWindows())
            return "/Reloaded.Memory.Buffers.MemoryBuffer.v2, PID " + Polyfills.GetProcessId().ToString(CultureInfo.InvariantCulture);

        var name = "/Reloaded.Memory.Buffers.MemoryBuffer, PID " + Polyfills.GetProcessId().ToString(CultureInfo.InvariantCulture);
        var startTime = GetProcessStartTime();
        return startTime == null ? name : name + ", Start " + startTime.Value.ToString(CultureInfo.InvariantCulture);
    }

    /// <summary>
    ///     Identifies this run of the current process: the time it started, in the units the OS reports it in.
    ///     Together with the PID, this tells a locator left behind by an earlier process with the same PID apart
    ///     from ours.
    /// </summary>
    /// <returns>
    ///     On Linux, field 22 (starttime, clock ticks since boot) of /proc/self/stat; on macOS,
    ///     pbi_start_tvsec * 1000000 + pbi_start_tvusec from proc_pidinfo(PROC_PIDTBSDINFO). The Rust library
    ///     computes the same values. Null where the start time can't be read.
    /// </returns>
    internal static ulong? GetProcessStartTime()
    {
        try
        {
            if (Polyfills.IsLinux())
                return ParseStatStartTime(File.ReadAllText("/proc/self/stat"));

            if (Polyfills.IsMacOS())
            {
                var info = stackalloc byte[Posix.ProcBsdInfoSize];
                if (Posix.proc_pidinfo(Polyfills.GetProcessId(), Posix.PROC_PIDTBSDINFO, 0, info, Posix.ProcBsdInfoSize) != Posix.ProcBsdInfoSize)
                    return null;

                var seconds = *(ulong*)(info + Posix.ProcBsdInfoStartSecondsOffset);
                var microseconds = *(ulong*)(info + Posix.ProcBsdInfoStartSecondsOffset + 8);
                return checked(seconds * 1000000 + microseconds);
            }
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or OverflowException
                                      or DllNotFoundException or EntryPointNotFoundException)
        {
            // Same as the Rust library: no start time in the name.
        }

        return null;
    }

    /// <summary>
    ///     Reads field 22 (starttime) of a /proc/[pid]/stat line. The command name (field 2) is in parentheses and
    ///     may itself contain spaces and parentheses, so fields are counted from the last ')'.
    /// </summary>
    /// <param name="stat">Contents of the stat file.</param>
    internal static ulong? ParseStatStartTime(string stat)
    {
        var afterName = stat.LastIndexOf(')');
        if (afterName < 0)
            return null;

        var fields = stat.Substring(afterName + 1).Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
        if (fields.Length < 20) // Field 3 (state) is the first after the name.
            return null;

        return ulong.TryParse(fields[19], NumberStyles.None, CultureInfo.InvariantCulture, out var value) ? value : null;
    }

    /// <summary>
    ///     For test purposes only.
    ///     Discards any present views.
    /// </summary>
    internal static void Reset()
    {
        s_locatorHeaderAddress = 0;
        s_mmf?.Dispose();
        s_mmf = null;
    }

    internal enum FindReason
    {
        /// <summary>
        ///     Previously found and cached.
        /// </summary>
        Cached,

        /// <summary>
        ///     Memory mapped file was already opened by someone else.
        /// </summary>
        PreviouslyExisted,

        /// <summary>
        ///     Memory mapped file was newly created (nobody made it before).
        /// </summary>
        Created
    }
}
