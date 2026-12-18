using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using FluentAssertions;
using Reloaded.Memory.Buffers.Native;
using Reloaded.Memory.Buffers.Internal;
using Reloaded.Memory.Buffers.Structs.Internal;
using Reloaded.Memory.Buffers.Utilities;
using Xunit;

#pragma warning disable CA1416 // Unix-only tests return early on Windows.

namespace Reloaded.Memory.Buffers.Tests.Tests;

public unsafe class BufferLocatorTests
{
    // Reset the state between tests.
    public BufferLocatorTests() => LocatorHeaderFinder.Reset();

    [Fact]
    public void Find_ShouldReturnAddress_WhenPreviouslyExists()
    {
        // Arrange
        using var map = LocatorHeaderFinder.OpenOrCreateMemoryMappedFile();
        ((LocatorHeader*)map.Data)->Initialize(map.Length);
        
        // Act
        LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

        // Assert
        ((nuint)address).Should().NotBe((nuint)0);
        reason.Should().Be(LocatorHeaderFinder.FindReason.PreviouslyExisted);
        LocatorHeaderFinder.Reset();
    }

    [Fact]
    public void Find_ShouldReturnAddress_WhenCreated()
    {
        // Act
        LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

        // Assert
        ((nuint)address).Should().NotBe((nuint)0);
        reason.Should().Be(LocatorHeaderFinder.FindReason.Created);
    }

    [Fact]
    public void Find_ShouldInitializeCorrectly_WhenCreated()
    {
        // Act
        LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason _);

        // Assert: the space after the header is split into consecutive chunks, the last one possibly shorter.
        var remaining = (uint)(Cached.GetAllocationGranularity() - LocatorHeader.Length);
        var expected = (remaining + LocatorHeader.LengthOfPreallocatedChunks - 1) / LocatorHeader.LengthOfPreallocatedChunks;
        address->NumItems.Should().Be((byte)expected);

        var expectedAddress = (nuint)address + LocatorHeader.Length;
        uint totalSize = 0;
        for (int x = 0; x < address->NumItems; x++)
        {
            var item = address->GetItem(x);
            item->Position.Should().Be(0);
            item->BaseAddress.Should().Be(expectedAddress);
            item->Size.Should().Be(Math.Min(LocatorHeader.LengthOfPreallocatedChunks, remaining - totalSize));
            expectedAddress += item->Size;
            totalSize += item->Size;
        }

