using System.ComponentModel;
using System.Runtime.InteropServices;
#if NET5_0_OR_GREATER
using System.Runtime.Versioning;
#endif

namespace Reloaded.Memory.Buffers.Native;

#if NET5_0_OR_GREATER
[SupportedOSPlatform("windows")]
#endif
internal partial class WindowsMemoryMappedFile : IMemoryMappedFile
{
    private const uint PAGE_EXECUTE_READWRITE = 0x40;
    private const uint FILE_MAP_ALL_ACCESS = 0xF001F;
    private const uint FILE_MAP_EXECUTE = 0x20;
    private const int ERROR_ALREADY_EXISTS = 183;

    public bool AlreadyExisted { get; }
    public unsafe byte* Data { get; }
    public int Length { get; }
    public string FileName { get; }

    private nint _mappingHandle;
    private nint _view;

    public unsafe WindowsMemoryMappedFile(string name, int length)
    {
        FileName = name;
        Length = length;

        // CreateFileMapping returns the existing object if the name is already taken and reports that
        // with ERROR_ALREADY_EXISTS. That makes exactly one library instance the creator even when several
        // race their first lookup, and avoids throwing (and catching) an exception on the first lookup.
        _mappingHandle = CreateFileMappingW(-1, 0, PAGE_EXECUTE_READWRITE, 0, (uint)length, name);
        var error = Marshal.GetLastWin32Error();
        if (_mappingHandle == 0)
            throw new Win32Exception(error);

        AlreadyExisted = error == ERROR_ALREADY_EXISTS;
        _view = MapViewOfFile(_mappingHandle, FILE_MAP_ALL_ACCESS | FILE_MAP_EXECUTE, 0, 0, (nuint)length);
        if (_view == 0)
        {
            error = Marshal.GetLastWin32Error();
            CloseHandle(_mappingHandle);
            _mappingHandle = 0;
            throw new Win32Exception(error);
        }

        Data = (byte*)_view;
    }

    /// <inheritdoc />
    public void Dispose()
    {
        if (_view != 0)
        {
            UnmapViewOfFile(_view);
            _view = 0;
        }

        if (_mappingHandle != 0)
        {
            CloseHandle(_mappingHandle);
            _mappingHandle = 0;
        }
    }

#if NET7_0_OR_GREATER
    [LibraryImport("kernel32.dll", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint CreateFileMappingW(nint hFile, nint lpFileMappingAttributes, uint flProtect,
        uint dwMaximumSizeHigh, uint dwMaximumSizeLow, string lpName);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    private static partial nint MapViewOfFile(nint hFileMappingObject, uint dwDesiredAccess, uint dwFileOffsetHigh,
        uint dwFileOffsetLow, nuint dwNumberOfBytesToMap);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UnmapViewOfFile(nint lpBaseAddress);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool CloseHandle(nint hObject);
#else
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern nint CreateFileMappingW(nint hFile, nint lpFileMappingAttributes, uint flProtect,
        uint dwMaximumSizeHigh, uint dwMaximumSizeLow, string lpName);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern nint MapViewOfFile(nint hFileMappingObject, uint dwDesiredAccess, uint dwFileOffsetHigh,
        uint dwFileOffsetLow, nuint dwNumberOfBytesToMap);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool UnmapViewOfFile(nint lpBaseAddress);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(nint hObject);
#endif
}
