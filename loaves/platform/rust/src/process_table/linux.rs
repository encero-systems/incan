//! Linux: the numbered folders of `/proc`, with each process's `stat` and `status` records and its processor clock.

use std::io;

use super::ProcessRecord;

/// Read each process's records; a process that ends or cannot be read meanwhile is left out.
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
            std::fs::read_to_string(entry.path().join("stat")),
            std::fs::read_to_string(entry.path().join("status")),
        ) else {
            continue;
        };
        let processor = crate::linux_cpu_time(pid).and_then(|time| u64::try_from(time).ok());
        if let Some(record) = super::linux_record(pid, &stat, &status, user, processor) {
            records.push(record);
        }
    }
    Ok(records)
}
