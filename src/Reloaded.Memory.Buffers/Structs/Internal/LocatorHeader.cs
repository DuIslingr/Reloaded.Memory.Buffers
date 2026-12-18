using System.Diagnostics.CodeAnalysis;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Reloaded.Memory.Buffers.Exceptions;
using Reloaded.Memory.Buffers.Internal;
using Reloaded.Memory.Buffers.Structs.Params;
using Reloaded.Memory.Buffers.Utilities;

namespace Reloaded.Memory.Buffers.Structs.Internal;

/// <summary>
///     Represents the header of an individual memory locator.
/// </summary>
[StructLayout(LayoutKind.Sequential, Pack = 1)]
internal unsafe struct LocatorHeader
{
    /// <summary>
    ///     Static length of this locator.
    /// </summary>
    public const int Length = 4096;

    /// <summary>
    ///     Length of buffers preallocated in this locator.
    /// </summary>
    /// <remarks>
    ///     On Windows there is an allocation granularity (normally 64KB) which means that
    ///     minimum amount of bytes you can allocate is 64KB; even if you only need 1 byte.
    ///
    ///     Our locator is a 4096 byte structure which means that it would be a waste to not
    ///     do anything with the remaining data. So we chunk the remaining data by this amount
    ///     and pre-register them as buffers.
    /// </remarks>
    public const uint LengthOfPreallocatedChunks = 16384;

    /// <summary>
    ///     Returns the maximum possible amount of items in this locator.
    /// </summary>
    public static int MaxItemCount => (Length - sizeof(LocatorHeader)) / sizeof(LocatorItem);

    /// <summary>
    ///     Address of this header in memory.
    /// </summary>
    public LocatorHeader* ThisAddress;

    /// <summary>
    ///     Address of next locator in memory.
    /// </summary>
    public LocatorHeader* NextLocatorPtr;

    /// <summary>
    ///     True if this locator is locked, else false.
    /// </summary>
    private int _isLocked;

    /// <summary>
    ///     Returns true if the current item is locked, else false.
    /// </summary>
    public bool IsLocked => _isLocked == 1;

    private byte _flags;

    // Item count at the offset the specification (and the Rust port) uses: right after the flags.
    private byte _numItems;
    private readonly byte _reserved;

    // Copy of the item count at the offset used by C# releases up to 3.0.x, which placed the count
    // in the last padding byte. Kept in sync so an older copy of this library loaded into the same
    // process keeps seeing the right count, and so we see the items it registered.
    private byte _legacyNumItems;

    /// <summary>
    ///     Version represented by the first 3 bits of _flags.
    /// </summary>
    public byte Version
    {
        get => (byte)(_flags & 0x07);
        set => _flags = (byte)((_flags & 0xF8) | (value & 0x07));
    }

    /// <summary>
    ///     Number of items in this buffer.
    /// </summary>
    /// <remarks>
    ///     Writes go to both the specification offset and the legacy offset. Reads take the larger of the
    ///     two, because the count only ever grows and a legacy writer only updates its own copy.
    /// </remarks>
    public byte NumItems
    {
        get => Math.Max(_numItems, _legacyNumItems);
        set
        {
            _numItems = value;
            _legacyNumItems = value;
        }
    }

    /// <summary>
    ///     True if next locator is present.
    /// </summary>
    public bool HasNextLocator => NextLocatorPtr != null;

    /// <summary>
    ///     True if this buffer is full.
    /// </summary>
    public bool IsFull => NumItems >= MaxItemCount;

    /// <summary>
    ///     Initializes the locator header values at a specific address.
    /// </summary>
    /// <param name="length">Number of bytes available.</param>
    /// <remarks>
    ///     <see cref="ThisAddress" /> is written last: other library instances that open the same shared mapping
    ///     treat a non-zero value as "initialised".
    /// </remarks>
    public void Initialize(int length)
    {
        var self = (LocatorHeader*)Unsafe.AsPointer(ref this);
        NextLocatorPtr = null;
        _isLocked = 0;
        _flags = 0;

        byte numItems = 0;
        var remainingBytes = (uint)(length - Length);
        var bufferAddress = (byte*)self + Length;
        LocatorItem* currentItem = self->GetFirstItem();

        while (remainingBytes > 0)
        {
            var thisLength = Math.Min(LengthOfPreallocatedChunks, remainingBytes);
            *currentItem = new LocatorItem((nuint)bufferAddress, thisLength);
            currentItem++;
            remainingBytes -= thisLength;
            bufferAddress += thisLength;
            numItems++;
        }

        NumItems = numItems;
        Volatile.Write(ref *(nint*)&self->ThisAddress, (nint)self);
    }

    /// <summary>
    ///     Reads <see cref="ThisAddress" /> with acquire semantics, so the rest of the header written
    ///     by <see cref="Initialize" /> is visible once this returns non-null.
    /// </summary>
    /// <param name="header">The header to read from.</param>
    public static LocatorHeader* ReadThisAddress(LocatorHeader* header)
        => (LocatorHeader*)Volatile.Read(ref *(nint*)&header->ThisAddress);

    /// <summary>
    ///     Tries to acquire the lock.
    /// </summary>
    /// <returns>True if the lock was successfully acquired, false otherwise.</returns>
    public bool TryLock() => Interlocked.CompareExchange(ref _isLocked, 1, 0) == 0;

