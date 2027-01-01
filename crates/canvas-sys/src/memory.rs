//! Free memory of the computer, for the floors of a factory's guards, and how
//! a program gives its own memory back.

/// Total and idle processor ticks. Two readings give the load without a wait.
pub fn cpu_ticks() -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetSystemTimes};
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        // SAFETY: three writable times. Kernel time includes idle time.
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        (ok != 0).then(|| (ticks(kernel) + ticks(user), ticks(idle)))
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/stat").ok()?;
        // Guest time is already in user time.
        let ticks: Vec<u64> = text.lines().next()?.strip_prefix("cpu ")?.split_whitespace().take(8).map(str::parse).collect::<Result<_, _>>().ok()?;
        Some((ticks.iter().sum(), ticks.get(3)? + ticks.get(4)?))
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn mach_host_self() -> libc::mach_port_t;
            fn host_statistics(host: libc::mach_port_t, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
        }
        static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        // SAFETY: one port right; HOST_CPU_LOAD_INFO returns four counters.
        let host = *HOST.get_or_init(|| unsafe { mach_host_self() });
        let mut ticks = [0_u32; 4];
        let mut count = 4;
        // SAFETY: the buffer has room for count integers.
        let ok = unsafe { host_statistics(host, 3, ticks.as_mut_ptr().cast(), &mut count) };
        (ok == 0 && count == 4).then(|| (ticks.into_iter().map(u64::from).sum(), u64::from(ticks[2])))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    None
}

/// Bytes of memory that programs can take now without paging others out.
pub fn free() -> Option<u64> {
    os::free()
}

/// Bytes of memory in the computer.
pub fn total() -> Option<u64> {
    os::total()
}

/// Bytes that programs can still reserve before the system refuses (Windows:
/// the commit limit with the page file; Linux: only where the kernel enforces
/// one, `vm.overcommit_memory` = 2, since its figures mean nothing
/// otherwise). `None` on macOS, which has no such limit.
pub fn commit_free() -> Option<u64> {
    os::commit_free()
}

/// For a program that runs for weeks, before its other threads start: what it
/// frees goes back to the system. The C library of Linux (glibc) else keeps a
/// heap for each thread (up to eight for each core), and large blocks in them.
/// Nothing to do elsewhere.
pub fn give_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: plain numbers; a value that it does not take changes nothing.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
}

/// Allocated bytes and the rest of the default heap's commit on Windows;
/// bytes in use and free bytes (possibly returned to the OS) on glibc.
pub fn heap() -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HEAP_SUMMARY, HeapSummary};
        let mut info = HEAP_SUMMARY { cb: std::mem::size_of::<HEAP_SUMMARY>() as u32, ..Default::default() };
        // SAFETY: the process owns its default heap and the sized output buffer is writable.
        if unsafe { HeapSummary(GetProcessHeap(), 0, &mut info) } == 0 {
            return None;
        }
        Some((info.cbAllocated as u64, info.cbCommitted.checked_sub(info.cbAllocated)? as u64))
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: no preconditions; it returns plain numbers.
        let info = unsafe { libc::mallinfo2() };
        Some((info.uordblks as u64 + info.hblkhd as u64, info.fordblks as u64))
    }
    #[cfg(not(any(windows, all(target_os = "linux", target_env = "gnu"))))]
    None
}

/// Gives freed memory back to the system, for glibc and for the heap of Windows,
/// which else keep much of it. Nothing to do elsewhere.
#[derive(Default)]
pub struct GiveBack {
    /// Lowest use seen since the last trim.
    after: u64,
}

impl GiveBack {
    /// The last job has released its buffers. A trim while they were in use
    /// could not return them, even if the heap has not grown since then.
    pub fn after_work(&mut self, settled: bool, more: u64) -> Option<std::time::Duration> {
        if settled { self.after = 0; }
        self.over(more)
    }

    #[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
    fn due(&mut self, current: u64, more: u64) -> bool {
        // A trim during a large allocation must not set a permanent high
        // water mark after the job releases that allocation.
        self.after = self.after.min(current);
        current - self.after > more
    }

    /// Walks through the heap and gives the free pages back, only when the
    /// program has `more` bytes more than its low since the last trim: one
    /// that is quiet does nothing. The time that it took, when it did.
    pub fn over(&mut self, more: u64) -> Option<std::time::Duration> {
        #[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
        {
            if !self.due(resident()?, more) {
                return None;
            }
            let start = std::time::Instant::now();
            trim();
            let took = start.elapsed();
            self.after = resident()?;
            Some(took)
        }
        #[cfg(not(any(windows, all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = (self.after, more);
            None
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim() {
    // SAFETY: no preconditions; it only gives back pages that nobody uses.
    unsafe { libc::malloc_trim(0) };
}

/// Measured with 3,000 run folders: 48 MB that the heap kept became 23 MB, in 3 ms.
#[cfg(windows)]
fn trim() {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation};
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION: its version (1) and no flags.
    let what = [1_u32, 0];
    // SAFETY: the structure and its length fit; without a heap the first call is for
    // the caches of all heaps. Both only give back what nobody uses.
    unsafe {
        HeapSetInformation(std::ptr::null_mut(), HeapOptimizeResources, what.as_ptr().cast(), std::mem::size_of_val(&what));
        HeapCompact(GetProcessHeap(), 0);
    }
}

#[cfg(windows)]
fn resident() -> Option<u64> {
    Some(crate::process::process_usage(Some(std::process::id())).private).filter(|private| *private > 0)
}

/// The memory of this program that no file stands behind.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn resident() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/statm").ok()?;
    let mut pages = text.split(' ').skip(1).map(|word| word.parse::<u64>().ok());
    let (all, shared) = (pages.next()??, pages.next()??);
    // SAFETY: no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(all.saturating_sub(shared) * u64::try_from(page).ok()?)
}

