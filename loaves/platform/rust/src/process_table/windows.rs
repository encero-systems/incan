//! Windows: the system's snapshot of processes, then each process opened once for its times, memory and owner.

use std::collections::HashMap;
use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};

use incan_std_primitives::ownership::process_owner;

use super::ProcessRecord;
use crate::windows_measurements::process_memory;

/// `PROCESS_QUERY_LIMITED_INFORMATION`: the least right that reads a process's times, memory and owner.
const QUERY: u32 = 0x1000;
/// `TH32CS_SNAPPROCESS`: list processes.
const PROCESSES: u32 = 0x2;
/// `ERROR_NO_MORE_FILES`: the listing is complete.
const NO_MORE: i32 = 18;

/// `PROCESSENTRY32W`: one process of a listing.
#[repr(C)]
struct Entry {
    size: u32,
    usage: u32,
    process: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    name: [u16; 260],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Take a snapshot of every process; `INVALID_HANDLE_VALUE` on failure.
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> RawHandle;
    /// Read the first process of a snapshot; 0 when there is none or on failure.
    fn Process32FirstW(listing: RawHandle, entry: *mut Entry) -> i32;
    /// Read the next process of a snapshot; 0 when there is none or on failure.
    fn Process32NextW(listing: RawHandle, entry: *mut Entry) -> i32;
    /// Open a listed process to read it; null when it has ended or may not be opened.
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    /// Name this process, whose owner is the user the walk compares with.
    fn GetCurrentProcess() -> RawHandle;
    /// Read a process's creation, end, kernel and user times as 100 ns counts; 0 on failure.
    fn GetProcessTimes(
        process: RawHandle,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}

/// Walk one snapshot and read each listed process once.
///
/// Windows keeps the number of a process's starter after the starter ended and may give that number to a new process.
/// A listed process that is younger than its supposed child is therefore no parent, and the child's parent is 0, the
/// number of no program.
pub(super) fn process_records() -> io::Result<Vec<ProcessRecord>> {
    // SAFETY: the call takes nothing, and the handle that names this process is valid as long as the process runs.
    let this = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    let owner = process_owner(this)?;
    let mut found: Vec<ProcessRecord> = entries()?.iter().filter_map(|entry| read(entry, &owner)).collect();
    forget_successors(&mut found);
    Ok(found)
}

/// Set the parent of each record to 0 where a younger process took over the number of the parent that ended.
fn forget_successors(found: &mut [ProcessRecord]) {
    let created: HashMap<i64, i64> = found.iter().map(|record| (record.0, record.3)).collect();
    for record in found {
        if is_successor(created.get(&record.1).copied(), record.3) {
            record.1 = 0;
        }
    }
}

/// Whether the process that has a parent's number started after the child, and so only took over the number.
fn is_successor(holder: Option<i64>, child: i64) -> bool {
    holder.is_some_and(|holder| holder > child)
}

/// List every process of the machine with its number, its starter's number and its program's name.
fn entries() -> io::Result<Vec<(u32, u32, String)>> {
    // SAFETY: the call takes plain integers.
    let listing = unsafe { CreateToolhelp32Snapshot(PROCESSES, 0) };
    if listing.addr() == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    let listing = unsafe { OwnedHandle::from_raw_handle(listing) };
    let mut entry = Entry {
        size: u32::try_from(size_of::<Entry>()).map_err(io::Error::other)?,
        usage: 0,
        process: 0,
        heap: 0,
        module: 0,
        threads: 0,
        parent: 0,
        priority: 0,
        flags: 0,
        name: [0; 260],
    };
    let mut entries = Vec::new();
    // SAFETY: the listing is open and `entry` is a whole record that names its own size; the same holds below.
    let mut more = unsafe { Process32FirstW(listing.as_raw_handle(), &raw mut entry) };
    while more != 0 {
        let length = entry
            .name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.name.len());
        let name = String::from_utf16_lossy(&entry.name[..length]);
        entries.push((entry.process, entry.parent, name));
        // SAFETY: as above.
        more = unsafe { Process32NextW(listing.as_raw_handle(), &raw mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(NO_MORE) {
        return Err(error);
    }
    Ok(entries)
}

/// Read one listed process, or nothing when it has ended or may not be opened or timed. Its memory and owner are
/// read where Windows lets this user read them; memory it may not read is none, and an owner it may not read is not
/// this user.
fn read((id, parent, name): &(u32, u32, String), owner: &str) -> Option<ProcessRecord> {
    // The idle process has id 0 and cannot be opened.
    if *id == 0 {
        return None;
    }
    // SAFETY: the call takes plain integers.
    let handle = unsafe { OpenProcess(QUERY, 0, *id) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the call returned a new handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let (mut created, mut ended, mut kernel, mut user) = (0, 0, 0, 0);
    // SAFETY: the handle is open with the right the call needs, and each output holds one 64-bit time.
    let timed = unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &raw mut created,
            &raw mut ended,
            &raw mut kernel,
            &raw mut user,
        )
    };
    // Another process's handle keeps an ended one listed; only an ended one has an end time.
    if timed == 0 || ended != 0 {
        return None;
    }
    let memory = process_memory(handle.as_raw_handle()).ok();
    let owned = process_owner(&handle).is_ok_and(|found| found == owner);
    Some((
        i64::from(*id),
        i64::from(*parent),
        None,
        i64::try_from(created).ok()?,
        owned,
        memory.as_ref().and_then(|memory| u64::try_from(memory.private).ok()),
        memory
            .as_ref()
            .and_then(|memory| u64::try_from(memory.peak_pagefile).ok()),
        memory
            .as_ref()
            .and_then(|memory| u64::try_from(memory.working_set).ok()),
        kernel.checked_add(user).and_then(|ticks| ticks.checked_mul(100)),
        name.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{forget_successors, is_successor};
    use crate::process_records;
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};

    /// The memory the child of the tests below takes.
    const TAKEN: u64 = 64 << 20;

    /// Start a copy of this program that takes memory and processor time, says so, and waits for its input to end.
    fn busy_child() -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "process_table::host::tests::takes_memory_and_time"])
            .args(["--ignored", "--nocapture", "--quiet"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut output = child.stdout.take().ok_or("no output")?;
        let mut said = Vec::new();
        while !said.ends_with(b"ready") {
            let mut byte = [0];
            if output.read(&mut byte)? == 0 {
                return Err("the child ended early".into());
            }
            said.push(byte[0]);
        }
        // Kept with the child, so its last words have a reader.
        child.stdout = Some(output);
        Ok(child)
    }

    /// The child: it holds memory, frees half of it, uses 100 milliseconds of processor time and waits.
    #[test]
    #[ignore = "started as a child by another test"]
    fn takes_memory_and_time() -> Result<(), Box<dyn std::error::Error>> {
        let half = usize::try_from(TAKEN / 2)?;
        let held = std::hint::black_box(vec![1_u8; half]);
        drop(std::hint::black_box(vec![1_u8; half]));
        let own = i64::from(std::process::id());
        let used = || -> std::io::Result<u64> {
            let found = process_records()?;
            Ok(found
                .iter()
                .find(|record| record.0 == own)
                .and_then(|record| record.8)
                .unwrap_or(0))
        };
        while used()? < 100_000_000 {
            std::hint::black_box((0..1_000_000_u64).sum::<u64>());
        }
        print!("ready");
        std::io::stdout().flush()?;
        std::io::stdin().read_to_end(&mut Vec::new())?;
        drop(held);
        Ok(())
    }

    /// A live child is listed under its parent, with the memory it holds now below the most it ever held, and with its
    /// processor time. Once it has ended it is not listed, also while its owner still holds it.
    #[test]
    fn a_child_is_listed_with_its_parent_memory_and_time() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = busy_child()?;
        let (id, own) = (i64::from(child.id()), i64::from(std::process::id()));
        let records = process_records();
        drop(child.stdin.take());
        let status = child.wait()?;
        let after = process_records()?;

        let records = records?;
        let record = records
            .iter()
            .find(|record| record.0 == id)
            .ok_or("the child has no record")?;
        assert_eq!((record.1, record.2, record.4), (own, None, true));
        let footprint = record.5.ok_or("no footprint")?;
        let peak = record.6.ok_or("no largest footprint")?;
        let resident = record.7.ok_or("no resident bytes")?;
        assert!(footprint >= TAKEN / 2 && footprint < TAKEN, "{footprint}");
        assert!(peak >= TAKEN && peak < 2 * TAKEN, "{peak}");
        assert!(resident >= TAKEN / 2, "{resident}");
        let processor = record.8.ok_or("no processor time")?;
        assert!((100_000_000..20_000_000_000).contains(&processor), "{processor}");
        let program = std::env::current_exe()?;
        assert_eq!(
            Some(record.9.as_str()),
            program.file_name().and_then(|name| name.to_str())
        );
        assert!(status.success());
        assert!(
            after.iter().all(|record| record.0 != id),
            "an ended process is still listed"
        );
        Ok(())
    }

    /// This process reads itself as `current_process_footprint` does; the system's own processes are not this user's.
    #[test]
    fn this_process_reads_its_own_footprint() -> Result<(), Box<dyn std::error::Error>> {
        let records = process_records()?;
        let own = records
            .iter()
            .find(|record| record.0 == i64::from(std::process::id()))
            .ok_or("this process is not listed")?;
        let footprint = crate::current_process_footprint()?;
        let read = own.5.ok_or("no footprint")?;
        assert!(read.abs_diff(footprint) < 64 << 20, "{read} {footprint}");
        assert!(own.6.ok_or("no largest footprint")? >= read);
        // 0 is the idle process and 4 the system's own.
        assert!(
            records
                .iter()
                .all(|record| record.0 != 0 && !(record.0 == 4 && record.4))
        );
        assert!(!crate::process_table_text()?.contains("\tcsrss.exe\n"));
        Ok(())
    }

    /// A process that started after the child only took over the parent's number.
    #[test]
    fn a_younger_process_is_no_parent() {
        assert!(is_successor(Some(11), 10));
        assert!(!is_successor(Some(10), 10));
        assert!(!is_successor(Some(9), 10));
        assert!(!is_successor(None, 10));
    }

    /// A walk names no younger process as a parent, and keeps a parent that is older, as old, or no longer listed.
    #[test]
    fn a_record_loses_a_parent_that_only_took_over_the_number() {
        let record = |id, parent, created| {
            let name = String::from("tool.exe");
            (id, parent, None, created, true, None, None, None, None, name)
        };
        let mut found = [
            record(4, 99, 10),
            record(8, 4, 20),
            record(12, 16, 30),
            record(16, 4, 40),
            record(20, 16, 40),
        ];
        forget_successors(&mut found);
        assert_eq!(
            found.map(|record| (record.0, record.1)),
            [(4, 99), (8, 4), (12, 0), (16, 4), (20, 16)]
        );
    }
}