        totalSize.Should().Be(remaining);
    }

    [Fact]
    public void Find_ShouldReturnCachedAddress_WhenCalledTwice()
    {
        // Act
        LocatorHeader* firstAddress = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason firstReason);
        LocatorHeader* secondAddress = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason secondReason);

        // Assert
        ((nuint)firstAddress).Should().NotBe((nuint)0);
        firstReason.Should().Be(LocatorHeaderFinder.FindReason.Created);

        ((nuint)secondAddress).Should().NotBe((nuint)0);
        secondReason.Should().Be(LocatorHeaderFinder.FindReason.Cached);

        ((nuint)firstAddress).Should().Be((nuint)secondAddress);
    }

    [Fact]
    public void OpenOrCreate_ShouldElectSingleCreator_WhenRacing()
    {
        const int threadCount = 8;
        for (int round = 0; round < 20; round++)
        {
            var maps = new IMemoryMappedFile[threadCount];
            var errors = new List<Exception>();
            using var barrier = new Barrier(threadCount);
            var threads = Enumerable.Range(0, threadCount).Select(x => new Thread(() =>
            {
                barrier.SignalAndWait();
                try { maps[x] = LocatorHeaderFinder.OpenOrCreateMemoryMappedFile(); }
                catch (Exception e) { lock (errors) errors.Add(e); }
            })).ToArray();

            foreach (var thread in threads) thread.Start();
            foreach (var thread in threads) thread.Join();

            try
            {
                errors.Should().BeEmpty();
                maps.Count(x => x is { AlreadyExisted: false }).Should().Be(1);
            }
            finally
            {
                // Joiners first, so the creator's view (and on Unix, its file) goes last.
                foreach (var map in maps.Where(x => x is { AlreadyExisted: true })) map.Dispose();
                foreach (var map in maps.Where(x => x is { AlreadyExisted: false })) map.Dispose();
            }
        }
    }

    [Fact]
    public void Find_ShouldIgnoreLocatorLeftByEarlierProcess()
    {
        if (Polyfills.IsWindows())
            return; // Named mappings die with their process on Windows.

        // Arrange: a locator file with our PID that no library instance holds open (left by an earlier process),
        // pointing at garbage.
        var path = Path.Combine(UnixMemoryMappedFile.BaseDir, LocatorHeaderFinder.GetLocatorName()!.TrimStart('/'));
        using (var map = LocatorHeaderFinder.OpenOrCreateMemoryMappedFile())
        {
            ((LocatorHeader*)map.Data)->ThisAddress = (LocatorHeader*)0x1234;
            File.Copy(path, path + ".stale");
        }

        File.Move(path + ".stale", path);

        // Act
        LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

        // Assert
        reason.Should().Be(LocatorHeaderFinder.FindReason.Created);
        ((nuint)address).Should().NotBe((nuint)0x1234);
        ((nuint)LocatorHeader.ReadThisAddress(address)).Should().Be((nuint)address);
        LocatorHeaderFinder.Reset();
    }

    [Fact]
    public void Find_ShouldIgnoreLockedLocatorOfEarlierProcessWithOurPid()
    {
        if (!Polyfills.IsLinux() && !Polyfills.IsMacOS())
            return;

        // The name carries our start time, so an earlier process with our PID used another name.
        var startTime = LocatorHeaderFinder.GetProcessStartTime();
        startTime.Should().NotBeNull();
        LocatorHeaderFinder.GetLocatorName().Should().EndWith($", Start {startTime}");

        // That process's locator, still locked by a child it forked before exiting, and pointing into the
        // exited process.
        using (LocatorHeaderFinder.OpenOrCreateMemoryMappedFile()) { } // Creates the directory.
        var stalePath = Path.Combine(UnixMemoryMappedFile.BaseDir,
            $"Reloaded.Memory.Buffers.MemoryBuffer, PID {Polyfills.GetProcessId()}, Start {startTime - 1}");
        var contents = new byte[Cached.GetAllocationGranularity()];
        BitConverter.GetBytes((ulong)0x1234).CopyTo(contents, 0);
        File.WriteAllBytes(stalePath, contents);
        try
        {
            using var child = new FileStream(stalePath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            Posix.flock((int)child.SafeFileHandle.DangerousGetHandle(), Posix.LOCK_SH).Should().Be(0);

            LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

            reason.Should().Be(LocatorHeaderFinder.FindReason.Created);
            ((nuint)address).Should().NotBe((nuint)0x1234);
        }
        finally
        {
            File.Delete(stalePath);
            LocatorHeaderFinder.Reset();
        }
    }

    [Fact]
    public void Find_ShouldKeepLocatorPrivate_WhenStartTimeIsUnavailable()
    {
        if (!Polyfills.IsLinux() && !Polyfills.IsMacOS())
            return;

        // An earlier process with our PID that couldn't read its start time either left its locator under the
        // PID-only name, still locked by a child it forked, and pointing into the exited process.
        using (LocatorHeaderFinder.OpenOrCreateMemoryMappedFile()) { } // Creates the directory.
        var pid = Polyfills.GetProcessId();
        var stalePath = Path.Combine(UnixMemoryMappedFile.BaseDir, $"Reloaded.Memory.Buffers.MemoryBuffer, PID {pid}");
        var contents = new byte[Cached.GetAllocationGranularity()];
        BitConverter.GetBytes((ulong)0x1234).CopyTo(contents, 0);
        File.WriteAllBytes(stalePath, contents);
        var getProcessStartTime = LocatorHeaderFinder.s_getProcessStartTime;
        try
        {
            using var child = new FileStream(stalePath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            Posix.flock((int)child.SafeFileHandle.DangerousGetHandle(), Posix.LOCK_SH).Should().Be(0);

            LocatorHeaderFinder.s_getProcessStartTime = () => null;
            LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

            // A private locator: usable, not the stale one, and no shared locator file for us.
            reason.Should().Be(LocatorHeaderFinder.FindReason.Created);
            ((nuint)address).Should().NotBe((nuint)0x1234);
            ((nuint)LocatorHeader.ReadThisAddress(address)).Should().Be((nuint)address);
            Directory.EnumerateFiles(UnixMemoryMappedFile.BaseDir).Select(Path.GetFileName).Should()
                .NotContain(x => x!.StartsWith($"Reloaded.Memory.Buffers.MemoryBuffer, PID {pid}, ", StringComparison.Ordinal));
            BitConverter.ToUInt64(File.ReadAllBytes(stalePath), 0).Should().Be(0x1234UL);
        }
        finally
        {
            LocatorHeaderFinder.s_getProcessStartTime = getProcessStartTime;
            File.Delete(stalePath);
            LocatorHeaderFinder.Reset();
        }
    }

    [Fact]
    public void ParseStatStartTime_ShouldCountFieldsFromTheEndOfTheCommandName()
    {
        LocatorHeaderFinder.ParseStatStartTime("1234 (a) b (c) d) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 424242 20 21\n")
            .Should().Be(424242UL);
        LocatorHeaderFinder.ParseStatStartTime("1234 (short) S 1 2").Should().BeNull();

        if (!Polyfills.IsLinux())
            return;

        var stat = File.ReadAllText("/proc/self/stat");
        var expected = ulong.Parse(stat.Substring(stat.LastIndexOf(')') + 2).Split(' ')[19]);
        LocatorHeaderFinder.GetProcessStartTime().Should().Be(expected);
    }

    [Fact]
    public void GetLockState_ShouldTellInUseFromAbandoned()
    {
        if (Polyfills.IsWindows())
            return;

        var path = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N"));
        try
        {
            using (var creator = new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.ReadWrite | FileShare.Delete))
            {
                Posix.flock((int)creator.SafeFileHandle.DangerousGetHandle(), Posix.LOCK_SH).Should().Be(0);
                using var check = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                UnixMemoryMappedFile.GetLockState((int)check.SafeFileHandle.DangerousGetHandle())
                    .Should().Be(UnixMemoryMappedFile.LockState.InUse);
            }

            using var afterExit = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            UnixMemoryMappedFile.GetLockState((int)afterExit.SafeFileHandle.DangerousGetHandle())
                .Should().Be(UnixMemoryMappedFile.LockState.Abandoned);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void EnsurePrivateDirectory_ShouldRefuseDirectoriesWritableByOthers()
    {
        if (Polyfills.IsWindows())
            return;

        // A directory of our own, laid out like BaseDir, so the real one is not disturbed.
        var userDir = Path.Combine(Path.GetTempPath(), $".reloaded-dir-mode-test-{Guid.NewGuid():N}");
        var baseDir = Path.Combine(userDir, "memory.buffers");
        try
        {
            UnixMemoryMappedFile.EnsurePrivateDirectory(baseDir);
            GetPermissions(userDir).Should().Be(0x1C0); // 0700

            // Readable by others: tightened.
            Posix.chmod(userDir, 0x1ED).Should().Be(0); // 0755
            UnixMemoryMappedFile.EnsurePrivateDirectory(baseDir);
            GetPermissions(userDir).Should().Be(0x1C0);

            // Writable by group or others, either directory: refused and left as it is.
            Posix.chmod(userDir, 0x1F8).Should().Be(0); // 0770
            Action ensure = () => UnixMemoryMappedFile.EnsurePrivateDirectory(baseDir);
            ensure.Should().Throw<UnauthorizedAccessException>();
            GetPermissions(userDir).Should().Be(0x1F8);

            Posix.chmod(userDir, 0x1C0).Should().Be(0);
            Posix.chmod(baseDir, 0x1C3).Should().Be(0); // 0703
            ensure.Should().Throw<UnauthorizedAccessException>();
        }
        finally
        {
            Directory.Delete(userDir, true);
        }
    }

    private static int GetPermissions(string path)
    {
        var status = stackalloc byte[256];
        Posix.SystemNativeLStat(path, status).Should().Be(0);
        return *(int*)(status + 4) & 0x1FF;
    }

    [Fact]
    public void EnsurePrivateDirectory_ShouldRefuseDirectoryWhoseModeIsUnavailable()
    {
        if (Polyfills.IsWindows())
            return;

        // A directory of our own, laid out like BaseDir, so the real one is not disturbed.
        var userDir = Path.Combine(Path.GetTempPath(), $".reloaded-dir-mode-test-{Guid.NewGuid():N}");
        var baseDir = Path.Combine(userDir, "memory.buffers");
        try
        {
            UnixMemoryMappedFile.EnsurePrivateDirectory(baseDir);
            Posix.chmod(userDir, 0x1ED).Should().Be(0); // 0755

            // As on runtimes older than .NET 7 without stat: refused, and its mode left as it is.
            UnixMemoryMappedFile.s_directoryModeUnavailableForTest = true;
            Action ensure = () => UnixMemoryMappedFile.EnsurePrivateDirectory(baseDir);
            ensure.Should().Throw<UnixMemoryMappedFile.DirectoryModeUnavailableException>();
            GetPermissions(userDir).Should().Be(0x1ED);
        }
        finally
        {
            UnixMemoryMappedFile.s_directoryModeUnavailableForTest = false;
            Directory.Delete(userDir, true);
        }
    }

    [Fact]
    public void Find_ShouldKeepLocatorPrivate_WhenDirectoryModeIsUnavailable()
    {
        if (!Polyfills.IsLinux() && !Polyfills.IsMacOS())
            return;

        using (LocatorHeaderFinder.OpenOrCreateMemoryMappedFile()) { } // Creates the directory.
        try
        {
            UnixMemoryMappedFile.s_directoryModeUnavailableForTest = true;
            LocatorHeader* address = LocatorHeaderFinder.Find(out LocatorHeaderFinder.FindReason reason);

            // A private locator: usable, and no shared locator file for us.
            reason.Should().Be(LocatorHeaderFinder.FindReason.Created);
            ((nuint)LocatorHeader.ReadThisAddress(address)).Should().Be((nuint)address);
            File.Exists(Path.Combine(UnixMemoryMappedFile.BaseDir, LocatorHeaderFinder.GetLocatorName()!.TrimStart('/'))).Should().BeFalse();
        }
        finally
        {
            UnixMemoryMappedFile.s_directoryModeUnavailableForTest = false;
            LocatorHeaderFinder.Reset();
        }
    }

    [Fact]
    public void BaseDir_ShouldBePrivateToUser()
    {
        if (Polyfills.IsWindows())
            return;

        using var map = LocatorHeaderFinder.OpenOrCreateMemoryMappedFile();
        var userDir = Path.GetDirectoryName(UnixMemoryMappedFile.BaseDir)!;
        userDir.Should().EndWith($".reloaded-{Posix.getuid()}");
#if NET7_0_OR_GREATER
        File.GetUnixFileMode(userDir).Should().Be(UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
#endif
    }

    [Fact]
    public void SystemNativeLStat_ShouldReportOwnerAndType()
    {
        if (Polyfills.IsWindows())
            return;

        // The ownership checks read Mode and Uid at fixed offsets of the runtime's FileStatus.
        using var map = LocatorHeaderFinder.OpenOrCreateMemoryMappedFile();
        var status = stackalloc byte[256];
        Posix.SystemNativeLStat(UnixMemoryMappedFile.BaseDir, status).Should().Be(0);
        (*(int*)(status + 4) & 0xF000).Should().Be(0x4000);
        (*(uint*)(status + 8)).Should().Be(Posix.getuid());
    }

    [Fact]
    public void CleanupPosix_ShouldDeleteFullPathOfAbandonedFilesOnly()
    {
        if (Polyfills.IsWindows())
            return;

        var directory = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        try
        {
            // A file nobody holds open (its creator exited), and one whose creator still holds it locked.
            var stale = Path.Combine(directory, $"Reloaded.Memory.Buffers.MemoryBuffer, PID {int.MaxValue}");
            var live = Path.Combine(directory, $"Reloaded.Memory.Buffers.MemoryBuffer, PID {Polyfills.GetProcessId()}");
            File.WriteAllText(stale, "");
            using var liveStream = new FileStream(live, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.ReadWrite | FileShare.Delete);
            Posix.flock((int)liveStream.SafeFileHandle.DangerousGetHandle(), Posix.LOCK_SH).Should().Be(0);

            var deleted = new List<string>();
            LocatorHeaderFinder.CleanupPosix(directory, deleted.Add);

            deleted.Should().Equal(stale);
        }
        finally
        {
            Directory.Delete(directory, true);
        }
    }
}
