use crate::internal::buffer_allocator::allocate;
use crate::structs::errors::ItemAllocationError;
use crate::structs::internal::LocatorItem;
use crate::structs::params::BufferAllocatorSettings;
use crate::structs::SafeLocatorItem;
use crate::utilities::cached::get_sys_info;
use core::cmp::{max, min};
use core::mem::size_of;
use core::ptr::{addr_of, null_mut};
use core::sync::atomic::{AtomicI32, AtomicPtr, AtomicU8, Ordering};

/// Static length of this locator.
pub(crate) const LENGTH: usize = 4096;

/// Length of buffers preallocated in this locator.
///
/// # Remarks
///
/// On Windows there is an allocation granularity (normally 64KB) which means that
/// minimum amount of bytes you can allocate is 64KB; even if you only need 1 byte.
///
/// Our locator is a 4096 byte structure which means that it would be a waste to not
/// do anything with the remaining data. So we chunk the remaining data by this amount
/// and pre-register them as buffers.
pub(crate) const LENGTH_OF_PREALLOCATED_CHUNKS: u32 = 16384;

/// Returns the maximum possible amount of items in this locator.
pub(crate) const MAX_ITEM_COUNT: u32 =
    ((LENGTH - size_of::<LocatorHeader>()) / size_of::<LocatorItem>()) as u32;

/// Represents the header of an individual memory locator.
///
/// The layout is shared with other implementations of the library (such as the C# one) that open
/// the same locator in the same process; see the buffer locator specification.
#[repr(C)]
pub struct LocatorHeader {
    /// Address of this header in memory.
    ///
    /// Written last when the header is initialised, so that other library instances that open the
    /// same shared mapping can treat a non-null value as "ready".
    pub this_address: AtomicPtr<LocatorHeader>,

    /// Address of the next locator in memory, or null.
    ///
    /// Read without the lock, so it is only set once the next locator is fully initialised.
    pub next_locator_ptr: AtomicPtr<LocatorHeader>,
    pub is_locked: AtomicI32,
    pub flags: u8,

    /// Number of items, at the offset the specification uses. See [`Self::num_items`].
    num_items: AtomicU8,
    reserved: u8,

    /// Copy of the item count at the offset used by C# releases up to 3.0.x, which placed the
    /// count in the last byte of the header. The C# library keeps both in sync and reads the larger
    /// of the two, so we do the same to stay consistent with any copy of it in this process.
    legacy_num_items: AtomicU8,
}

impl LocatorHeader {
    /// Creates a new LocatorHeader instance.
    #[allow(clippy::new_without_default)]
    #[cfg(test)]
    pub fn new() -> Self {
        LocatorHeader {
            this_address: AtomicPtr::new(null_mut()),
            next_locator_ptr: AtomicPtr::new(null_mut()),
            is_locked: AtomicI32::new(0),
            flags: 0,
            num_items: AtomicU8::new(0),
            reserved: 0,
            legacy_num_items: AtomicU8::new(0),
        }
    }

    /// Initializes the locator header values at a specific address.
    /// # Arguments
    ///
    /// * `length` - Number of bytes available.
    ///
    /// # Remarks
    ///
    /// `this_address` is written last (with release ordering): other library instances that open
    /// the same shared mapping wait for it to become non-null before they use the header.
    pub(crate) fn initialize(&mut self, length: usize) {
        let this = self as *mut LocatorHeader;
        self.set_default_values();
        let remaining_bytes = (length - LENGTH) as u32;

        // We allocate to allocation_granularity, however, under some platforms (*cough* M1 macOS)
        // W^X policy is enforced, in which case, we cannot allocate executable memory here,
        // as the header would also be affected.

        // We will use the remaining space for more headers on these affected platforms, and
        // on non-W^X platforms, we will use it for buffers.
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        Self::initialize_remaining_space_as_headers(this, remaining_bytes);

        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        self.initialize_remaining_space_as_buffers(remaining_bytes);

        self.this_address.store(this, Ordering::Release);
    }

