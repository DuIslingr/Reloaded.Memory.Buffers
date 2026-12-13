pub trait MemoryMappedFile {
    fn already_existed(&self) -> bool;
    unsafe fn data(&self) -> *mut u8;
    fn length(&self) -> usize;
    /// True if code may be written to and run from the mapping.
    fn executable(&self) -> bool;
}
