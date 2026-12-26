//! Windows readings of time, memory and the running system, and the flush of a file by name.

use std::ffi::c_void;
use std::fs::{File, OpenOptions, Permissions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::RawHandle;
use std::time::Duration;

/// Open a folder like a file.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// The right to change contents, or the entries of a folder.
const FILE_WRITE_DATA: u32 = 0x2;
/// The right to change attributes.
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
/// How often a flush that Windows refuses is tried, a millisecond or two apart, while other callers may flush the same
/// read-only file.
const FLUSH_TRIES: u32 = 50;
/// `HKEY_LOCAL_MACHINE`.
const LOCAL_MACHINE: isize = 0x8000_0002_u32.cast_signed() as isize;
/// `RRF_RT_REG_QWORD`: accept only a 64-bit number.
const NUMBER_VALUE: u32 = 0x48;
/// The address of `KUSER_SHARED_DATA`, which Windows maps read-only into every process, and its `BootId` field.
const BOOT_ID: usize = 0x7FFE_0000 + 0x2C4;

/// `PROCESS_MEMORY_COUNTERS_EX`.
#[repr(C)]
#[derive(Default)]
pub(crate) struct ProcessMemory {
    size: u32,
    page_faults: u32,
    peak_working_set: usize,
    pub(crate) working_set: usize,
    peak_paged_pool: usize,
    paged_pool: usize,
    peak_nonpaged_pool: usize,
    nonpaged_pool: usize,
    pagefile: usize,
    pub(crate) peak_pagefile: usize,
    pub(crate) private: usize,
}

/// `MEMORYSTATUSEX`.
#[repr(C)]
#[derive(Default)]
struct SystemMemory {
    size: u32,
    load: u32,
    total_physical: u64,
    available_physical: u64,
    total_pagefile: u64,
    available_pagefile: u64,
    total_virtual: u64,
    available_virtual: u64,
    available_extended: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Name this process, whose memory is read.
    fn GetCurrentProcess() -> RawHandle;
    /// Read a process's memory counters: its private committed bytes and their largest value.
    fn K32GetProcessMemoryInfo(process: RawHandle, memory: *mut ProcessMemory, size: u32) -> i32;
    /// Read the computer's physical memory size and what is free of it.
    fn GlobalMemoryStatusEx(memory: *mut SystemMemory) -> i32;
}

#[link(name = "api-ms-win-core-realtime-l1-1-1", kind = "raw-dylib")]
unsafe extern "system" {
    /// Read the time since boot, without the time the computer slept, in 100 ns steps.
    fn QueryUnbiasedInterruptTimePrecise(ticks: *mut u64);
}

#[link(name = "advapi32")]
unsafe extern "system" {
    /// Read one value from the registry, here when this Windows was installed, for the boot's identity.
    fn RegGetValueW(
        key: isize,
        path: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> i32;
}

/// Read the monotonic host clock in nanoseconds, excluding time suspended.
///
/// The unbiased interrupt time counts 100-nanosecond ticks since the system started, is the same for every process
/// and does not follow the wall clock.
pub fn raw_uptime_ns() -> io::Result<u64> {
    let mut ticks = 0;
    // SAFETY: the call writes one 64-bit count to the exclusive output.
    unsafe { QueryUnbiasedInterruptTimePrecise(&raw mut ticks) };
    ticks
        .checked_mul(100)
        .ok_or_else(|| io::Error::other("host clock exceeds u64 nanoseconds"))
}

/// Read this process's private committed bytes: the memory it charges the system with, in use or paged out.
pub fn current_process_footprint() -> io::Result<u64> {
    // SAFETY: the call takes nothing and returns a handle that is valid everywhere and needs no closing.
    let memory = process_memory(unsafe { GetCurrentProcess() })?;
    u64::try_from(memory.private).map_err(io::Error::other)
}

/// Read what memory the process of an open handle uses. The handle needs the right to query limited information.
pub(crate) fn process_memory(process: RawHandle) -> io::Result<ProcessMemory> {
    let size = u32::try_from(size_of::<ProcessMemory>()).map_err(io::Error::other)?;
    let mut memory = ProcessMemory {
        size,
        ..ProcessMemory::default()
    };
    // SAFETY: the call writes at most `size` bytes, and refuses a handle that is not a process's.
    if unsafe { K32GetProcessMemoryInfo(process, &raw mut memory, size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(memory)
}

/// Read the physical memory Windows can use, in bytes.
pub fn windows_physical_memory() -> io::Result<u64> {
    let mut memory = SystemMemory {
        size: u32::try_from(size_of::<SystemMemory>()).map_err(io::Error::other)?,
        ..SystemMemory::default()
    };
    // SAFETY: the record states its own size, as the call requires.
    if unsafe { GlobalMemoryStatusEx(&raw mut memory) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(memory.total_physical)
}

/// Identify the running start of Windows, in the shape of a UUID: the count of its starts, and when it was installed,
/// since a new installation counts from the beginning.
///
/// Fast startup, the default way to shut down, keeps the kernel and its clock, so the next power-on is not a new start.
pub fn windows_boot_session() -> io::Result<String> {
    // SAFETY: Windows maps this aligned 32-bit field at a fixed address in every process and never unmaps it.
    let boot = unsafe { std::ptr::with_exposed_provenance::<u32>(BOOT_ID).read_volatile() };
    if boot == 0 {
        return Err(io::Error::other("Windows reports no start count"));
    }
    let installed = install_time()?;
    Ok(format!(
        "{boot:08x}-0000-0000-{:04x}-{:012x}",
        installed >> 48,
        installed & 0xFFFF_FFFF_FFFF
    ))
}

/// Read when this Windows was installed, in 100-nanosecond ticks.
fn install_time() -> io::Result<u64> {
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain([0]).collect::<Vec<_>>();
    let (path, name) = (
        wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
        wide("InstallTime"),
    );
    let mut time = 0_u64;
    let mut size = 8;
    // SAFETY: both names are zero-ended and live for the call, which writes at most `size` bytes to `time`.
    let code = unsafe {
        RegGetValueW(
            LOCAL_MACHINE,
            path.as_ptr(),
            name.as_ptr(),
            NUMBER_VALUE,
            std::ptr::null_mut(),
            (&raw mut time).cast(),
            &raw mut size,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(time)
}

/// Write a file, or the entries of a folder, through to stable storage, in the order of the calls.
///
/// Windows flushes only through a handle that may write, which it refuses for a read-only file. Such a file is made
/// writable for the moment it takes to open it and is read-only again before the flush, which then covers that too.
///
/// Callers that flush one read-only file at once change its mark under each other, so a refused open is tried again, up
/// to 50 times and a millisecond or two apart. After the last try the refusal is returned: "access denied", with
/// nothing flushed, as for a file that this user may not write. Each caller that lifts the mark also sets it again, so
/// the last one leaves the file read-only.
pub fn barrier_sync(path: &str) -> io::Result<()> {
    let mut tries = 1;
    loop {
        let refused = match open_to_flush(path) {
            Ok(file) => return file.sync_all(),
            Err(error) => error,
        };
        if refused.kind() != io::ErrorKind::PermissionDenied {
            return Err(refused);
        }
        let marked = std::fs::metadata(path)?.permissions();
        if marked.readonly() {
            match flush_read_only(path, marked) {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied && tries < FLUSH_TRIES => {}
                result => return result,
            }
        } else if tries == FLUSH_TRIES {
            return Err(refused);
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Lift the read-only mark `marked` from a file, open it to flush, set the mark again and flush.
fn flush_read_only(path: &str, marked: Permissions) -> io::Result<()> {
    let mut writable = marked.clone();
    // On Windows this clears one attribute; it gives no one access that the file's own access list does not give.
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    std::fs::set_permissions(path, writable)?;
    match open_to_flush(path) {
        Ok(file) => {
            file.set_permissions(marked)?;
            file.sync_all()
        }
        Err(error) => {
            std::fs::set_permissions(path, marked)?;
            Err(error)
        }
    }
}

/// Open a file or a folder with the rights to flush it and to change its attributes.
fn open_to_flush(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::{
        barrier_sync, current_process_footprint, raw_uptime_ns, windows_boot_session, windows_physical_memory,
    };
    use std::io;
    use std::time::{Duration, Instant};

    /// The clock moves with elapsed time and in steps well below a millisecond.
    #[test]
    fn the_clock_follows_elapsed_time() -> io::Result<()> {
        let (started, first) = (Instant::now(), raw_uptime_ns()?);
        std::thread::sleep(Duration::from_millis(50));
        let passed = u128::from(raw_uptime_ns()? - first);
        assert!(passed >= 45_000_000 && passed <= started.elapsed().as_nanos() + 5_000_000);
        let start = raw_uptime_ns()?;
        let mut next = start;
        while next == start {
            next = raw_uptime_ns()?;
        }
        assert!(next - start < 1_000_000);
        Ok(())
    }

    /// The footprint grows with memory that is allocated and stays below what the machine has.
    #[test]
    fn the_footprint_counts_private_memory() -> io::Result<()> {
        let before = current_process_footprint()?;
        let block = std::hint::black_box(vec![1_u8; 32 << 20]);
        let after = current_process_footprint()?;
        assert!(before > 0 && after >= before + (24 << 20), "{before} {after}");
        assert!(windows_physical_memory()? > after);
        drop(block);
        Ok(())
    }

    /// A read-only file that another program holds without sharing writes cannot be flushed; it is read-only again when
    /// the refusal arrives.
    #[test]
    fn a_refused_flush_leaves_the_file_read_only() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// Read sharing alone: the holder lets nobody open the file for writing.
        const SHARE_READ: u32 = 1;

        let path = std::env::temp_dir().join(format!("incan-refused-flush-{}", std::process::id()));
        std::fs::write(&path, "x")?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone())?;
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(&path)?;
        let refused = barrier_sync(path.to_str().ok_or("not Unicode")?);
        let sealed = std::fs::metadata(&path)?.permissions().readonly();
        drop(holder);
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions)?;
        std::fs::remove_file(&path)?;
        // `ERROR_SHARING_VIOLATION`: the first open is refused for the read-only mark, the second for the holder.
        assert_eq!(refused.err().and_then(|error| error.raw_os_error()), Some(32));
        assert!(sealed, "the refused flush left the file writable");
        Ok(())
    }

    /// The boot identity is stable and has the shape of a UUID.
    #[test]
    fn the_boot_identity_is_stable() -> io::Result<()> {
        let session = windows_boot_session()?;
        assert_eq!(session, windows_boot_session()?);
        assert_eq!(session.split('-').map(str::len).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(
            session
                .chars()
                .all(|letter| letter == '-' || letter.is_ascii_hexdigit())
        );
        Ok(())
    }

    /// Several callers flush one read-only file at once, as writers of one store object do: each succeeds, and the file
    /// is read-only at the end.
    #[test]
    fn a_read_only_file_is_flushed_by_several_at_once() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-shared-flush-{}", std::process::id()));
        std::fs::write(&path, "x")?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone())?;
        let text = path.to_str().ok_or("not Unicode")?;
        let flushed = std::thread::scope(|scope| {
            let callers = [(); 4].map(|()| scope.spawn(|| (0..200).try_for_each(|_| barrier_sync(text))));
            callers.map(|caller| caller.join().map_err(|_| "a caller panicked"))
        });
        let sealed = std::fs::metadata(&path)?.permissions().readonly();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions)?;
        std::fs::remove_file(&path)?;
        for result in flushed {
            result??;
        }
        assert!(sealed, "the last flush left the file writable");
        Ok(())
    }

    /// Names a child that prints its readings.
    const READER: &str = "INCAN_TEST_READS_THE_CLOCK";

    /// Not a test of its own: a process that prints its clock and its boot identity.
    #[test]
    #[ignore = "started as a child process by every_process_reads_one_clock_and_one_boot"]
    fn prints_its_readings() -> io::Result<()> {
        if std::env::var_os(READER).is_some() {
            println!("read {} {} end", raw_uptime_ns()?, windows_boot_session()?);
        }
        Ok(())
    }

    /// Another process reads the same clock, between two readings of this one, and the same boot identity.
    #[test]
    fn every_process_reads_one_clock_and_one_boot() -> Result<(), Box<dyn std::error::Error>> {
        let before = raw_uptime_ns()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "windows_measurements::tests::prints_its_readings",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(READER, "1")
            .output()?;
        let after = raw_uptime_ns()?;
        let text = String::from_utf8(output.stdout)?;
        let mut read = text.split_once("read ").ok_or("no reading")?.1.split(' ');
        let clock: u64 = read.next().ok_or("no clock")?.parse()?;
        assert!(before < clock && clock < after, "{before} {clock} {after}");
        assert_eq!(read.next(), Some(windows_boot_session()?.as_str()));
        Ok(())
    }

    /// The physical memory is the number of pages that Windows counts, times their size: not the page file, and not
    /// what is free.
    #[test]
    fn the_physical_memory_is_every_page_of_it() -> io::Result<()> {
        /// `PERFORMANCE_INFORMATION`: its own size, three commit counts, the physical pages in all and free, the
        /// system cache, three kernel counts and the size of a page, then three counts of objects.
        #[repr(C)]
        #[derive(Default)]
        struct Performance {
            size: u32,
            commit: [usize; 3],
            physical: usize,
            others: [usize; 5],
            page: usize,
            objects: [u32; 3],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Fill `counts` with the computer's memory counts; 0 on failure.
            fn K32GetPerformanceInfo(counts: *mut Performance, size: u32) -> i32;
        }
        let mut counts = Performance::default();
        let size = u32::try_from(size_of::<Performance>()).map_err(io::Error::other)?;
        // SAFETY: the call writes at most `size` bytes to the exclusive record.
        if unsafe { K32GetPerformanceInfo(&raw mut counts, size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let bytes = u64::try_from(counts.physical * counts.page).map_err(io::Error::other)?;
        assert_eq!(windows_physical_memory()?, bytes);
        Ok(())
    }
}
