//! Linux filesystem and IPC enforcement installed before the compiler's first instruction.

use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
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
// A granted file may be written and truncated; the rights to create or remove entries apply to folders alone.
const CHANGE_FILE: u64 = (1 << 1) | (1 << 14);
// Scratch may be populated, renamed and cleaned. Device nodes, FIFOs and sockets stay outside the write grant.
const WRITE: u64 = CHANGE_FILE | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 12) | (1 << 13);
// Landlock ABI 3 added truncation; older hosts cannot enforce the output boundary.
const FILE_RIGHTS: u64 = (1 << 15) - 1;
// Landlock ABI 6 scopes abstract Unix sockets and signals to the domain and the domains nested in it.
const SCOPED: u64 = (1 << 0) | (1 << 1);
const SCOPED_ABI: libc::c_long = 6;
const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;

/// The kernel's `landlock_ruleset_attr`. A kernel older than ABI 6 is handed only its leading file rights.
#[repr(C)]
struct RulesetAttributes {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    access: u64,
    parent: libc::c_int,
}

/// Attach one prepared ruleset and one seccomp filter to the child before executing rustc.
pub(super) fn run(command: &mut Command, grant: &Grant) -> io::Result<(u32, Output, Vec<String>)> {
    let audit = configure(command, grant, true)?;
    let (pid, output) =
        capture(command).map_err(|error| super::start_error(error, "Landlock/seccomp compiler start"))?;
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
    let (rules, abi) =
        ruleset(grant, true).map_err(|error| io::Error::new(error.kind(), format!("Landlock: {error}")))?;
    let audit = (report_denials && abi >= 7).then(Audit::listen).and_then(Result::ok);
    // LANDLOCK_RESTRICT_SELF_LOG_NEW_EXEC_ON enables denial records after exec on ABI 7 and later.
    let flags = if audit.is_some() { 1u32 << 1 } else { 0 };
    let filter = filter(true, abi >= SCOPED_ABI)?;
    let pipe = grant.child_pipe();
    // SAFETY: owned rules and instructions were prepared in the parent and outlive the child callback, which runs
    // `restrict` in the forked child before exec, as its contract requires. It uses raw syscalls with live arguments
    // and returns a raw OS error through Rust's spawn pipe.
    unsafe {
        command.pre_exec(move || restrict(&rules, &filter, flags, pipe));
    }
    Ok(audit)
}

/// Prepare the same irreversible restrictions with the program's independent read, write and process rights. The
/// interpreter was read during this launch's startup validation; admission consumes that value without reopening it.
pub(super) fn prepare_program(
    command: &mut Command,
    program: &Path,
    interpreter: Option<&str>,
    grant: &Grant,
    may_spawn: bool,
) -> io::Result<()> {
    let (rules, abi) = ruleset(grant, false)
        .map_err(|error| io::Error::new(error.kind(), format!("governed program Landlock: {error}")))?;
    admit_program_startup(&rules, program, interpreter, grant, may_spawn)
        .map_err(|error| io::Error::new(error.kind(), format!("governed program loader: {error}")))?;
    let filter = filter(may_spawn, abi >= SCOPED_ABI)?;
    // SAFETY: the callback owns the prepared kernel rules and runs `restrict` in the forked child before exec, the
    // same post-fork setup as the compiler.
    unsafe {
        command.pre_exec(move || restrict(&rules, &filter, 0, None));
    }
    Ok(())
}

/// Admit the initial ELF and the exact trusted GNU runtime files required for ordinary native startup, using the
/// interpreter already read and validated at this launch's startup boundary.
fn admit_program_startup(
    rules: &OwnedFd,
    program: &Path,
    interpreter: Option<&str>,
    grant: &Grant,
    may_spawn: bool,
) -> io::Result<()> {
    add_path(rules, program, READ_FILE)?;
    let Some(interpreter) = interpreter else {
        return Ok(());
    };
    let expected = if cfg!(target_arch = "aarch64") {
        "/lib/ld-linux-aarch64.so.1"
    } else {
        "/lib64/ld-linux-x86-64.so.2"
    };
    if interpreter != expected {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported ELF interpreter {interpreter}"),
        ));
    }
    let loader = Path::new(expected).canonicalize()?;
    if may_spawn && !grant.execute.contains(&loader) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("host.process.spawn scope excludes the host loader {}", loader.display()),
        ));
    }
    admit_trusted_startup_file(rules, &loader, READ_FILE | EXECUTE)?;
    let directory = loader.parent().ok_or(io::ErrorKind::InvalidData)?;
    for name in [
        "libc.so.6",
        "libgcc_s.so.1",
        "libm.so.6",
        "libpthread.so.0",
        "libdl.so.2",
        "librt.so.1",
    ] {
        let path = directory.join(name);
        match admit_trusted_startup_file(rules, &path, READ_FILE) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Add a host startup object only when its physical file belongs to the system and has no ordinary writers.
fn admit_trusted_startup_file(rules: &OwnedFd, path: &Path, access: u64) -> io::Result<()> {
    let physical = path.canonicalize()?;
    let metadata = fs::metadata(&physical)?;
    if !metadata.is_file() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("untrusted startup file {}", path.display()),
        ));
    }
    add_path(rules, &physical, access)
}

