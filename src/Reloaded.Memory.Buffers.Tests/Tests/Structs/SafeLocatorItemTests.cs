using System;
using FluentAssertions;
using Reloaded.Memory.Buffers.Structs;
using Reloaded.Memory.Buffers.Structs.Internal;
using Xunit;

namespace Reloaded.Memory.Buffers.Tests.Tests.Structs;

public unsafe class SafeLocatorItemTests
{
    [Fact]
    public void AppendData_BufferShouldContainData()
    {
        const int length = 10;

        // Arrange
        var buffer = stackalloc byte[length];
        var locatorItem = new LocatorItem((nuint)buffer, length);
        var safeLocatorItem = new SafeLocatorItem(&locatorItem);
        var testData = new Span<byte>(new byte[]{1, 2, 3, 4, 5});

        // Act
        safeLocatorItem.Append(testData);

        // Assert
        var result = new Span<byte>(buffer, length).Slice(0, testData.Length);
        Assert.True(result.SequenceEqual(testData));
    }

    [Fact]
    public void AppendBlittableData_ShouldBeAtCorrectAddress()
    {
        const int length = 4;

        // Arrange
        var buffer = stackalloc byte[length];
        var locatorItem = new LocatorItem((nuint)buffer, length);
        var safeLocatorItem = new SafeLocatorItem(&locatorItem);
        int testData = 123456;

        // Act
        nuint address = safeLocatorItem.Append(testData);

        // Assert
        int* ptr = (int*)address;
        (*ptr).Should().Be(testData);
    }

    [Fact]
    public void AppendBlittableData_ShouldAdvancePosition()
    {
        const int length = 8;

        // Arrange
        var buffer = stackalloc byte[length];
        var locatorItem = new LocatorItem((nuint)buffer, length);
        var safeLocatorItem = new SafeLocatorItem(&locatorItem);

        // Act
        nuint first = safeLocatorItem.Append(111);
        nuint second = safeLocatorItem.Append(222);

        // Assert
        second.Should().Be(first + sizeof(int));
        locatorItem.Position.Should().Be((uint)(sizeof(int) * 2));
        (*(int*)first).Should().Be(111);
        (*(int*)second).Should().Be(222);
    }

    [Fact]
    public void Dispose_Twice_ShouldNotReleaseNextOwnersLock()
    {
        // Arrange
        var buffer = stackalloc byte[16];
        var locatorItem = new LocatorItem((nuint)buffer, 16);
        locatorItem.TryLock();
        var first = new SafeLocatorItem(&locatorItem);

        // Act: first owner releases, a new owner takes the item, first owner disposes again.
        first.Dispose();
        locatorItem.TryLock().Should().BeTrue();
        first.Dispose();

        // Assert
        locatorItem.IsTaken.Should().BeTrue();
    }
}
