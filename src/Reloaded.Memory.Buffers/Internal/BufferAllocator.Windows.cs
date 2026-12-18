#if NET5_0_OR_GREATER
#endif
using System.Diagnostics;
using Reloaded.Memory.Buffers.Exceptions;
using Reloaded.Memory.Buffers.Native.Windows;
using Reloaded.Memory.Buffers.Structs.Internal;
using Reloaded.Memory.Buffers.Structs.Params;
using Reloaded.Memory.Buffers.Utilities;
using static Reloaded.Memory.Buffers.Native.Windows.Kernel32;
using static Reloaded.Memory.Buffers.Utilities.Mathematics;
using static Reloaded.Memory.Native.Windows.Kernel32;
// ReSharper disable RedundantCast

namespace Reloaded.Memory.Buffers.Internal;

#pragma warning disable CA1416 // Validate platform compatibility
/// <summary>
/// Windows specific buffer allocator.
/// </summary>
internal static partial class BufferAllocator
{
    // Devirtualized based on target.
    private static LocatorItem AllocateWindows(BufferAllocatorSettings settings) =>
        Polyfills.GetProcessId() == settings.TargetProcess.Id
        ? AllocateFast(new LocalKernel32(), GetMaxWindowsAddress(settings.TargetProcess), settings)
        : AllocateFast(new RemoteKernel32(settings.TargetProcess.Handle), GetMaxWindowsAddress(settings.TargetProcess), settings);

    private static unsafe LocatorItem AllocateFast<T>(T k32, nuint maxAddress, BufferAllocatorSettings settings) where T : IKernel32
    {
        maxAddress = Min(maxAddress, settings.MaxAddress);

        // Retrying only helps when a VirtualAlloc failed, e.g. because another thread took the region between
        // our query and our allocation. If the walk found no candidate at all, repeating it finds none again.
        bool allocationFailed = false;
        for (int x = 0; x < settings.RetryCount; x++)
        {
            bool failedThisPass = false;

            // Until we get all of the pages.
            nuint currentAddress = settings.MinAddress;
            while (currentAddress <= maxAddress)
            {
                // Get our info from VirtualQueryEx.
                var memoryInformation = new MEMORY_BASIC_INFORMATION();
                var hasPage = k32.VirtualQuery(currentAddress, &memoryInformation);
                if (hasPage == 0)
                    break;

                // Add the page and increment address iterator to go to next page.
                if (TryAllocateBuffer(k32, ref memoryInformation, settings, ref failedThisPass, out var item))
                    return item;

                if (!TryGetRegionEnd(ref memoryInformation, currentAddress, out currentAddress))
                    break;
            }

            allocationFailed |= failedThisPass;
            if (!failedThisPass)
                break;
        }

        // See remarks on 'BruteForce' in BufferAllocatorSettings, as for why this code exists.
        // I'm not particularly fond of it, but what can you do?
        // It only helps when VirtualAlloc failed in a region reported as free: if the walk above found no
        // candidate, there is none at a finer step either. Regions that are not free are skipped whole.
        if (settings.BruteForce && allocationFailed)
        {
            var granularity = (nuint)Cached.GetAllocationGranularity();
            bool ignored = false;
            nuint currentAddress = settings.MinAddress;
            while (currentAddress <= maxAddress)
            {
                var memoryInformation = new MEMORY_BASIC_INFORMATION();
                var hasItem = k32.VirtualQuery(currentAddress, &memoryInformation);
                if (hasItem == 0)
                    break;

                if (memoryInformation.State != MEM_STATE.FREE)
                {
                    if (!TryGetRegionEnd(ref memoryInformation, currentAddress, out currentAddress))
                        break;

                    continue;
                }

                if (TryAllocateBuffer(k32, ref memoryInformation, settings, ref ignored, out var item))
                    return item;

                var next = currentAddress + granularity;
                if (next < currentAddress)
                    break;

                currentAddress = next;
            }
        }

        throw new MemoryBufferAllocationException(settings.MinAddress, settings.MaxAddress, (int)settings.Size);
    }

    /// <summary>
    ///     Gets the address right after the region returned by VirtualQuery.
    /// </summary>
    /// <param name="pageInfo">The queried region.</param>
    /// <param name="currentAddress">The address that was queried.</param>
    /// <param name="next">Receives the end of the region.</param>
    /// <returns>False if the end does not lie above <paramref name="currentAddress"/> (end of the address space).</returns>
    private static bool TryGetRegionEnd(ref MEMORY_BASIC_INFORMATION pageInfo, nuint currentAddress, out nuint next)
    {
        // The region starts at or before the queried address, so step from its base, not from the query address.
        next = pageInfo.BaseAddress + pageInfo.RegionSize;
        return next > currentAddress;
    }

    /// <summary>
    ///     Calculates the max memory address for a given process.
    /// </summary>
    /// <param name="process">The process in question.</param>
    internal static unsafe nuint GetMaxWindowsAddress(Process process)
    {
        if (Polyfills.GetProcessId() == process.Id)
        {
            // Note: In WOW64 mode, the following rules apply:
            // - If current process is large address aware, this will return 0xFFFEFFFF.
            // - If it is not LAA, this should return 0x7FFEFFFF.
            return Cached.GetMaxAddress();
        }

        // Is this Windows on Windows 64? (x86 app running on x64 Windows)
        bool hasIsWow64 = IsWow64Process(process.Handle, out var isWow64);
        GetSystemInfo(out SYSTEM_INFO systemInfo);

        // 32-bit target: up to 4 GiB if it is large address aware, else 2 GiB. VirtualQueryEx rejects addresses
        // above the target's highest application address, so asking about the first address above 2 GiB tells
        // the two apart.
        MEMORY_BASIC_INFORMATION info;
        bool isLargeAddressAware = Kernel32.VirtualQueryEx(process.Handle, 0x80000000, &info, (nuint)sizeof(MEMORY_BASIC_INFORMATION)) != 0;
        nuint maxAddress = isLargeAddressAware ? 0xFFFEFFFF : 0x7FFEFFFF;

        // If target is not using WoW64 emulation layer, trust GetSystemInfo for max address.
        if (hasIsWow64 && !isWow64)
            maxAddress = systemInfo.lpMaximumApplicationAddress;

        return maxAddress;
    }

