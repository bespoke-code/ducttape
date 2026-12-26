//! The physical memory of the machine, and the release of freed memory to the
//! operating system.

/// Bytes of memory that this machine has, if the system tells.
#[cfg(target_os = "macos")]
pub fn physical_memory() -> Option<u64> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    String::from_utf8(output.stdout).ok()?.trim().parse().ok()
}

/// Bytes of memory that this machine or container has, if the system tells.
#[cfg(target_os = "linux")]
pub fn physical_memory() -> Option<u64> {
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
pub fn physical_memory() -> Option<u64> {
    None
}

/// Gives the pages that mimalloc keeps for freed decode buffers back to the
/// operating system. Call it on the UI thread after an import, a stitch or an
/// export: a call from a new thread does not reach the pages. It takes a few
/// milliseconds. The worker threads that freed the buffers are gone by then,
/// so the allocator does not purge their pages by itself.
pub fn release_free_memory() {
    // SAFETY: mi_collect only returns free pages and keeps live allocations.
    #[allow(unsafe_code)]
    unsafe {
        libmimalloc_sys::mi_collect(true);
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
    fn this_machine_reports_its_memory() {
        let physical = physical_memory().expect("the memory of a macOS or Linux machine");
        assert!(physical >= 1 << 30, "{physical} bytes");
    }
}