    fn set_default_values(&mut self) {
        *self.next_locator_ptr.get_mut() = null_mut();
        *self.is_locked.get_mut() = 0;
        self.flags = 0;
        self.set_num_items(0);
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    fn initialize_remaining_space_as_buffers(&mut self, mut remaining_bytes: u32) {
        let mut num_items = 0u8;
        unsafe {
            let mut buffer_address = (self as *mut LocatorHeader as *mut u8).add(LENGTH);
            let mut current_item = self.get_first_item();

            while remaining_bytes > 0 {
                let this_length = min(LENGTH_OF_PREALLOCATED_CHUNKS, remaining_bytes);
                current_item.write(LocatorItem::new(buffer_address as usize, this_length));
                current_item = current_item.add(1);
                buffer_address = buffer_address.add(this_length as usize);
                remaining_bytes -= this_length;
                num_items += 1;
            }
        }

        self.set_num_items(num_items);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn initialize_remaining_space_as_headers(header: *mut LocatorHeader, mut remaining_bytes: u32) {
        unsafe {
            let mut current_header = header;
            while remaining_bytes >= LENGTH as u32 {
                let next_header = (current_header as *mut u8).add(LENGTH) as *mut LocatorHeader;
                (*next_header).set_default_values();
                *(*next_header).this_address.get_mut() = next_header;
                *(*current_header).next_locator_ptr.get_mut() = next_header;
                current_header = next_header;
                remaining_bytes -= LENGTH as u32;
            }
        }
    }

    /// Returns the version represented by the first 3 bits of `flags`.
    #[allow(dead_code)]
    pub fn version(&self) -> u8 {
        self.flags & 0x07
    }

    /// Sets the version represented by the first 3 bits of `flags`.
    #[allow(dead_code)]
    pub fn set_version(&mut self, value: u8) {
        self.flags = (self.flags & 0xF8) | (value & 0x07);
    }

    /// Returns the number of items in this locator.
    ///
    /// The count only ever grows, and an older C# copy of the library only updates the legacy
    /// byte, so this returns the larger of the two copies.
    pub fn num_items(&self) -> u8 {
        max(
            self.num_items.load(Ordering::Acquire),
            self.legacy_num_items.load(Ordering::Acquire),
        )
    }

    /// Sets the number of items in this locator, in both the specification and the legacy byte.
    ///
    /// The release ordering publishes the items below the new count to [`Self::num_items`] readers.
    pub(crate) fn set_num_items(&self, value: u8) {
        self.legacy_num_items.store(value, Ordering::Release);
        self.num_items.store(value, Ordering::Release);
    }

    /// Returns true if next locator is present.
    pub fn has_next_locator(&self) -> bool {
        !self.next_locator_ptr.load(Ordering::Acquire).is_null()
    }

    /// Returns true if this buffer is full.
    pub fn is_full(&self) -> bool {
        self.num_items() as usize >= MAX_ITEM_COUNT as usize
    }

    /// Tries to acquire the lock.
    ///
    /// Returns: True if the lock was successfully acquired, false otherwise.
    pub fn try_lock(&self) -> bool {
        // Since Rust doesn't have a direct equivalent of C#'s `Interlocked.CompareExchange`,
        // we need to use the atomic operations from the `std::sync::atomic` module.
        self.is_locked
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Acquires the lock, blocking until it can do so.
    pub fn lock(&self) {
        while !self.try_lock() {
            #[cfg(all(feature = "std", not(unix), not(windows)))]
            {
                std::thread::yield_now();
            }

            #[cfg(unix)]
            unsafe {
                libc::sched_yield();
            }

            #[cfg(windows)]
            unsafe {
                windows_sys::Win32::System::Threading::SwitchToThread();
            }
        }
    }

    /// Unlocks the object in a thread-safe manner.
    ///
    /// # Panics
    ///
    /// If the buffer is already unlocked, this error is thrown.
    /// It is only thrown in debug mode.
    pub fn unlock(&self) {
        // Set _is_locked to 0 and return the original value.
        let original = self.is_locked.swap(0, Ordering::AcqRel);

        // If the original value was already 0, something went wrong.
        debug_assert_ne!(
            original, 0,
            "Attempted to unlock a LocatorHeader that wasn't locked"
        );
    }

    /// Gets the first item.
    pub fn get_first_item(&self) -> *mut LocatorItem {
        // Add 1 to the address to get the address of the first item.
        unsafe { (self as *const LocatorHeader).add(1) as *mut LocatorItem }
    }

    /// Gets the item at a specific index.
    ///
    /// index: Index to get item at.
    pub fn get_item(&self, index: usize) -> *mut LocatorItem {
        unsafe { self.get_first_item().add(index) }
    }

    /// Gets the first available item with a lock.
    ///
    /// # Arguments
    ///
    /// * `size` - Required size of the buffer.
    /// * `min_address` - Minimum address for the allocation.
    /// * `max_address` - Maximum address for the allocation.
    ///
    /// # Safety
    ///
    /// Uses raw pointers, thus is technically unsafe.
    ///
    /// # Returns
    ///
    /// Returns a locked locator item. Make sure to properly dispose of it using the appropriate method,
    /// as disposing will release the lock.
    pub unsafe fn get_first_available_item_locked(
        &self,
        size: u32,
        min_address: usize,
        max_address: usize,
    ) -> Option<SafeLocatorItem> {
        let first_item = self.get_first_item();
        for index in 0..self.num_items() as usize {
            let item = first_item.add(index);

            // Only the holder of an item's lock changes its position, so the free space is only
            // checked once we hold the lock; a check made before taking it can be out of date.
            // Until then, touch nothing but the lock word.
            let is_taken = &*addr_of!((*item).is_taken);
            if is_taken.load(Ordering::Relaxed) != 0
                || is_taken
                    .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_err()
            {
                continue;
            }

            if (*item).can_use(size, min_address, max_address) {
                return Some(SafeLocatorItem::new(item));
            }

            is_taken.store(0, Ordering::Release);
        }

        None
    }

    /// Tries to allocate an additional item in the header, if possible.
    ///
    /// # Arguments
    ///
    /// * `size` - Required size of buffer.
    /// * `min_address` - Minimum address for the allocation.
    /// * `max_address` - Maximum address for the allocation.
    ///
    /// # Returns
    ///
    /// Returns the successfully allocated buffer (locked) wrapped in an Option.
    ///
    /// # Remarks
    ///
    /// If an item can't be allocated, there are simply no slots left.
    ///
    /// # Errors
    ///
    /// If the memory cannot be allocated within the needed constraints, this function will return `Err(MemoryBufferAllocationException)`.
    pub fn try_allocate_item(
        &self,
        size: u32,
        min_address: usize,
        max_address: usize,
    ) -> Result<SafeLocatorItem, ItemAllocationError> {
        if self.is_full() {
            return Err(ItemAllocationError::NoSpaceInHeader);
        }

        // Note: We don't need to check if an item was created while we were waiting for the lock,
        // because the item in question will be locked by the one who created it.
        // We only need to (re)check if there's space.
        let _guard = self.lock_guarded();

        if self.is_full() {
            return Err(ItemAllocationError::NoSpaceInHeader);
        }

        let mut settings = BufferAllocatorSettings::new();
        settings.min_address = min_address;
        settings.max_address = max_address;
        settings.size = size;

        match allocate(&mut settings) {
            Ok(allocated_memory) => {
                allocated_memory.lock();

                unsafe {
                    let index = self.num_items();
                    let target = self.get_item(index as usize);
                    target.write(allocated_memory);

                    // Publish the item only once it has been written.
                    self.set_num_items(index + 1);
                    Ok(SafeLocatorItem::new(target))
                }
            }
            Err(_) => Err(ItemAllocationError::CannotAllocateMemory),
        }
    }

    /// Gets the next header in the chain, allocating it if necessary.
    ///
    /// # Returns
    ///
    /// Result with the address of next header, or error string.
    ///
    pub fn get_next_locator(&self) -> Result<*mut LocatorHeader, &'static str> {
        // No-op if already exists.
        let next = self.next_locator_ptr.load(Ordering::Acquire);
        if !next.is_null() {
            return Ok(next);
        }

        let _guard = self.lock_guarded();

        // Check again, in case it was created while we were waiting for the lock.
        let next = self.next_locator_ptr.load(Ordering::Acquire);
        if !next.is_null() {
            return Ok(next);
        }

        // Allocate the next locator with the same allocator as the buffers: the space after the
        // header is registered as buffers, so it has to be executable like any other buffer.
        let sys_info = get_sys_info();
        let mut settings = BufferAllocatorSettings::new();
        settings.size = sys_info.allocation_granularity as u32;
        let allocation = allocate(&mut settings).map_err(|_| {
            "Failed to allocate memory for LocatorHeader. Is this process out of memory?"
        })?;

        // Fresh pages from the OS are zeroed, which is a valid (empty) header.
        // Initialise it fully before other threads can see it.
        let next = allocation.base_address.value as *mut LocatorHeader;
        unsafe { (*next).initialize(allocation.size as usize) };
        self.next_locator_ptr.store(next, Ordering::Release);
        Ok(next)
    }

    /// Acquires the lock and returns a guard that releases it when dropped, including when a
    /// panic unwinds through the caller.
    fn lock_guarded(&self) -> HeaderLockGuard<'_> {
        self.lock();
        HeaderLockGuard { header: self }
    }
}

/// Releases a [`LocatorHeader`] lock when dropped.
struct HeaderLockGuard<'a> {
    header: &'a LocatorHeader,
}

