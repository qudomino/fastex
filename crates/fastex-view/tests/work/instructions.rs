//! Counts the instructions that another process of the same user executes, and tells
//! whether it wants to execute more. Neither way needs special rights.

#[cfg(target_os = "linux")]
mod counter {
    use std::fs::File;
    use std::io::{Error, Read};
    use std::os::fd::FromRawFd;

    /// The beginning of `perf_event_attr` in `linux/perf_event.h`, 64 bytes long in its
    /// first version.
    #[repr(C)]
    #[derive(Default)]
    struct Attributes {
        kind: u32,
        size: u32,
        config: u64,
        sample_period: u64,
        sample_type: u64,
        read_format: u64,
        flags: u64,
        wakeup_events: u32,
        breakpoint_type: u32,
        breakpoint_address: u64,
    }

    const HARDWARE: u32 = 0;
    const INSTRUCTIONS: u64 = 1;
    const TIMES_ENABLED_AND_RUNNING: u64 = 1 | 2;
    const INHERIT: u64 = 1 << 1;
    const EXCLUDE_KERNEL: u64 = 1 << 5;
    const EXCLUDE_HYPERVISOR: u64 = 1 << 6;

    /// An event for each thread the process has now, which also counts the threads that
    /// one starts later.
    pub struct Counter {
        process: u32,
        events: Vec<File>,
    }

    impl Counter {
        pub fn of(process: u32) -> Result<Counter, String> {
            let attributes = Attributes {
                kind: HARDWARE,
                size: size_of::<Attributes>() as u32,
                config: INSTRUCTIONS,
                read_format: TIMES_ENABLED_AND_RUNNING,
                flags: INHERIT | EXCLUDE_KERNEL | EXCLUDE_HYPERVISOR,
                ..Attributes::default()
            };
            let threads = std::fs::read_dir(format!("/proc/{process}/task")).map_err(|e| e.to_string())?;
            let ids = threads.filter_map(|t| t.ok()?.file_name().to_str()?.parse::<libc::pid_t>().ok());
            let open = |id: libc::pid_t| {
                // SAFETY: the kernel only reads `size` bytes of the attributes.
                let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attributes, id, -1, -1, 0) };
                if fd < 0 {
                    let error = Error::last_os_error();
                    let level = std::fs::read_to_string("/proc/sys/kernel/perf_event_paranoid").unwrap_or_default();
                    return Err(format!(
                        "perf_event_open: {error}. It needs a processor whose counters the system can use, and \
                         kernel.perf_event_paranoid at 2 or less (it is {})",
                        level.trim()
                    ));
                }
                // SAFETY: the call has just opened the descriptor.
                Ok(unsafe { File::from_raw_fd(fd as i32) })
            };
            Ok(Counter { process, events: ids.map(open).collect::<Result<_, _>>()? })
        }

        pub fn read(&self) -> Result<u64, String> {
            let mut sum = 0;
            for mut event in &self.events {
                let mut bytes = [0; 24];
                event.read_exact(&mut bytes).map_err(|e| e.to_string())?;
                let [count, enabled, running] =
                    [0, 8, 16].map(|i| u64::from_ne_bytes(bytes[i..i + 8].try_into().unwrap()));
                if running < enabled {
                    return Err("the processor did not count all the time".to_string());
                }
                sum += count;
            }
            Ok(sum)
        }

        /// Whether a thread runs, waits for a processor or waits for a disk.
        pub fn has_work(&self) -> Result<bool, String> {
            let threads = std::fs::read_dir(format!("/proc/{}/task", self.process)).map_err(|e| e.to_string())?;
            let mut states = threads.filter_map(|t| {
                let stat = std::fs::read_to_string(t.ok()?.path().join("stat")).ok()?;
                stat.rsplit_once(") ")?.1.chars().next()
            });
            Ok(states.any(|state| matches!(state, 'R' | 'D')))
        }
    }
}

#[cfg(target_os = "macos")]
mod counter {
    pub struct Counter(libc::c_int);

    impl Counter {
        pub fn of(process: u32) -> Result<Counter, String> {
            let counter = Counter(process as libc::c_int);
            match counter.read()? {
                0 => Err("proc_pid_rusage gives no instructions on this processor".to_string()),
                _ => Ok(counter),
            }
        }

        pub fn read(&self) -> Result<u64, String> {
            // SAFETY: the structure is one of plain numbers, which the call fills in.
            let (status, usage) = unsafe {
                let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
                let to = (&raw mut usage).cast::<libc::rusage_info_t>();
                (libc::proc_pid_rusage(self.0, libc::RUSAGE_INFO_V4, to), usage)
            };
            if status == 0 { Ok(usage.ri_instructions) } else { Err(std::io::Error::last_os_error().to_string()) }
        }

        /// Whether a thread runs or waits for a processor.
        pub fn has_work(&self) -> Result<bool, String> {
            // SAFETY: the structure is one of plain numbers, which the call fills in.
            let (written, task) = unsafe {
                let mut task: libc::proc_taskinfo = std::mem::zeroed();
                let size = size_of_val(&task) as libc::c_int;
                (libc::proc_pidinfo(self.0, libc::PROC_PIDTASKINFO, 0, (&raw mut task).cast(), size), task)
            };
            if written > 0 { Ok(task.pti_numrunning > 0) } else { Err(std::io::Error::last_os_error().to_string()) }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod counter {
    pub struct Counter;

    impl Counter {
        pub fn of(_: u32) -> Result<Counter, String> {
            Err("only Linux and macOS are supported".to_string())
        }

        pub fn read(&self) -> Result<u64, String> {
            unreachable!("there is no counter")
        }

        pub fn has_work(&self) -> Result<bool, String> {
            unreachable!("there is no counter")
        }
    }
}

pub use counter::Counter;