#[cfg(windows)]
mod os {
    fn status() -> Option<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a plain structure whose length is set, as the call asks.
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            (GlobalMemoryStatusEx(&mut status) != 0).then_some(status)
        }
    }

    pub fn free() -> Option<u64> {
        status().map(|s| s.ullAvailPhys)
    }

    pub fn total() -> Option<u64> {
        status().map(|s| s.ullTotalPhys)
    }

    pub fn commit_free() -> Option<u64> {
        status().map(|s| s.ullAvailPageFile)
    }
}

#[cfg(target_os = "linux")]
mod os {
    fn field(text: &str, name: &str) -> Option<u64> {
        let kib: u64 = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kib * 1024)
    }

    fn meminfo() -> Option<String> {
        std::fs::read_to_string("/proc/meminfo").ok()
    }

    pub fn free() -> Option<u64> {
        field(&meminfo()?, "MemAvailable")
    }

    pub fn total() -> Option<u64> {
        field(&meminfo()?, "MemTotal")
    }

    pub fn commit_free() -> Option<u64> {
        commit(std::fs::read_to_string("/proc/sys/vm/overcommit_memory").ok()?.trim(), &meminfo()?)
    }

    fn commit(mode: &str, meminfo: &str) -> Option<u64> {
        (mode == "2").then(|| Some(field(meminfo, "CommitLimit")?.saturating_sub(field(meminfo, "Committed_AS")?)))?
    }

    #[test]
    fn the_commit_limit_counts_only_where_the_kernel_enforces_it() {
        let text = "MemTotal:       100 kB\nCommitLimit:    50 kB\nCommitted_AS:   20 kB\n";
        assert_eq!(commit("2", text), Some(30 * 1024));
        assert_eq!(commit("0", text), None);
        assert_eq!(commit("2", "MemTotal: 1 kB\n"), None);
    }
}

#[cfg(target_os = "macos")]
mod os {
    /// Free and inactive pages (free already has the speculative ones).
    pub fn free() -> Option<u64> {
        unsafe extern "C" {
            fn mach_host_self() -> libc::mach_port_t;
        }
        // One port right for the process: each call would add a reference.
        static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        // SAFETY: no preconditions.
        let host = *HOST.get_or_init(|| unsafe { mach_host_self() });
        let mut info = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `info` has room for `count` integers; sysconf has no preconditions.
        let (status, page) = unsafe { (libc::host_statistics64(host, libc::HOST_VM_INFO64, info.as_mut_ptr().cast(), &mut count), libc::sysconf(libc::_SC_PAGESIZE)) };
        if status != 0 || page <= 0 {
            return None;
        }
        // SAFETY: zeroed plain integers, filled as far as the kernel knows them.
        let info = unsafe { info.assume_init() };
        Some((info.free_count as u64 + info.inactive_count as u64) * page as u64)
    }

    pub fn total() -> Option<u64> {
        let mut bytes = 0u64;
        let mut size = std::mem::size_of::<u64>();
        // SAFETY: a NUL-terminated name and an out-buffer of the size given.
        let done = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut bytes as *mut u64).cast(), &mut size, std::ptr::null_mut(), 0) };
        (done == 0 && bytes > 0).then_some(bytes)
    }

    pub fn commit_free() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
    #[test]
    fn a_busy_trim_does_not_hide_the_next_burst() {
        // The last trim was during a large job. It finished, then a smaller
        // job left free pages behind. Neither job alone stays in memory.
        let mut back = super::GiveBack { after: 110 };
        assert!(!back.due(60, 8));
        assert!(!back.due(68, 8));
        assert!(back.due(69, 8));
    }

    #[test]
    #[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
    fn finishing_a_batch_releases_pages_even_after_a_busy_trim() {
        let mut back = super::GiveBack::default();
        assert!(back.over(0).is_some());
        assert!(back.after_work(false, 1 << 40).is_none());
        back.after = u64::MAX;
        assert!(back.after_work(true, 0).is_some());
        assert!(back.after_work(false, 1 << 40).is_none());
    }

    #[test]
    fn memory_is_between_zero_and_total() {
        let (free, total) = (super::free().unwrap(), super::total().unwrap());
        assert!(0 < free && free < total, "{free} of {total}");
        if cfg!(windows) {
            assert!(super::commit_free().unwrap() > 0);
        }
        if cfg!(target_os = "macos") {
            assert_eq!(super::commit_free(), None);
        }
        let heap = super::heap();
        #[cfg(windows)]
        assert!(heap.is_some(), "the default heap must report its usage");
        if let Some((before, _)) = heap {
            let block = std::hint::black_box(vec![1u8; 64 << 20]);
            // Other tests free their own small blocks meanwhile.
            let during = super::heap().unwrap().0;
            assert!(during > before + (32 << 20));
            drop(block);
            #[cfg(windows)]
            assert!(super::heap().unwrap().0 + (32 << 20) < during);
        }
        let mut back = super::GiveBack::default();
        if cfg!(any(windows, all(target_os = "linux", target_env = "gnu"))) {
            assert!(back.over(0).is_some(), "the first time");
        }
        assert_eq!(back.over(1 << 40), None, "nothing new to give back");
    }
}
