use crate::structs::errors::BufferAllocationError;
use crate::utilities::{cached::get_sys_info, mathematics};
use core::cmp::max;

/// Settings to pass to the buffer allocator.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct BufferAllocatorSettings {
    /// Minimum address of the allocation.
    pub min_address: usize,

    /// Maximum address of the allocation.
    pub max_address: usize,

    /// Required size of the data.
    pub size: u32,

    /// Process to allocate memory in.
    /// Stored as process id.
    pub target_process_id: u32,

    /// Amount of times library should retry after failing to allocate a region.
    ///
    /// # Remarks
    /// This is useful when there's high memory pressure, meaning pages become unavailable between the time
    /// they are found and the time we try to allocate them.
    pub retry_count: i32,

    /// Whether to use brute force to find a suitable address.
    ///
    /// # Remarks
    ///
    /// In the original library, this was for some reason only ever needed in FFXIV under Wine; and was contributed
    /// (prior to rewrite) by the Dalamud folks. In Wine and on FFXIV *only*; this was ever the case.
    /// Inclusion of a brute force approach is a last ditch workaround for that.
    ///
    /// This setting is only used on Windows targets today.
    pub brute_force: bool,
}

impl BufferAllocatorSettings {
    /// Initializes the buffer allocator with default settings.
    pub fn new() -> Self {
        let sys_info = get_sys_info();
        Self {
            min_address: 0,
            max_address: sys_info.max_address,
            size: 4096,
            target_process_id: sys_info.this_process_id,
            retry_count: 8,
            brute_force: true,
        }
    }

    /// Creates settings such that the returned buffer will always be within `proximity` bytes of `target`.
    ///
    /// # Arguments
    ///
    /// * `proximity` - Max proximity (number of bytes) to target.
    /// * `target` - Target address.
    /// * `size` - Size required in the settings.
    ///
    /// # Returns
    ///
    /// * `BufferAllocatorSettings` - Settings that would satisfy this search.
    ///
    /// # Remarks
    ///
    /// Sizes that do not fit in a `u32` are capped at `u32::MAX`, which no allocation can satisfy,
    /// so the request fails instead of returning a smaller buffer than asked for.
    pub fn from_proximity(proximity: usize, target: usize, size: usize) -> Self {
        Self {
            max_address: mathematics::add_with_overflow_cap(target, proximity),
            min_address: mathematics::subtract_with_underflow_cap(target, proximity),
            size: u32::try_from(size).unwrap_or(u32::MAX),
            ..Self::new()
        }
    }

    /// Sanitizes the input values.
    ///
    /// # Errors
    ///
    /// Returns an error if the size, rounded up to the allocation granularity, does not fit in a `u32`.
    pub fn sanitize(&mut self) -> Result<(), BufferAllocationError> {
        // On Windows, VirtualAlloc treats 0 as 'any address', we might aswell avoid this out the gate.
        let sys_info = get_sys_info();
        if cfg!(windows) && (self.min_address < sys_info.allocation_granularity as usize) {
            self.min_address = sys_info.allocation_granularity as usize;
        }

        let size = max(self.size, 1) as usize;
        let rounded = mathematics::checked_round_up(size, sys_info.allocation_granularity as usize)
            .and_then(|x| u32::try_from(x).ok());

        match rounded {
            Some(rounded) => {
                self.size = rounded;
                Ok(())
            }
            None => Err(BufferAllocationError::new(
                *self,
                "Size is too large: it does not fit in 32 bits once rounded up to the allocation granularity",
            )),
        }
    }
}

impl Default for BufferAllocatorSettings {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::utilities::cached::get_sys_info;

    #[test]
    fn test_default_settings() {
        let settings = BufferAllocatorSettings::new();
        assert_eq!(settings.min_address, 0);
        assert_eq!(settings.max_address, get_sys_info().max_address);
        assert_eq!(settings.size, 4096);
        assert_eq!(settings.target_process_id, get_sys_info().this_process_id);
        assert_eq!(settings.retry_count, 8);
        assert!(settings.brute_force);
    }

    #[test]
    fn test_from_proximity() {
        let proximity: usize = 1000;
        let target: usize = 2000;
        let size: usize = 3000;
        let settings = BufferAllocatorSettings::from_proximity(proximity, target, size);

        assert_eq!(
            settings.max_address,
            mathematics::add_with_overflow_cap(target, proximity)
        );
        assert_eq!(
            settings.min_address,
            mathematics::subtract_with_underflow_cap(target, proximity)
        );
        assert_eq!(settings.size, size as u32);
        assert_eq!(settings.target_process_id, get_sys_info().this_process_id);
        assert_eq!(settings.retry_count, 8);
        assert!(settings.brute_force);
    }

    #[test]
    fn test_sanitize() {
        let mut settings = BufferAllocatorSettings::new();
        settings.min_address = 0;
        settings.size = 1;

        settings.sanitize().unwrap();

        if cfg!(windows) {
            assert_eq!(
                settings.min_address,
                get_sys_info().allocation_granularity as usize
            );
        } else {
            assert_eq!(settings.min_address, 0);
        }

        assert_eq!(
            settings.size,
            mathematics::round_up(
                max(1, 1) as usize,
                get_sys_info().allocation_granularity as usize
            ) as u32
        );
    }

    #[test]
    fn sanitize_should_reject_sizes_that_overflow_when_rounded() {
        let mut settings = BufferAllocatorSettings::new();
        settings.size = u32::MAX;

        assert!(settings.sanitize().is_err());
        assert_eq!(settings.size, u32::MAX);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn from_proximity_should_not_truncate_large_sizes() {
        let settings = BufferAllocatorSettings::from_proximity(1000, 2000, 0x1_0000_1000);
        assert_eq!(settings.size, u32::MAX);
    }
}
