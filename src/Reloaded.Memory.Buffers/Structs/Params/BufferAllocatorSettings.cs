using System.Diagnostics;
using JetBrains.Annotations;
using Reloaded.Memory.Buffers.Utilities;

namespace Reloaded.Memory.Buffers.Structs.Params;

/// <summary>
///     Settings to pass to the buffer allocator.
/// </summary>
[PublicAPI]
public struct BufferAllocatorSettings
{
    /// <summary>
    ///     Minimum address of the allocation.
    /// </summary>
    public required nuint MinAddress { get; set; } = 0;

    /// <summary>
    ///     Maximum address of the allocation.
    /// </summary>
    public required nuint MaxAddress { get; set; } = Cached.GetMaxAddress();

    /// <summary>
    ///     Required size of the data.
    /// </summary>
    public required uint Size { get; set; } = 4096;

    /// <summary>
    ///     Process to allocate memory in.
    /// </summary>
    public Process TargetProcess { get; init; } = Cached.GetThisProcess();

    /// <summary>
    ///     Amount of times library should retry after failing to allocate a region.
    /// </summary>
    /// <remarks>
    ///     This is useful when there's high memory pressure, meaning pages become unavailable between the time
    ///     they are found and the time we try to allocate them.
    /// </remarks>
    public int RetryCount { get; set; } = 8;

    /// <summary>
    ///     Whether to use brute force to find a suitable address.
    /// </summary>
    /// <remarks>
    ///     This for some reason only ever was needed in FFXIV under Wine; and was contributed in the original library
    ///     (prior to rewrite) by the Dalamud folks. In Wine and on FFXIV *only*; the regular procedure of trying to allocate
    ///     returned pages doesn't always work. This is a last ditch workaround for that.<br />
    ///     This setting is only used on Windows targets today.
    /// </remarks>
    public bool BruteForce { get; set; } = true;

    /// <summary>
    ///     Initializes the buffer allocator with default settings.
    /// </summary>
    public BufferAllocatorSettings() { }

    /// <summary>
    ///     Creates settings such that the returned buffer will always be within <paramref name="proximity"/> bytes of <paramref name="target"/>.
    /// </summary>
    /// <param name="proximity">Max proximity (number of bytes) to target.</param>
    /// <param name="target">Target address.</param>
    /// <param name="size">Size required in the settings.</param>
    /// <returns>Settings that would satisfy this search.</returns>
    /// <exception cref="ArgumentOutOfRangeException"><paramref name="size"/> is larger than <see cref="uint.MaxValue"/>.</exception>
    public static BufferAllocatorSettings FromProximity(nuint proximity, nuint target, nuint size)
    {
        if (size > uint.MaxValue)
            ThrowSizeTooLarge(nameof(size));

        return new BufferAllocatorSettings()
        {
            MaxAddress = Mathematics.AddWithOverflowCap(target, proximity),
            MinAddress = Mathematics.SubtractWithUnderflowCap(target, proximity),
            Size = (uint)size
        };
    }

    /// <summary>
    ///     Sanitizes the input values.
    /// </summary>
    /// <exception cref="ArgumentOutOfRangeException"><see cref="Size"/> no longer fits in 32 bits after rounding.</exception>
    public void Sanitize()
    {
        // On Windows, VirtualAlloc treats 0 as 'any address', we might aswell avoid this out the gate.
        if (Polyfills.IsWindows() && MinAddress < (ulong)Cached.GetAllocationGranularity())
            MinAddress = (nuint)Cached.GetAllocationGranularity();

        // Round in 64-bit: near uint.MaxValue the rounded size no longer fits (and nuint wraps on 32-bit).
        ulong granularity = (ulong)Cached.GetAllocationGranularity();
        ulong rounded = ((Math.Max(Size, 1u) + granularity - 1) / granularity) * granularity;
        if (rounded > uint.MaxValue)
            ThrowSizeTooLarge(nameof(Size));

        Size = (uint)rounded;
    }

    internal static void ThrowSizeTooLarge(string paramName)
        => throw new ArgumentOutOfRangeException(paramName, "Size must fit in a 32-bit unsigned integer after rounding up to the allocation granularity.");
}
