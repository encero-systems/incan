//! The memory, processor time and parent of every live process of this user on Windows.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};

use incan_std_primitives::ownership::process_owner;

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
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> RawHandle;
    fn Process32FirstW(listing: RawHandle, entry: *mut Entry) -> i32;
    fn Process32NextW(listing: RawHandle, entry: *mut Entry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    fn GetCurrentProcess() -> RawHandle;
    fn GetProcessTimes(
        process: RawHandle,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}

/// One live process of this user.
struct Process {
    id: u32,
    parent: u32,
    /// When it started, in the system's 100-nanosecond ticks.
    created: u64,
    /// Processor time, user plus system, in nanoseconds.
    processor: u64,
    /// Private committed bytes now, as [`crate::current_process_footprint`] reads them for this process.
    footprint: u64,
    /// The most private bytes it ever had committed.
    peak: u64,
    /// The bytes it has in physical memory, shared ones included.
    resident: u64,
    /// The program's file name.
    name: String,
}

/// Return one tab-separated row per live process owned by the current Windows user.
///
/// The columns are the macOS adapter's: `pid`, parent pid, current footprint, lifetime maximum footprint, resident
/// bytes and the program's file name. The footprint is the private committed memory, which the system must be able to
/// hold in memory or in its paging file. A process that has ended, or that this process may not read, is omitted:
/// an ordinary process cannot read the elevated ones of its own user.
pub fn process_table_text() -> io::Result<String> {
    let mut table = String::new();
    for process in processes()? {
        let Process {
            id,
            parent,
            footprint,
            peak,
            resident,
            name,
            ..
        } = process;
        let name = name.replace(['\t', '\n'], " ");
        writeln!(table, "{id}\t{parent}\t{footprint}\t{peak}\t{resident}\t{name}").map_err(io::Error::other)?;
    }
    Ok(table)
}

/// The processes [`process_table_text`] lists, each as its id, its parent's id, its current and its largest footprint
/// in bytes, and its processor time in nanoseconds. One call reads what a sample of several process trees needs.
pub fn windows_process_readings() -> io::Result<Vec<(u32, u32, u64, u64, u64)>> {
    let row = |process: Process| {
        (
            process.id,
            process.parent,
            process.footprint,
            process.peak,
            process.processor,
        )
    };
    Ok(processes()?.into_iter().map(row).collect())
}

/// Read every live process of this user.
///
/// Windows keeps the number of a process's starter after the starter ended and may give that number to a new process.
/// A listed process that is younger than its supposed child is therefore no parent, and the child's parent is 0, the
/// number of no program.
fn processes() -> io::Result<Vec<Process>> {
    // SAFETY: the call takes nothing, and the handle that names this process is valid as long as the process runs.
    let this = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
    let owner = process_owner(this)?;
    let mut found: Vec<Process> = entries()?.iter().filter_map(|entry| read(entry, &owner)).collect();
    let created: HashMap<u32, u64> = found.iter().map(|process| (process.id, process.created)).collect();
    for process in &mut found {
        if is_successor(created.get(&process.parent).copied(), process.created) {
            process.parent = 0;
        }
    }
    Ok(found)
}

/// Whether the process that has a parent's number started after the child, and so only took over the number.
fn is_successor(holder: Option<u64>, child: u64) -> bool {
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

/// Read one listed process, or nothing when it has ended, another account owns it or it may not be read.
fn read((id, parent, name): &(u32, u32, String), owner: &str) -> Option<Process> {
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
    if timed == 0 {
        return None;
    }
    // Another process's handle keeps an ended one listed; only an ended one has an end time.
    if ended != 0 {
        return None;
    }
    let memory = process_memory(handle.as_raw_handle()).ok()?;
    if process_owner(handle).ok()? != owner {
        return None;
    }
    Some(Process {
        id: *id,
        parent: *parent,
        created,
        processor: kernel.saturating_add(user).saturating_mul(100),
        footprint: u64::try_from(memory.private).ok()?,
        peak: u64::try_from(memory.peak_pagefile).ok()?,
        resident: u64::try_from(memory.working_set).ok()?,
        name: name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::{is_successor, process_table_text, windows_process_readings};
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};

    /// The memory the child of the tests below takes.
    const TAKEN: usize = 64 << 20;

    /// Start a copy of this program that takes memory and processor time, says so, and waits for its input to end.
    fn busy_child() -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", "windows_processes::tests::takes_memory_and_time"])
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
        let held = std::hint::black_box(vec![1_u8; TAKEN / 2]);
        drop(std::hint::black_box(vec![1_u8; TAKEN / 2]));
        let own = i64::from(std::process::id());
        let used = || -> std::io::Result<u64> {
            let found = windows_process_readings()?;
            Ok(found.iter().find(|row| i64::from(row.0) == own).map_or(0, |row| row.4))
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

    /// A live child has one row of the six columns every host gives, under its parent, with the memory it holds now
    /// below the most it ever held, and with its processor time. Once it has ended it has none, also while its owner
    /// still holds it.
    #[test]
    fn a_child_is_listed_with_its_parent_memory_and_time() -> Result<(), Box<dyn std::error::Error>> {
        let mut child = busy_child()?;
        let (id, own) = (child.id().to_string(), std::process::id());
        let row = |table: &str| -> Option<Vec<String>> {
            let mut fields = table
                .lines()
                .map(|line| line.split('\t').map(str::to_owned).collect::<Vec<_>>());
            fields.find(|fields| fields[0] == id)
        };
        let table = process_table_text();
        let readings = windows_process_readings();
        drop(child.stdin.take());
        let status = child.wait()?;
        let after = process_table_text()?;

        let table = table?;
        assert!(table.lines().all(|line| line.split('\t').count() == 6));
        let fields = row(&table).ok_or("the child has no row")?;
        assert_eq!(fields[1], own.to_string());
        let bytes = |field: usize| fields[field].parse::<usize>();
        let (footprint, peak, resident) = (bytes(2)?, bytes(3)?, bytes(4)?);
        assert!(footprint >= TAKEN / 2 && footprint < TAKEN, "{footprint}");
        assert!(peak >= TAKEN && peak < 2 * TAKEN, "{peak}");
        assert!(resident >= TAKEN / 2, "{resident}");
        let program = std::env::current_exe()?;
        assert_eq!(
            Some(fields[5].as_str()),
            program.file_name().and_then(|name| name.to_str())
        );

        let readings = readings?;
        let reading = readings.iter().find(|row| row.0 == child.id()).ok_or("no reading")?;
        assert_eq!(reading.1, own);
        assert!((100_000_000..20_000_000_000).contains(&reading.4), "{}", reading.4);
        assert!(status.success());
        assert!(row(&after).is_none(), "an ended process is still listed");
        Ok(())
    }

    /// This process reads itself as `current_process_footprint` does, and no process of the system is listed.
    #[test]
    fn the_table_holds_this_users_processes_alone() -> Result<(), Box<dyn std::error::Error>> {
        let readings = windows_process_readings()?;
        let own = readings
            .iter()
            .find(|row| row.0 == std::process::id())
            .ok_or("this process is not listed")?;
        let footprint = crate::current_process_footprint()?;
        assert!(own.2.abs_diff(footprint) < 64 << 20, "{} {footprint}", own.2);
        assert!(own.3 >= own.2);
        // 0 is the idle process and 4 the system's own.
        assert!(readings.iter().all(|row| ![0, 4].contains(&row.0)));
        assert!(!process_table_text()?.contains("\tcsrss.exe\n"));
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
}
