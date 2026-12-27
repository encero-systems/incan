//! Linux: the numbered folders of `/proc`, with each process's `stat` and `status` records and its processor clock.

use std::io;

use super::ProcessRecord;

/// Read each process's records; a process that ends or cannot be read meanwhile is left out.
///
/// The records are read as bytes, since the kernel keeps a program's name as bytes: a name that is not UTF-8, such as
/// one whose last character the kernel's 15 bytes cut in half, must not hide its process.
pub(super) fn process_records() -> io::Result<Vec<ProcessRecord>> {
    // SAFETY: `getuid` has no preconditions.
    let user = unsafe { libc::getuid() };
    let mut records = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let Ok(entry) = entry else { continue };
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<i64>().ok()) else {
            continue;
        };
        let (Ok(stat), Ok(status)) = (
            std::fs::read(entry.path().join("stat")),
            std::fs::read(entry.path().join("status")),
        ) else {
            continue;
        };
        let (stat, status) = (String::from_utf8_lossy(&stat), String::from_utf8_lossy(&status));
        let processor = crate::linux_cpu_time(pid).and_then(|time| u64::try_from(time).ok());
        if let Some(record) = super::linux_record(pid, &stat, &status, user, processor) {
            records.push(record);
        }
    }
    Ok(records)
}