    /// <summary>
    ///     Acquires the lock, blocking until it can do so.
    /// </summary>
    public void Lock()
    {
        // SpinWait backs off by yielding and then sleeping after a few spins, so waiters do not burn a
        // core while the holder runs a slow allocation (or has been preempted).
        var spinner = new SpinWait();
        while (!TryLock())
            spinner.SpinOnce();
    }

    /// <summary>
    ///     Unlocks the object in a thread-safe manner.
    /// </summary>
    /// <exception cref="InvalidOperationException">
    ///     If the buffer is already unlocked, this error is thrown.
    ///     It is only thrown in debug mode.
    /// </exception>
    public void Unlock()
    {
        // Set _isLocked to 0 and return the original value.
        // ReSharper disable once UnusedVariable
        var original = Interlocked.Exchange(ref _isLocked, 0);

        // If the original value was already 0, something went wrong.
#if DEBUG
        if (original == 0)
            throw new InvalidOperationException("Attempted to unlock a LocatorHeader that wasn't locked");
#endif
    }

    /// <summary>
    ///     Gets the item at a specific index.
    /// </summary>
    public LocatorItem* GetFirstItem() => (LocatorItem*)((LocatorHeader*)Unsafe.AsPointer(ref this) + 1);

    /// <summary>
    ///     Gets the item at a specific index.
    /// </summary>
    /// <param name="index">Index to get item at.</param>
    public LocatorItem* GetItem(int index) => GetFirstItem() + index;

    /// <summary>
    ///     Gets the first available, with lock.
    /// </summary>
    /// <param name="size">Required size of buffer.</param>
    /// <param name="minAddress">Minimum address for the allocation.</param>
    /// <param name="maxAddress">Maximum address for the allocation.</param>
    /// <returns>Locked locator item. Make sure this is disposed with use of 'using' statement. Disposing will release lock.</returns>
    public SafeLocatorItem? GetFirstAvailableItemLocked(uint size, nuint minAddress, nuint maxAddress)
    {
        ref LocatorItem currentItem = ref Unsafe.AsRef<LocatorItem>(GetFirstItem());
        ref LocatorItem finalItem = ref Unsafe.Add(ref currentItem, NumItems);
        while (Unsafe.IsAddressLessThan(ref currentItem, ref finalItem))
        {
            // The first CanUse is only a cheap filter: the owner of the item may advance Position and
            // release it between that check and TryLock, so check again once we hold the lock.
            if (currentItem.CanUse(size, minAddress, maxAddress) && currentItem.TryLock())
            {
                if (currentItem.CanUse(size, minAddress, maxAddress))
                    return new SafeLocatorItem((LocatorItem*)Unsafe.AsPointer(ref currentItem));

                currentItem.Unlock();
            }

            currentItem = ref Unsafe.Add(ref currentItem, 1);
        }

        return null;
    }

    /// <summary>
    ///     Tries to allocate an additional item in the header, if possible.
    /// </summary>
    /// <param name="size">Required size of buffer.</param>
    /// <param name="minAddress">Minimum address for the allocation.</param>
    /// <param name="maxAddress">Maximum address for the allocation.</param>
    /// <param name="item">Receives the successfully allocated buffer (locked).</param>
    /// <returns>True if an item could be allocated, else false.</returns>
    /// <remarks>If an item can't be allocated, there are simply no slots left.</remarks>
    /// <exception cref="MemoryBufferAllocationException">Memory cannot be allocated within the needed constraints.</exception>
    public bool TryAllocateItem(uint size, nuint minAddress, nuint maxAddress, [NotNullWhen(true)] out SafeLocatorItem? item)
    {
        item = default;
        if (IsFull)
            return false;

        // Note: We don't need to check if item was created while we were waiting for the lock,
        // because the item in question will be locked by the one who created it.
        // We only need to check if there's space.
        Lock();
        try
        {
            if (IsFull)
                return false;

            var result = BufferAllocator.Allocate(new BufferAllocatorSettings()
            {
                Size = size,
                MinAddress = minAddress,
                MaxAddress = maxAddress
            });

            result.Lock();
            var target = GetItem(NumItems);
            *target = result;
            item = new SafeLocatorItem(target);
            NumItems++;
            return true;
        }
        finally
        {
            Unlock();
        }
    }

    /// <summary>
    ///     Gets the next header in the chain, allocating it if necessary.
    /// </summary>
    /// <returns>Address of next header.</returns>
    public LocatorHeader* GetNextLocator()
    {
        // The pointer is read without the lock, so it is only published (with release semantics)
        // after the new locator is fully initialised.
        var self = (LocatorHeader*)Unsafe.AsPointer(ref this);
        ref nint nextLocator = ref *(nint*)&self->NextLocatorPtr;

        // No-op if already exists.
        var next = (LocatorHeader*)Volatile.Read(ref nextLocator);
        if (next != null)
            return next;

        Lock();
        // Check again, in case it was created while we were waiting for the lock.
        try
        {
            next = (LocatorHeader*)Volatile.Read(ref nextLocator);
            if (next != null)
                return next;

            var allocSize = Cached.GetAllocationGranularity();
            var addr = Memory.Instance.Allocate((nuint)allocSize);
            next = (LocatorHeader*)addr.Address;
            next->Initialize((int)addr.Length);
            Volatile.Write(ref nextLocator, (nint)next);
            return next;
        }
        finally
        {
            Unlock();
        }
    }
}
