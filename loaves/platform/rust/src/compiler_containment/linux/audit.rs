//! Optional kernel witnesses for reads refused by the selected Landlock domain.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const AUDIT_LANDLOCK_ACCESS: u16 = 1423;
const AUDIT_LANDLOCK_DOMAIN: u16 = 1424;
const AUDIT_READ_GROUP: u32 = 1;
const HEADER_SIZE: usize = 16;

/// A close-on-exec multicast listener opened by the parent before the compiler starts.
pub(super) struct Audit(OwnedFd);

impl Audit {
    /// Subscribe to kernel audit events using the caller's existing audit-read authority.
    pub(super) fn listen() -> io::Result<Self> {
        // SAFETY: socket takes scalar constants, and the zeroed address is the kernel's sockaddr_nl layout.
        let (descriptor, mut address) = unsafe {
            (
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    libc::NETLINK_AUDIT,
                ),
                zeroed::<libc::sockaddr_nl>(),
            )
        };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: socket returned a new descriptor and its ownership now transfers to OwnedFd.
        let socket = unsafe { OwnedFd::from_raw_fd(descriptor) };
        address.nl_family = libc::AF_NETLINK.try_into().map_err(io::Error::other)?;
        address.nl_groups = AUDIT_READ_GROUP;
        let size = size_of::<libc::sockaddr_nl>().try_into().map_err(io::Error::other)?;
        // SAFETY: address is initialized and bind reads only the supplied length.
        if unsafe { libc::bind(socket.as_raw_fd(), (&raw const address).cast(), size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(socket))
    }

    /// Keep kernel records only for the domain allocated by this exact live compiler launch.
    pub(super) fn denied_reads(&self, pid: u32) -> Vec<String> {
        let mut matched = Vec::new();
        let mut records = Vec::new();
        let mut ready = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll receives one initialized descriptor and a bounded timeout to let the kernel enqueue the denial.
        if unsafe { libc::poll(&raw mut ready, 1, 25) } <= 0 {
            return matched;
        }
        for _ in 0..128 {
            let mut packet = [0u8; 8192];
            let Some(length) = self.kernel_message(&mut packet) else {
                break;
            };
            for (record, message) in audit_messages(&packet[..length]) {
                match record {
                    AUDIT_LANDLOCK_DOMAIN if field(message, "status") == Some("allocated") => {
                        if field(message, "pid").and_then(|value| value.parse::<u32>().ok()) == Some(pid)
                            && let Some(domain) = field(message, "domain")
                        {
                            matched.push(domain.to_owned());
                        }
                    }
                    AUDIT_LANDLOCK_ACCESS if is_read_denial(message) => {
                        if let (Some(domain), Some(path)) = (field(message, "domain"), audit_path(message)) {
                            records.push((domain.to_owned(), path));
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut paths: Vec<_> = records
            .into_iter()
            .filter_map(|(domain, path)| matched.contains(&domain).then_some(path))
            .collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    /// Receive one complete netlink datagram, authenticating its sender through the kernel address.
    fn kernel_message(&self, packet: &mut [u8]) -> Option<usize> {
        // SAFETY: sockaddr_nl is a C structure of integers. recvfrom fills the supplied buffers up to their sizes.
        let (length, sender) = unsafe {
            let mut sender: libc::sockaddr_nl = zeroed();
            let mut size = size_of::<libc::sockaddr_nl>().try_into().ok()?;
            let length = libc::recvfrom(
                self.0.as_raw_fd(),
                packet.as_mut_ptr().cast(),
                packet.len(),
                libc::MSG_TRUNC,
                (&raw mut sender).cast(),
                &raw mut size,
            );
            (usize::try_from(length).ok()?, sender)
        };
        (sender.nl_pid == 0 && length <= packet.len()).then_some(length)
    }
}

/// Split the datagram without reading past a record or treating its padding as audit text.
fn audit_messages(mut packet: &[u8]) -> impl Iterator<Item = (u16, &str)> {
    std::iter::from_fn(move || {
        let length = usize::try_from(u32::from_ne_bytes(packet.get(..4)?.try_into().ok()?)).ok()?;
        let kind = u16::from_ne_bytes(packet.get(4..6)?.try_into().ok()?);
        let message = std::str::from_utf8(packet.get(HEADER_SIZE..length)?)
            .ok()?
            .trim_end_matches('\0');
        packet = packet.get(((length + 3) & !3)..).unwrap_or_default();
        Some((kind, message))
    })
}

/// Read a scalar field of the audit record, whose name must start a whitespace-delimited token.
fn field<'a>(message: &'a str, name: &str) -> Option<&'a str> {
    message.split_ascii_whitespace().find_map(|token| {
        let (key, value) = token.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// A pathname from Landlock's read-right blockers rather than an unrelated denied operation.
fn is_read_denial(message: &str) -> bool {
    field(message, "blockers").is_some_and(|blockers| {
        blockers
            .split(',')
            .any(|blocker| matches!(blocker, "fs.read_file" | "fs.read_dir"))
    })
}

/// Decode kernel audit path quoting, including the hexadecimal form for bytes that cannot be quoted safely.
fn audit_path(message: &str) -> Option<String> {
    let (_, path) = message.split_once(" path=")?;
    if let Some(quoted) = path.strip_prefix('"') {
        return Some(quoted.split_once('"')?.0.to_owned());
    }
    let hex = path.split_ascii_whitespace().next()?.as_bytes();
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes = hex
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}
