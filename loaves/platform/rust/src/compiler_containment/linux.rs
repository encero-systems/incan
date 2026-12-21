//! Linux filesystem and IPC enforcement installed before the compiler's first instruction.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Output};

use super::{Grant, capture, spawn_piped};

mod audit;

use audit::Audit;

const EXECUTE: u64 = 1 << 0;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const READ: u64 = READ_FILE | READ_DIR;
// Scratch may be populated, renamed and cleaned. Device nodes, FIFOs and sockets stay outside the write grant.
const WRITE: u64 = (1 << 1) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 12) | (1 << 13) | (1 << 14);
// Landlock ABI 3 added truncation; older hosts cannot enforce the output boundary.
const FILE_RIGHTS: u64 = (1 << 15) - 1;
const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;

#[repr(C, packed)]
struct PathBeneath {
    access: u64,
    parent: libc::c_int,
}

/// Attach one prepared ruleset and one seccomp filter to the child before executing rustc.
pub(super) fn run(command: &mut Command, grant: &Grant) -> io::Result<(u32, Output, Vec<String>)> {
    let audit = configure(command, grant, true)?;
    let (pid, output) = capture(command)
        .map_err(|error| io::Error::new(error.kind(), format!("Landlock/seccomp compiler start: {error}")))?;
    let denied = match audit {
        Some(audit) if !output.status.success() => audit.denied_reads(pid),
        _ => Vec::new(),
    };
    Ok((pid, output, denied))
}

/// Start a process already carrying its immutable filesystem and syscall grant.
pub(super) fn spawn(command: &mut Command, grant: &Grant) -> io::Result<Child> {
    configure(command, grant, false)?;
    spawn_piped(command)
}

/// Prepare the same kernel grant for a foreground invocation or a compiler with caller-owned pipes.
fn configure(command: &mut Command, grant: &Grant, report_denials: bool) -> io::Result<Option<Audit>> {
    let (rules, abi) = ruleset(grant).map_err(|error| io::Error::new(error.kind(), format!("Landlock: {error}")))?;
    let audit = (report_denials && abi >= 7).then(Audit::listen).and_then(Result::ok);
    // LANDLOCK_RESTRICT_SELF_LOG_NEW_EXEC_ON enables denial records after exec on ABI 7 and later.
    let flags = if audit.is_some() { 1u32 << 1 } else { 0 };
    let filter = filter()?;
    // SAFETY: owned rules and instructions were prepared in the parent and outlive the child callback. The
    // callback uses raw syscalls with live arguments and returns a raw OS error through Rust's spawn pipe.
    unsafe {
        command.pre_exec(move || restrict(&rules, &filter, flags));
    }
    Ok(audit)
}

/// Require a kernel with the file operations needed by the complete write boundary.
fn ruleset(grant: &Grant) -> io::Result<(OwnedFd, libc::c_long)> {
    // SAFETY: the query takes no user memory. Creating the ruleset reads just the initial u64 ABI field.
    let abi = checked(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) })?;
    if abi < 3 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Landlock ABI 3 or newer is required",
        ));
    }
    let raw = checked(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const FILE_RIGHTS_VALUE,
            size_of::<u64>(),
            0u32,
        )
    })?;
    // SAFETY: the successful call returned a new descriptor, which this value now owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw.try_into().map_err(io::Error::other)?) };
    for path in &grant.directories {
        add_path(&fd, path, READ_DIR)?;
    }
    for path in &grant.read {
        add_path(&fd, path, if path.is_dir() { READ } else { READ_FILE })?;
    }
    for path in &grant.write {
        add_path(&fd, path, READ | WRITE)?;
    }
    for path in &grant.execute {
        add_path(&fd, path, READ_FILE | EXECUTE)?;
    }
    Ok((fd, abi))
}

static FILE_RIGHTS_VALUE: u64 = FILE_RIGHTS;

