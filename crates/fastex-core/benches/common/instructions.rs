/// Instructions this thread has executed in user space, or 0 where the system does not
/// count them. Unlike times, the counts do not depend on what else the machine runs.
#[cfg(target_os = "linux")]
pub fn of_this_thread() -> u64 {
    use std::sync::OnceLock;
    const PERF_TYPE_HARDWARE: u32 = 0;
    const PERF_COUNT_HW_INSTRUCTIONS: u64 = 1;
    const EXCLUDE_KERNEL_AND_HYPERVISOR: u64 = 0b110_0000;
    #[repr(C)]
    struct Attributes {
        kind: u32,
        size: u32,
        config: u64,
        sampling: [u64; 3],
        flags: u64,
        rest: [u64; 2],
    }
    static COUNTER: OnceLock<i32> = OnceLock::new();
    let fd = *COUNTER.get_or_init(|| {
        let attributes = Attributes {
            kind: PERF_TYPE_HARDWARE,
            size: std::mem::size_of::<Attributes>() as u32,
            config: PERF_COUNT_HW_INSTRUCTIONS,
            sampling: [0; 3],
            flags: EXCLUDE_KERNEL_AND_HYPERVISOR,
            rest: [0; 2],
        };
        unsafe { libc::syscall(libc::SYS_perf_event_open, &attributes, 0, -1, -1, 0) as i32 }
    });
    let mut count = 0u64;
    let read = unsafe { libc::read(fd, (&raw mut count).cast(), 8) };
    if read == 8 { count } else { 0 }
}

#[cfg(not(target_os = "linux"))]
pub fn of_this_thread() -> u64 {
    0
}