impl Drop for HeaderLockGuard<'_> {
    fn drop(&mut self) {
        self.header.unlock();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use crate::structs::internal::locator_header::{LENGTH, MAX_ITEM_COUNT};
    use crate::structs::internal::LocatorHeader;
    use crate::utilities::cached::get_sys_info;
    use crate::utilities::wrappers::Unaligned;
    use memoffset::offset_of;
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    use std::mem::{align_of, size_of};
    use std::sync::atomic::Ordering;

    // Ternary Operator
    macro_rules! expected_offset {
        ($true_value:expr, $false_value:expr) => {
            if size_of::<usize>() == 8 {
                $true_value
            } else {
                $false_value
            }
        };
    }

    /// Zeroed, suitably aligned memory for a header and whatever follows it.
    struct HeaderMemory {
        ptr: *mut u8,
        layout: Layout,
    }

    impl HeaderMemory {
        fn new(length: usize) -> Self {
            let layout = Layout::from_size_align(length, align_of::<LocatorHeader>()).unwrap();
            let ptr = unsafe { alloc_zeroed(layout) };
            assert!(!ptr.is_null());
            Self { ptr, layout }
        }

        fn header(&self) -> *mut LocatorHeader {
            self.ptr as *mut LocatorHeader
        }
    }

    impl Drop for HeaderMemory {
        fn drop(&mut self) {
            unsafe { dealloc(self.ptr, self.layout) };
        }
    }

    #[test]
    fn is_correct_size() {
        let expected = if size_of::<usize>() == 4 { 16 } else { 24 };
        assert_eq!(size_of::<LocatorHeader>(), expected);

        // Offsets from the buffer locator specification.
        assert_eq!(
            expected_offset!(0, 0),
            offset_of!(LocatorHeader, this_address)
        );
        assert_eq!(
            expected_offset!(8, 4),
            offset_of!(LocatorHeader, next_locator_ptr)
        );
        assert_eq!(
            expected_offset!(16, 8),
            offset_of!(LocatorHeader, is_locked)
        );
        assert_eq!(expected_offset!(20, 12), offset_of!(LocatorHeader, flags));
        assert_eq!(
            expected_offset!(21, 13),
            offset_of!(LocatorHeader, num_items)
        );
        assert_eq!(
            expected_offset!(23, 15),
            offset_of!(LocatorHeader, legacy_num_items)
        );
    }

    #[test]
    fn num_items_is_written_to_both_offsets_and_read_as_the_larger() {
        let memory = HeaderMemory::new(LENGTH);
        let header = memory.header();
        let spec_offset = expected_offset!(21, 13);
        let legacy_offset = expected_offset!(23, 15);

        unsafe {
            (*header).set_num_items(5);
            assert_eq!(*memory.ptr.add(spec_offset), 5);
            assert_eq!(*memory.ptr.add(legacy_offset), 5);

            // An older C# copy in the same process only bumps the legacy byte.
            *memory.ptr.add(legacy_offset) = 7;
            assert_eq!((*header).num_items(), 7);
        }
    }

    #[test]
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    fn initialize_gives_each_preallocated_buffer_its_own_memory() {
        let length = LENGTH + 3 * super::LENGTH_OF_PREALLOCATED_CHUNKS as usize + 100;
        let memory = HeaderMemory::new(length);
        let header = memory.header();

        unsafe {
            (*header).initialize(length);
            assert_eq!((*header).num_items(), 4);

            let mut expected_address = memory.ptr as usize + LENGTH;
            for index in 0..4 {
                let item = (*header).get_item(index);
                let expected_size = if index == 3 {
                    100
                } else {
                    super::LENGTH_OF_PREALLOCATED_CHUNKS
                };

                assert_eq!({ (*item).base_address.value }, expected_address);
                assert_eq!((*item).size, expected_size);
                assert_eq!((*item).position, 0);
                assert!(!(*item).is_taken());
                expected_address += expected_size as usize;
            }

            assert_eq!(expected_address, memory.ptr as usize + length);
        }
    }

    #[test]
    fn initialize_sets_this_address() {
        let memory = HeaderMemory::new(LENGTH);
        let header = memory.header();

        unsafe {
            (*header).initialize(LENGTH);
            assert_eq!((*header).this_address.load(Ordering::Acquire), header);
        }
    }

    #[test]
    fn has_correct_max_item_count() {
        let expected = if size_of::<usize>() == 4 { 255 } else { 203 };
        assert_eq!(MAX_ITEM_COUNT, expected);
    }

    #[test]
    fn try_lock_should_lock_header_when_lock_is_available() {
        // Arrange
        let header = LocatorHeader::new();

        // Act
        let result = header.try_lock();

        // Assert
        assert!(result);
        assert_eq!(1, header.is_locked.load(Ordering::Acquire));
    }

    #[test]
    fn try_lock_should_not_lock_header_when_lock_is_already_acquired() {
        // Arrange
        let header = LocatorHeader::new();
        header.try_lock();

        // Act
        let result = header.try_lock();

        // Assert
        assert!(!result);
        assert_eq!(1, header.is_locked.load(Ordering::Acquire));
    }

    #[test]
    fn lock_should_acquire_lock_when_lock_is_available() {
        // Arrange
        let header = LocatorHeader::new();

        // Act
        header.lock();

        // Assert
        assert_eq!(1, header.is_locked.load(Ordering::Acquire));
    }

    #[test]
    fn unlock_should_release_lock_when_header_is_locked() {
        // Arrange
        let header = LocatorHeader::new();
        header.lock();

        // Act
        header.unlock();

        // Assert
        assert_eq!(0, header.is_locked.load(Ordering::Acquire));
    }

    #[test]
    fn version_should_be_3_bits() {
        let mut header = LocatorHeader::new();

        for value in 0..8 {
            // 3 bits can represent 8 different values
            header.set_version(value);
            assert_eq!(header.version(), value);
        }

        // Values larger than 3 bits should overflow and only retain the least significant 3 bits
        header.set_version(8);
        assert_eq!(header.version(), 0);
    }

    #[cfg(debug_assertions)] // This code will only be compiled in debug mode
    #[test]
    #[should_panic(expected = "Attempted to unlock a LocatorHeader that wasn't locked")]
    fn unlock_should_throw_exception_when_header_is_not_locked() {
        let header = LocatorHeader::new();
        header.unlock();
    }

    /// Sets up a header with two items: [100, 150) and [200, 250), both with `position` used.
    unsafe fn header_with_two_items(memory: &HeaderMemory, position: u32) -> *mut LocatorHeader {
        let header = memory.header();
        (*header).this_address.store(header, Ordering::Release);
        (*header).set_num_items(2);

        let first_item = (*header).get_first_item();
        (*first_item).base_address = Unaligned::new(100);
        (*first_item).size = 50;
        (*first_item).position = position;

        let second_item = (*header).get_item(1);
        (*second_item).base_address = Unaligned::new(200);
        (*second_item).size = 50;
        (*second_item).position = position;
        header
    }

    #[test]
    fn get_first_available_item_locked_should_return_expected_result() {
        unsafe {
            // Arrange
            let memory = HeaderMemory::new(LENGTH);
            let header = header_with_two_items(&memory, 25);

            // Act
            let result = (*header).get_first_available_item_locked(25, 100, 300);

            // Assert
            assert!(result.is_some());
            let result = result.unwrap();
            let locator_item = result.item.get();
            let base_address = (*locator_item).base_address.value;
            assert_eq!(base_address, 100);
            assert!((*locator_item).is_taken());
        }
    }

    #[test]
    fn get_first_available_item_locked_should_skip_taken_items() {
        unsafe {
            // Arrange
            let memory = HeaderMemory::new(LENGTH);
            let header = header_with_two_items(&memory, 25);
            let first_item = (*header).get_first_item();
            (*first_item).lock();

            // Act
            let result = (*header).get_first_available_item_locked(25, 100, 300);

            // Assert
            let result = result.unwrap();
            assert_eq!({ (*result.item.get()).base_address.value }, 200);
            assert!((*first_item).is_taken());
        }
    }

    #[test]
    fn get_first_available_item_locked_should_release_items_that_do_not_fit() {
        unsafe {
            // Arrange
            let memory = HeaderMemory::new(LENGTH);
            let header = header_with_two_items(&memory, 30);

            // Act
            let result = (*header).get_first_available_item_locked(25, 100, 300);

            // Assert
            assert!(result.is_none());
            assert!(!(*(*header).get_item(0)).is_taken());
            assert!(!(*(*header).get_item(1)).is_taken());
        }
    }

    #[test]
    fn get_first_available_item_locked_should_return_null_if_no_available_item_because_size_is_insufficient(
    ) {
        unsafe {
            // Arrange
            let memory = HeaderMemory::new(LENGTH);
            let header = header_with_two_items(&memory, 30);

            // Act
            let result = (*header).get_first_available_item_locked(25, 100, 300);

            // Assert
            assert!(result.is_none());
        }
    }

    #[test]
    fn get_first_available_item_locked_should_return_null_if_no_available_item_because_no_buffer_fits_range(
    ) {
        unsafe {
            // Arrange
            let memory = HeaderMemory::new(LENGTH);
            let header = header_with_two_items(&memory, 0);

            // Act
            let result = (*header).get_first_available_item_locked(25, 0, 100);

            // Assert
            assert!(result.is_none());
        }
    }

    #[test]
    fn try_allocate_item_should_allocate_item_when_header_is_not_full_and_within_address_limits() {
        // Arrange
        let memory = HeaderMemory::new(LENGTH);
        let header = unsafe { &mut *memory.header() };
        header.initialize(LENGTH);

        let size = 100;
        let min_address = get_sys_info().max_address / 2;
        let max_address = get_sys_info().max_address;

        // Act
        let item_count = header.num_items();
        let result = header.try_allocate_item(size, min_address, max_address);
        assert_eq!(item_count + 1, header.num_items());

        // Assert
        assert!(result.is_ok());
        assert_eq!(0, header.is_locked.load(Ordering::Acquire));
        unsafe {
            let item = result.unwrap_unchecked();
            let address = (*item.item.get()).base_address.value;
            assert!(address >= min_address);
            assert!(address <= max_address);
        }
    }

    #[test]
    fn try_allocate_item_should_not_allocate_item_when_header_is_full() {
        // Arrange
        let memory = HeaderMemory::new(LENGTH);
        let header = unsafe { &mut *memory.header() };
        header.initialize(LENGTH);
        header.set_num_items(MAX_ITEM_COUNT as u8);

        let size = 100;
        let min_address = get_sys_info().max_address / 2;
        let max_address = get_sys_info().max_address;

        // Act
        let item_count = header.num_items();
        let result = header.try_allocate_item(size, min_address, max_address);
        assert_eq!(item_count, header.num_items());

        // Assert
        assert!(result.is_err());
    }

    #[test]
    fn try_allocate_item_should_not_allocate_item_when_outside_address_limits() {
        // Arrange
        let memory = HeaderMemory::new(LENGTH);
        let header = unsafe { &mut *memory.header() };
        header.initialize(LENGTH);

        let size = 100;
        let min_address = 0;
        let max_address = 10; // Set maxAddress to a small value to make allocation impossible

        // Act
        assert!(header
            .try_allocate_item(size, min_address, max_address)
            .is_err());
        assert_eq!(0, header.is_locked.load(Ordering::Acquire));
    }

    #[test]
    fn get_next_locator_should_allocate_when_newly_created() {
        // Arrange
        let memory = HeaderMemory::new(LENGTH);
        let header = unsafe { &mut *memory.header() };
        header.initialize(LENGTH);
        header.set_num_items(MAX_ITEM_COUNT as u8);

        // Act
        let next = header.get_next_locator().unwrap();
        let next_cached = header.get_next_locator().unwrap();

        // Assert
        assert_eq!(next as usize, next_cached as usize);
        assert_ne!(next as usize, 0);
        unsafe {
            assert_eq!((*next).this_address.load(Ordering::Acquire), next);
            assert!(!(*next).is_full());
        }
    }
}