/// Add one rule using an O_PATH handle to the exact filesystem object.
fn add_path(rules: &OwnedFd, path: &Path, access: u64) -> io::Result<()> {
    let parent = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
        .open(path)?;
    let rule = PathBeneath {
        access,
        parent: parent.as_raw_fd(),
    };
    // SAFETY: both descriptors and the packed kernel rule are live for the duration of the call.
    checked(unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            rules.as_raw_fd(),
            1u32,
            &raw const rule,
            0u32,
        )
    })?;
    Ok(())
}

/// Remove authority from extra inherited descriptors, then install the irreversible filesystem and syscall rules.
fn restrict(rules: &OwnedFd, filter: &[libc::sock_filter], landlock_flags: u32) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: filter
            .len()
            .try_into()
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: the scalar kernel arguments have their documented widths, and the filter slice stays live throughout.
    unsafe {
        checked(libc::syscall(
            libc::SYS_close_range,
            3u32,
            u32::MAX,
            CLOSE_RANGE_CLOEXEC,
        ))?;
        checked(libc::syscall(
            libc::SYS_prctl,
            libc::PR_SET_NO_NEW_PRIVS,
            1usize,
            0usize,
            0usize,
            0usize,
        ))?;
        checked(libc::syscall(
            libc::SYS_landlock_restrict_self,
            rules.as_raw_fd(),
            landlock_flags,
        ))?;
        checked(libc::syscall(libc::SYS_seccomp, 1u32, 0u32, &raw const program))?;
    }
    Ok(())
}

/// Match the kernel's architecture field before interpreting system call numbers.
fn audit_architecture() -> io::Result<u32> {
    if cfg!(target_arch = "aarch64") {
        return Ok(0xc000_00b7);
    }
    if cfg!(target_arch = "x86_64") {
        return Ok(0xc000_003e);
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no seccomp compiler filter for this architecture",
    ))
}

/// Refuse network, local IPC and cross-process descriptor acquisition. Only the native syscall ABI is admitted.
fn filter() -> io::Result<Vec<libc::sock_filter>> {
    const LOAD: u16 = 0x20;
    const EQUAL: u16 = 0x15;
    const AT_LEAST: u16 = 0x35;
    const RETURN: u16 = 0x06;
    const KILL: u32 = 0x8000_0000;
    const DENY: u32 = 0x0005_0000 | libc::EPERM as u32;
    const ALLOW: u32 = 0x7fff_0000;
    let mut rules = vec![
        instruction(LOAD, 0, 0, 4), // seccomp_data.arch
        instruction(EQUAL, 1, 0, audit_architecture()?),
        instruction(RETURN, 0, 0, KILL),
        instruction(LOAD, 0, 0, 0),               // seccomp_data.nr
        instruction(AT_LEAST, 0, 1, 0x4000_0000), // x32 is a different syscall ABI.
        instruction(RETURN, 0, 0, KILL),
    ];
    for call in [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        libc::SYS_sendto,
        libc::SYS_sendmsg,
        libc::SYS_sendmmsg,
        libc::SYS_recvmsg,
        libc::SYS_recvmmsg,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_ptrace,
        libc::SYS_pidfd_getfd,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_shmctl,
        libc::SYS_semget,
        libc::SYS_semop,
        libc::SYS_semtimedop,
        libc::SYS_semctl,
        libc::SYS_msgget,
        libc::SYS_msgsnd,
        libc::SYS_msgrcv,
        libc::SYS_msgctl,
        libc::SYS_mq_open,
        libc::SYS_mq_unlink,
        libc::SYS_kill,
        libc::SYS_tkill,
        libc::SYS_tgkill,
        libc::SYS_pidfd_send_signal,
        libc::SYS_rt_sigqueueinfo,
        libc::SYS_rt_tgsigqueueinfo,
    ] {
        rules.push(instruction(EQUAL, 0, 1, call.try_into().map_err(io::Error::other)?));
        rules.push(instruction(RETURN, 0, 0, DENY));
    }
    rules.push(instruction(RETURN, 0, 0, ALLOW));
    Ok(rules)
}

/// Construct one classic BPF instruction in the layout seccomp's kernel API accepts.
fn instruction(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// Keep the kernel errno intact, including from the post-fork setup path.
fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}