/// Require a kernel with the file operations needed by the complete write boundary, then add the grant's rules. An
/// executable grant carries the right to read the file as well as to run it: `execve` opens its file for reading, so
/// Landlock refuses to start a program it may execute but not read. A write grant that names a
/// file carries only the rights a file can hold, which Landlock requires of a rule on a file.
///
/// From ABI 6 the ruleset also scopes signals and abstract Unix sockets to the domain, which `filter` relies on to
/// leave the signal calls open; the returned ABI tells it whether the kernel did.
fn ruleset(grant: &Grant, compiler: bool) -> io::Result<(OwnedFd, libc::c_long)> {
    // SAFETY: the query takes no user memory. Creating the ruleset reads just the initial u64 ABI field.
    let abi = checked(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) })?;
    if abi < 3 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Landlock ABI 3 or newer is required",
        ));
    }
    let size = if abi >= SCOPED_ABI {
        size_of::<RulesetAttributes>()
    } else {
        size_of::<u64>()
    };
    // SAFETY: the kernel reads `size` bytes of the static attributes, which hold at least that many.
    let raw = checked(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const RULESET_ATTRIBUTES,
            size,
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
        let access = match (compiler, path.is_dir()) {
            (true, true) => READ | WRITE,
            (true, false) => READ_FILE | CHANGE_FILE,
            (false, true) => WRITE,
            (false, false) => CHANGE_FILE,
        };
        add_path(&fd, path, access)?;
    }
    for path in &grant.execute {
        add_path(&fd, path, READ_FILE | EXECUTE)?;
    }
    Ok((fd, abi))
}

/// What every ruleset handles: the file rights, no network rights, which the system call filter refuses whole, and
/// from ABI 6 the scopes.
static RULESET_ATTRIBUTES: RulesetAttributes = RulesetAttributes {
    handled_access_fs: FILE_RIGHTS,
    handled_access_net: 0,
    scoped: SCOPED,
};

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

/// Remove authority from extra inherited descriptors, create the grant's job pipe if it has one, then install the
/// irreversible filesystem and syscall rules.
///
/// # Safety
///
/// Call it only in a forked child before exec, from a `pre_exec` callback: it places the job pipe on descriptor
/// numbers that, in any other process, may belong to someone else.
unsafe fn restrict(
    rules: &OwnedFd,
    filter: &[libc::sock_filter],
    landlock_flags: u32,
    pipe: Option<super::ChildJobPipe>,
) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: filter
            .len()
            .try_into()
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: close_range takes three scalar arguments of their documented widths and only marks this child's own
    // descriptors close-on-exec.
    unsafe {
        checked(libc::syscall(
            libc::SYS_close_range,
            3u32,
            u32::MAX,
            CLOSE_RANGE_CLOEXEC,
        ))?;
    }
    // SAFETY: `restrict`'s own contract places this in the forked child before exec, and the sweep above has run.
    unsafe { super::create_job_pipe(pipe)? };
    // SAFETY: the scalar kernel arguments have their documented widths, and the filter slice stays live throughout.
    unsafe {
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

/// Refuse network, local IPC, cross-process descriptor acquisition, the user's kernel keyrings, which no path names,
/// and typing into a terminal. Only the native syscall ABI is admitted.
///
/// Where Landlock scopes signals to the domain (`signals_scoped`), the signal calls stay open, so a process can still
/// abort itself and end what it started, and Landlock refuses a signal to anything outside. An older kernel refuses
/// every signal call here instead, which ends an abort by `SIGSEGV`. A terminal request is matched on its low 32 bits,
/// the command the kernel reads.
fn filter(may_spawn: bool, signals_scoped: bool) -> io::Result<Vec<libc::sock_filter>> {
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
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_keyctl,
    ] {
        rules.push(instruction(EQUAL, 0, 1, call.try_into().map_err(io::Error::other)?));
        rules.push(instruction(RETURN, 0, 0, DENY));
    }
    if !signals_scoped {
        for call in [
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
    }
    // An ioctl returns here, so the accumulator still holds the call number for every rule that follows.
    let request = |command: libc::Ioctl| u32::try_from(command).map_err(io::Error::other);
    rules.extend([
        instruction(EQUAL, 0, 5, libc::SYS_ioctl.try_into().map_err(io::Error::other)?),
        instruction(LOAD, 0, 0, 24), // The low half of the second argument: the request.
        instruction(EQUAL, 2, 0, request(libc::TIOCSTI)?),
        instruction(EQUAL, 1, 0, request(libc::TIOCLINUX)?),
        instruction(RETURN, 0, 0, ALLOW),
        instruction(RETURN, 0, 0, DENY),
    ]);
    if !may_spawn {
        // clone3's flags reside in caller memory. Returning ENOSYS makes libc use clone for threads.
        rules.push(instruction(
            EQUAL,
            0,
            1,
            libc::SYS_clone3.try_into().map_err(io::Error::other)?,
        ));
        rules.push(instruction(RETURN, 0, 0, 0x0005_0000 | libc::ENOSYS as u32));
        #[cfg(target_arch = "x86_64")]
        for call in [libc::SYS_fork, libc::SYS_vfork] {
            rules.push(instruction(EQUAL, 0, 1, call.try_into().map_err(io::Error::other)?));
            rules.push(instruction(RETURN, 0, 0, DENY));
        }
        const BIT_SET: u16 = 0x45;
        rules.extend([
            instruction(EQUAL, 0, 3, libc::SYS_clone.try_into().map_err(io::Error::other)?),
            instruction(LOAD, 0, 0, 16), // First syscall argument: clone flags on the admitted Linux architectures.
            instruction(BIT_SET, 1, 0, libc::CLONE_THREAD as u32),
            instruction(RETURN, 0, 0, DENY),
        ]);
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
