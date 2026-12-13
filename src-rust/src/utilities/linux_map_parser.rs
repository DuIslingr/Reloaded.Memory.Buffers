extern crate alloc;
use super::map_parser_utilities::{get_free_regions, MemoryMapEntry};
use alloc::ffi::CString;
use libc::c_void;
use libc::close;
use libc::open;
use libc::read;
use libc::O_RDONLY;

#[cfg(not(feature = "std"))]
use alloc::string::String;

#[cfg(not(feature = "std"))]
use alloc::vec::Vec;

/// Parses the contents of the /proc/{id}/maps file and returns a vector of memory mapping entries.
///
/// # Arguments
///
/// * `process_id` - The process id to get mapping ranges for.
///
/// # Returns
///
/// The memory mapping entries, or `None` if the maps file could not be read.
fn parse_memory_map_from_process_id(process_id: i32) -> Option<Vec<MemoryMapEntry>> {
    // Construct the path to the maps file for the given process ID.
    // no std!!
    let mut maps_path = String::from("/proc/");
    let mut buffer = itoa::Buffer::new();
    maps_path.push_str(buffer.format(process_id));
    maps_path.push_str("/maps");

    // Read the whole file. It is kept as bytes: mapped file paths need not be valid UTF-8.
    let all_lines = unsafe { read_to_end(&maps_path) }?;
    Some(parse_memory_map_from_lines(
        all_lines.split(|&x| x == b'\n'),
    ))
}

/// Parses the lines of a /proc/{id}/maps file and returns a vector of memory mapping entries.
///
/// # Arguments
///
/// * `lines` - The lines of the file.
fn parse_memory_map_from_lines<'a>(lines: impl Iterator<Item = &'a [u8]>) -> Vec<MemoryMapEntry> {
    lines.filter_map(parse_memory_map_entry).collect()
}

/// Parses a line from the /proc/self/maps file (or equivalent) and returns a memory mapping entry.
///
/// # Arguments
///
/// * `line` - A line from a memory maps file.
///
/// # Returns
///
/// This function returns a result which is:
///
/// * a memory map entry if the function succeeds,
/// * an error if the function fails.
fn parse_memory_map_entry(line: &[u8]) -> Option<MemoryMapEntry> {
    let address_range = line
        .split(|x| x.is_ascii_whitespace())
        .find(|x| !x.is_empty())?;

    let separator = address_range.iter().position(|&x| x == b'-')?;
    let start_address = parse_hex(&address_range[..separator])?;
    let end_address = parse_hex(&address_range[separator + 1..])?;
    Some(MemoryMapEntry::new(start_address, end_address))
}

fn parse_hex(text: &[u8]) -> Option<usize> {
    usize::from_str_radix(core::str::from_utf8(text).ok()?, 16).ok()
}

/// Returns all free regions based on the found regions.
///
/// # Arguments
///
/// * `process_id` - ID of the process to get regions for.
///
/// # Returns
///
/// The free regions, or `None` if the memory map of the process could not be read.
pub fn get_free_regions_from_process_id(process_id: i32) -> Option<Vec<MemoryMapEntry>> {
    let regions = parse_memory_map_from_process_id(process_id)?;
    Some(get_free_regions(&regions))
}

/// Reads a whole file, or returns `None` if it cannot be opened or read.
unsafe fn read_to_end(path: &str) -> Option<Vec<u8>> {
    const BUFFER_SIZE: usize = 131_072; // 128 KB
    let c_path = CString::new(path).ok()?;
    let fd = open(c_path.as_ptr(), O_RDONLY);
    if fd < 0 {
        return None;
    }

    let mut content = Vec::<u8>::with_capacity(BUFFER_SIZE);

    loop {
        content.reserve(BUFFER_SIZE);
        let current_len = content.len();
        let remaining_capacity = content.capacity() - current_len;

        let buffer_ptr = content.as_mut_ptr().add(current_len) as *mut c_void;
        let bytes_read = read(fd, buffer_ptr, remaining_capacity);
        if bytes_read < 0 {
            // Error occurred
            close(fd);
            return None;
        } else if bytes_read == 0 {
            // End of file
            break;
        } else {
            content.set_len(current_len + bytes_read as usize);
        }
    }

    close(fd);
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn parse_memory_map_entry_valid_line() {
        let line = "7f9c89991000-7f9c89993000 r--p 00000000 08:01 3932177                    /path/to/file";
        let result = parse_memory_map_entry(line.as_bytes()).unwrap();
        assert_eq!(result.start_address, 0x7f9c89991000);
        assert_eq!(result.end_address, 0x7f9c89993000);
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn parse_memory_map_entry_valid_line_32() {
        let line = "9c89900-9c89c00 r--p 00000000 08:01 3932177                    /path/to/file";
        let result = parse_memory_map_entry(line.as_bytes()).unwrap();
        assert_eq!(result.start_address, 0x9c89900);
        assert_eq!(result.end_address, 0x9c89c00);
    }

    #[test]
    fn parse_memory_map_entry_accepts_paths_that_are_not_utf8() {
        let line = b"7f9c8999-7f9c9999 r--p 00000000 08:01 3932177   /path/\xff\xfe";
        let result = parse_memory_map_entry(line).unwrap();
        assert_eq!(result.start_address, 0x7f9c8999);
        assert_eq!(result.end_address, 0x7f9c9999);
    }

    #[test]
    fn get_free_regions_from_process_id_returns_none_when_maps_cannot_be_read() {
        assert!(get_free_regions_from_process_id(-1).is_none());
    }

    #[test]
    fn get_free_regions_from_process_id_reads_own_maps() {
        let regions = get_free_regions_from_process_id(std::process::id() as i32).unwrap();
        assert!(!regions.is_empty());
    }

    #[test]
    #[should_panic]
    fn parse_memory_map_entry_invalid_line() {
        let line = "Invalid line";
        let _ = parse_memory_map_entry(line.as_bytes()).unwrap();
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn parse_memory_map_valid_lines() {
        let lines = [
            "7f9c89991000-7f9c89993000 r--p 00000000 08:01 3932177                    /path/to/file",
            "7f9c89994000-7f9c89995000 r--p 00000000 08:01 3932178                    /path/to/file"
        ];
        let result = parse_memory_map_from_lines(lines.iter().map(|x| x.as_bytes()));
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].start_address, 0x7f9c89991000);
        assert_eq!(result[0].end_address, 0x7f9c89993000);
        assert_eq!(result[1].start_address, 0x7f9c89994000);
        assert_eq!(result[1].end_address, 0x7f9c89995000);
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn parse_memory_map_valid_lines_32() {
        let lines = vec![
            "9c89900-9c89C00 r--p 00000000 08:01 3932177                    /path/to/file",
            "9c89C00-9c89E00 r--p 00000000 08:01 3932178                    /path/to/file",
        ];
        let result = parse_memory_map_from_lines(lines.iter().map(|x| x.as_bytes()));
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].start_address, 0x9c89900);
        assert_eq!(result[0].end_address, 0x9c89C00);
        assert_eq!(result[1].start_address, 0x9c89C00);
        assert_eq!(result[1].end_address, 0x9c89E00);
    }
}