    private static bool TryAllocateBuffer<T>(T k32, ref MEMORY_BASIC_INFORMATION pageInfo, BufferAllocatorSettings settings, ref bool allocationFailed, out LocatorItem result) where T : IKernel32
    {
        result = default;
        // Fast return if page is not free.
        if (pageInfo.State != MEM_STATE.FREE)
            return false;

        Span<nuint> results = stackalloc nuint[4];
        foreach (var addr in GetBufferPointersInPageRange(ref pageInfo, settings.Size, settings.MinAddress, settings.MaxAddress, results))
        {
            // ReSharper disable once RedundantCast
            nuint allocated = k32.VirtualAlloc(addr, (nuint)settings.Size);
            if (allocated == 0)
            {
                allocationFailed = true;
                continue;
            }

            // Sanity test in case of '0' value input.
            if (allocated != addr)
            {
                k32.VirtualFree(allocated, (UIntPtr)0);
                allocationFailed = true;
                continue;
            }

            result = new LocatorItem(allocated, settings.Size);
            return true;
        }

        return false;
    }

    /// <summary>
    /// Checks if memory can be allocated inside <paramref name="pageInfo"/> provided the size, minimum and maximum pointer.
    /// </summary>
    /// <param name="pageInfo">Contains the information about a singular memory page.</param>
    /// <param name="bufferSize">The size that an allocation would occupy. Pre-aligned to page-size.</param>
    /// <param name="minimumPtr">The maximum pointer an allocation can occupy.</param>
    /// <param name="maximumPtr">The minimum pointer an allocation can occupy.</param>
    /// <param name="results">Span containing the results; must have at least 4 items.</param>
    /// <returns>Zero if the operation fails; otherwise positive value.</returns>
    private static Span<nuint> GetBufferPointersInPageRange(ref MEMORY_BASIC_INFORMATION pageInfo, uint bufferSize, nuint minimumPtr,
        nuint maximumPtr, Span<nuint> results)
    {
        nuint pageStart = pageInfo.BaseAddress;
        nuint pageEnd = pageInfo.BaseAddress + pageInfo.RegionSize;
        int allocationGranularity = Cached.GetAllocationGranularity();
        return GetPossibleBufferAddresses(minimumPtr, maximumPtr, pageStart, pageEnd, (nuint) bufferSize, allocationGranularity, results);
    }

    private interface IKernel32
    {
        unsafe nuint VirtualQuery(nuint lpAddress, MEMORY_BASIC_INFORMATION* lpBuffer);
        nuint VirtualAlloc(UIntPtr lpAddress, UIntPtr dwSize);
        bool VirtualFree(UIntPtr lpAddress, UIntPtr dwSize);
    }

    private struct LocalKernel32 : IKernel32
    {
        public unsafe nuint VirtualQuery(nuint lpAddress, MEMORY_BASIC_INFORMATION* lpBuffer)
            => Kernel32.VirtualQuery(lpAddress, lpBuffer, (nuint) sizeof(MEMORY_BASIC_INFORMATION));

        public nuint VirtualAlloc(UIntPtr lpAddress, UIntPtr dwSize) =>
            Reloaded.Memory.Native.Windows.Kernel32.VirtualAlloc(lpAddress, dwSize, MEM_ALLOCATION_TYPE.MEM_RESERVE | MEM_ALLOCATION_TYPE.MEM_COMMIT, MEM_PROTECTION.PAGE_EXECUTE_READWRITE);

        public bool VirtualFree(UIntPtr lpAddress, UIntPtr dwSize) =>
            Reloaded.Memory.Native.Windows.Kernel32.VirtualFree(lpAddress, dwSize, MEM_ALLOCATION_TYPE.MEM_RELEASE);
    }

    private readonly struct RemoteKernel32 : IKernel32
    {
        private readonly nint _handle;
        public RemoteKernel32(nint handle) => _handle = handle;

        public unsafe nuint VirtualQuery(nuint lpAddress, MEMORY_BASIC_INFORMATION* lpBuffer)
            => Kernel32.VirtualQueryEx(_handle, lpAddress, lpBuffer, (nuint) sizeof(MEMORY_BASIC_INFORMATION));

        public nuint VirtualAlloc(UIntPtr lpAddress, UIntPtr dwSize) =>
            VirtualAllocEx(_handle, lpAddress, dwSize, MEM_ALLOCATION_TYPE.MEM_RESERVE | MEM_ALLOCATION_TYPE.MEM_COMMIT, MEM_PROTECTION.PAGE_EXECUTE_READWRITE);

        public bool VirtualFree(UIntPtr lpAddress, UIntPtr dwSize) =>
            Reloaded.Memory.Native.Windows.Kernel32.VirtualFreeEx(_handle, lpAddress, dwSize, MEM_ALLOCATION_TYPE.MEM_RELEASE);
    }
}
