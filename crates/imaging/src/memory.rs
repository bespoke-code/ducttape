//! Memory limit derived from the physical memory of the machine.

/// Upper limit for the memory the application plans to use.
pub const MAX_AUTOMATIC_LIMIT: u64 = 4 << 30;
/// Limit used when the physical memory cannot be read.
const FALLBACK_LIMIT: u64 = 2 << 30;

/// Half of the physical memory, at most [`MAX_AUTOMATIC_LIMIT`].
///
/// Half leaves room for the operating system, the GPU preview and other
/// applications; on an 8 GB machine this gives the full 4 GB.
pub fn automatic_memory_limit() -> u64 {
    limit_for(physical_memory())
}

fn limit_for(physical: Option<u64>) -> u64 {
    physical
        .filter(|bytes| *bytes > 0)
        .map(|bytes| (bytes / 2).min(MAX_AUTOMATIC_LIMIT))
        .unwrap_or(FALLBACK_LIMIT)
}

#[cfg(target_os = "macos")]
fn physical_memory() -> Option<u64> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    String::from_utf8(output.stdout).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn physical_memory() -> Option<u64> {
    let total = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| parse_meminfo(&text));
    // A container limit is smaller than the host memory and wins.
    let limit = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    match (total, limit) {
        (Some(total), Some(limit)) => Some(total.min(limit)),
        (total, limit) => total.or(limit),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn physical_memory() -> Option<u64> {
    None
}

/// Gives the freed memory that the allocator keeps cached back to the
/// operating system. Call it after an import, a stitch or an export, when
/// the decode buffers of the frames are free.
pub fn release_free_memory() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: a null zone means all zones and a goal of 0 means as much as possible.
        #[allow(unsafe_code)]
        let released = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
        log::debug!("gave {released} bytes of freed memory back to the system");
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: malloc_trim only releases free heap pages; a pad of 0 keeps no reserve.
        #[allow(unsafe_code)]
        let released = unsafe { malloc_trim(0) } != 0;
        log::debug!("gave freed memory back to the system: {released}");
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_meminfo(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kibibytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kibibytes * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_half_the_memory_up_to_four_gigabytes() {
        assert_eq!(limit_for(Some(8 << 30)), 4 << 30);
        assert_eq!(limit_for(Some(32 << 30)), 4 << 30);
        assert_eq!(limit_for(Some(4 << 30)), 2 << 30);
        assert_eq!(limit_for(None), FALLBACK_LIMIT);
        assert_eq!(limit_for(Some(0)), FALLBACK_LIMIT);
    }

    #[test]
    fn meminfo_total_is_read_in_bytes() {
        let text = "MemTotal:        8048576 kB\nMemFree:          123456 kB\n";
        assert_eq!(parse_meminfo(text), Some(8_048_576 * 1024));
        assert_eq!(parse_meminfo("MemFree: 1 kB"), None);
    }

    #[test]
    fn freed_memory_goes_back_to_the_system_without_a_crash() {
        let frame = vec![1u8; 64 << 20];
        drop(frame);
        release_free_memory();
    }

    #[test]
    fn this_machine_reports_a_limit_below_the_maximum() {
        let limit = automatic_memory_limit();
        assert!(limit > 0 && limit <= MAX_AUTOMATIC_LIMIT);
    }
}
