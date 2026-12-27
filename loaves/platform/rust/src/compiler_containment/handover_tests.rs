//! Conformance of the job pipe a contained compiler is handed at start: exactly its own two descriptors, used by
//! number, holding the extra jobs it took, and every job returned to the pool on every path.

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use super::job_pipe::MOST_EXTRA_JOBS;
use super::{contained_compiler, contained_compiler_with_jobs, open_job_pool, own_program_loader};

/// Set in a probe child to its mode; the parent test never sees it.
const PROBE_VARIABLE: &str = "INCAN_TEST_HANDOVER_PROBE";
/// The fixture directory a waiting probe signals through.
const SIGNAL_VARIABLE: &str = "INCAN_TEST_HANDOVER_SIGNALS";
/// A granted file a reporting probe writes its report to as well, when it is set.
const WRITTEN_VARIABLE: &str = "INCAN_TEST_HANDOVER_WRITTEN";
/// The highest descriptor a probe asks about, well above where the test places one.
const PROBED: RawFd = 1024;
/// Where the test places a descriptor of its own before a start.
const HIGH: RawFd = 700;

/// A fixture directory and a non-blocking job pool owned by one test.
struct Pool {
    directory: PathBuf,
    path: PathBuf,
    pipe: File,
}

impl Pool {
    /// A named pipe opened for reading and writing without blocking, holding `tokens` bytes.
    fn holding(name: &str, tokens: usize) -> io::Result<Self> {
        let directory = std::env::temp_dir().join(format!("incan-handover-{name}-{}", std::process::id()));
        fs::create_dir(&directory)?;
        let directory = directory.canonicalize()?;
        let path = directory.join("jobs");
        let spelled = CString::new(path.as_os_str().as_encoded_bytes()).map_err(io::Error::other)?;
        // SAFETY: the path is a live NUL-terminated string and mkfifo only reads it.
        if unsafe { libc::mkfifo(spelled.as_ptr(), 0o600) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)?;
        pipe.write_all(&vec![b'+'; tokens])?;
        Ok(Self { directory, path, pipe })
    }

    /// A second, blocking handle on the same pool, as an uncontained rustc reads it.
    fn blocking(&self) -> io::Result<File> {
        OpenOptions::new().read(true).write(true).open(&self.path)
    }

    /// The tokens the pool holds now, left in place.
    fn count(&self) -> io::Result<usize> {
        let mut buffer = [0u8; 1024];
        let count = match (&self.pipe).read(&mut buffer) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => 0,
            Err(error) => return Err(error),
        };
        (&self.pipe).write_all(&buffer[..count])?;
        Ok(count)
    }

    /// The pool's status flags.
    fn flags(&self) -> RawFd {
        // SAFETY: F_GETFL only reads the status flags of the test's own descriptor.
        unsafe { libc::fcntl(self.pipe.as_raw_fd(), libc::F_GETFL) }
    }
}

impl Drop for Pool {
    /// Remove only the test's own directory.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// This test binary, started again to run only the ignored test `name`.
fn this_test(name: &str) -> io::Result<(Command, PathBuf)> {
    let program = std::env::current_exe()?.canonicalize()?;
    let (_, module) = module_path!().split_once("::").ok_or(io::ErrorKind::InvalidData)?;
    let mut command = Command::new(&program);
    command.args([
        "--exact",
        &format!("{module}::{name}"),
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    Ok((command, program))
}

/// This test binary, started again as the ignored probe, contained with only itself to run and the host runtime its
/// start needs, as `startup_grant` gives it: the command, its reads and its executables.
fn probe(mode: &str, signals: Option<&Path>) -> io::Result<(Command, Vec<String>, Vec<String>)> {
    let (mut command, program) = this_test("handover_probe")?;
    command
        .env_clear()
        .env(PROBE_VARIABLE, mode)
        .env("CARGO_MAKEFLAGS", "-j99 --jobserver-auth=fifo:/the/caller/s/own");
    if let Some(directory) = signals {
        command.env(SIGNAL_VARIABLE, directory);
    }
    let (read, execute) = startup_grant(&program)?;
    Ok((command, read, execute))
}

/// The grant that lets `program` start, as a compiler's caller gives it: the program to execute and, when its header
/// names an ELF loader, that loader to execute and the host's system library folders to read. Without them a
/// dynamically linked program cannot start under Linux containment; a program that names no loader needs neither.
fn startup_grant(program: &Path) -> io::Result<(Vec<String>, Vec<String>)> {
    let mut execute = vec![program.to_string_lossy().into_owned()];
    let Some(loader) = own_program_loader(program.to_string_lossy().into_owned())? else {
        return Ok((Vec::new(), execute));
    };
    execute.push(loader);
    let read = ["/usr/lib", "/usr/lib64", "/lib", "/lib64"]
        .into_iter()
        .filter(|folder| Path::new(folder).exists())
        .map(str::to_owned)
        .collect();
    Ok((read, execute))
}

/// What a probe printed: its open descriptors, its job flags and the tokens its pipe held.
struct Report {
    open: Vec<RawFd>,
    flags: String,
    tokens: usize,
}

/// The descriptors, flags and token count the child printed on its `open:`, `flags:` and `tokens:` lines.
fn reported(stdout: &[u8]) -> Report {
    let text = String::from_utf8_lossy(stdout);
    let mut report = Report {
        open: Vec::new(),
        flags: String::new(),
        tokens: 0,
    };
    for line in text.lines() {
        if let Some(numbers) = line.strip_prefix("open:") {
            report.open = numbers.split_whitespace().filter_map(|fd| fd.parse().ok()).collect();
        } else if let Some(value) = line.strip_prefix("flags:") {
            report.flags = value.to_owned();
        } else if let Some(count) = line.strip_prefix("tokens:") {
            report.tokens = count.parse().unwrap_or(usize::MAX);
        }
    }
    report
}

/// The two descriptors a job flag names, read end first, as the probe must use them.
fn numbers(flags: &str) -> Vec<RawFd> {
    let auth = flags.split("--jobserver-auth=").nth(1).unwrap_or("");
    auth.split(',').filter_map(|fd| fd.trim().parse().ok()).collect()
}

/// The two descriptors a job flag names, ascending, to compare with the descriptors a probe found open.
fn named(flags: &str) -> Vec<RawFd> {
    let mut descriptors = numbers(flags);
    descriptors.sort_unstable();
    descriptors
}

/// Wait until `path` exists; the probe makes it, so no timing decides an assertion.
fn await_signal(path: &Path) -> io::Result<()> {
    let started = Instant::now();
    while !path.exists() {
        if started.elapsed() > Duration::from_secs(60) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} never appeared", path.display()),
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// A descriptor of the test's own, close-on-exec, at `HIGH` while it lives.
fn high_descriptor() -> io::Result<OwnedFd> {
    let file = File::open("/dev/null")?;
    // SAFETY: F_DUPFD_CLOEXEC duplicates the live descriptor onto the lowest free number at or above HIGH.
    let duplicate = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, HIGH) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the number was just created by this call and is owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

/// Inside a probe child: name every open descriptor above 2 by asking for its flags, never by a `/dev/fd` path, count
/// the tokens in the job pipe by its numbers and put them back, write the job flags to the granted file named by
/// `WRITTEN_VARIABLE` when there is one, and in `wait` mode hold until the parent signals.
#[test]
#[ignore = "started by the handover tests inside a contained process"]
fn handover_probe() -> io::Result<()> {
    let Ok(mode) = std::env::var(PROBE_VARIABLE) else {
        return Ok(());
    };
    let open: Vec<String> = (3..PROBED)
        // SAFETY: F_GETFD only reads the descriptor table entry of each number.
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0)
        .map(|fd| fd.to_string())
        .collect();
    let flags = std::env::var("CARGO_MAKEFLAGS").unwrap_or_default();
    // libtest has printed the test's name without ending its line; the report starts on lines of its own.
    println!();
    println!("open:{}", open.join(" "));
    println!("flags:{flags}");
    if let Some(written) = std::env::var_os(WRITTEN_VARIABLE) {
        fs::write(written, &flags)?;
    }
    if let [read, write] = numbers(&flags)[..] {
        let mut tokens = [0u8; MOST_EXTRA_JOBS as usize];
        // SAFETY: both numbers are the ends of the job pipe this process created for itself at start, and the buffer
        // is live for both calls.
        let count = unsafe {
            let status = libc::fcntl(read, libc::F_GETFL);
            libc::fcntl(read, libc::F_SETFL, status | libc::O_NONBLOCK);
            let count = libc::read(read, tokens.as_mut_ptr().cast(), tokens.len()).max(0) as usize;
            if count > 0 && libc::write(write, tokens.as_ptr().cast(), count) != count as isize {
                return Err(io::Error::last_os_error());
            }
            count
        };
        println!("tokens:{count}");
    }
    if mode == "wait" {
        let signals = PathBuf::from(std::env::var_os(SIGNAL_VARIABLE).ok_or(io::ErrorKind::NotFound)?);
        fs::write(signals.join("started"), "")?;
        await_signal(&signals.join("go"))?;
    }
    Ok(())
}

/// A contained compiler holds its job pipe and no other descriptor of its caller, every job returns to the pool, and a
/// write grant that names a file, rather than a folder, lets it write that file.
#[test]
fn a_contained_compiler_keeps_exactly_its_job_pipe_and_returns_every_job() -> io::Result<()> {
    let pool = Pool::holding("only", 4)?;
    let flags_before = pool.flags();
    let _high = high_descriptor()?;
    let (mut command, read, execute) = probe("report", None)?;
    let written = pool.directory.join("written");
    fs::write(&written, "")?;
    command.env(WRITTEN_VARIABLE, &written);
    let write = vec![written.to_string_lossy().into_owned()];
    let (_, output, _, jobs, lost, _) =
        contained_compiler_with_jobs(&mut command, read, vec![], write, execute, &pool.pipe, 8)?;
    assert_eq!(lost, 0);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report = reported(&output.stdout);
    // The platform's flags replace the caller's and name only the two numbers the child holds; its pipe holds the
    // four extra jobs it took, and its own job is the fifth.
    assert!(report.flags.starts_with("-j5 --jobserver-auth="), "{}", report.flags);
    assert_eq!(report.open, named(&report.flags));
    assert!(report.open.iter().all(|fd| *fd > 2 && *fd != HIGH));
    assert_eq!((report.tokens, jobs), (4, 5));
    assert_eq!(fs::read_to_string(&written)?, report.flags);
    assert_eq!(pool.count()?, 4);
    assert_eq!(pool.flags(), flags_before);
    // The caller's own value is back on its command.
    let caller = command.get_envs().find(|(name, _)| *name == "CARGO_MAKEFLAGS");
    assert_eq!(
        caller.and_then(|(_, value)| value).and_then(|value| value.to_str()),
        Some("-j99 --jobserver-auth=fifo:/the/caller/s/own")
    );
    Ok(())
}

#[test]
fn a_contained_compiler_without_a_job_pipe_keeps_no_descriptor() -> io::Result<()> {
    let _high = high_descriptor()?;
    let (mut command, read, execute) = probe("report", None)?;
    command.env_remove("CARGO_MAKEFLAGS");
    let (_, output, _) = contained_compiler(&mut command, read, vec![], vec![], execute)?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report = reported(&output.stdout);
    assert_eq!(
        (report.open, report.flags, report.tokens),
        (Vec::new(), String::new(), 0)
    );
    Ok(())
}

#[test]
fn a_start_takes_at_most_its_share_and_an_empty_pool_leaves_its_own_job() -> io::Result<()> {
    let pool = Pool::holding("share", 4)?;
    let signals = pool.directory.join("signals");
    fs::create_dir(&signals)?;
    let first_pool = pool.pipe.try_clone()?;
    let first_signals = signals.clone();
    let first = thread::spawn(move || -> io::Result<_> {
        let (mut command, read, execute) = probe("wait", Some(&first_signals))?;
        let write = vec![first_signals.to_string_lossy().into_owned()];
        contained_compiler_with_jobs(&mut command, read, vec![], write, execute, &first_pool, 2)
    });
    await_signal(&signals.join("started"))?;
    // The first start holds its share of two; the second takes the other two.
    let (mut command, read, execute) = probe("report", None)?;
    let (_, output, _, second, lost, _) =
        contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &pool.pipe, 2)?;
    assert_eq!(lost, 0);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!((reported(&output.stdout).tokens, second), (2, 3));
    // With the second's jobs back and the first still holding two, an empty pool start runs only its own job.
    let held = pool.count()?;
    let mut drained = vec![0u8; held];
    (&pool.pipe).read_exact(&mut drained)?;
    let (mut command, read, execute) = probe("report", None)?;
    let (_, output, _, empty, _, _) =
        contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &pool.pipe, 2)?;
    (&pool.pipe).write_all(&drained)?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report = reported(&output.stdout);
    assert!(report.flags.starts_with("-j1 --jobserver-auth="), "{}", report.flags);
    assert_eq!(report.open, named(&report.flags));
    assert_eq!((report.tokens, empty), (0, 1));
    fs::write(signals.join("go"), "")?;
    let (_, first_output, _, first_jobs, _, _) = first
        .join()
        .map_err(|_| io::Error::other("the first probe panicked"))??;
    assert!(
        first_output.status.success(),
        "{}",
        String::from_utf8_lossy(&first_output.stderr)
    );
    assert_eq!((held, first_jobs), (2, 3));
    assert_eq!(pool.count()?, 4);
    Ok(())
}

#[test]
fn a_blocking_pool_handle_is_refused_and_keeps_its_tokens() -> io::Result<()> {
    let pool = Pool::holding("blocking", 3)?;
    let blocking = pool.blocking()?;
    let (mut command, read, execute) = probe("report", None)?;
    let refused = contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &blocking, 3);
    assert_eq!(
        refused.err().map(|error| error.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
    assert_eq!(pool.count()?, 3);
    Ok(())
}

#[test]
fn a_pool_that_is_not_a_named_pipe_is_refused_and_left_unchanged() -> io::Result<()> {
    let pool = Pool::holding("regular", 0)?;
    let path = pool.directory.join("notes.txt");
    let text = b"a user's own file, never a job pool\n";
    fs::write(&path, text)?;
    let spelled = path.to_str().ok_or(io::ErrorKind::InvalidData)?;
    assert_eq!(
        open_job_pool(spelled).err().map(|error| error.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
    // A handle opened elsewhere is judged by what it opened, not by its path.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)?;
    let (mut command, read, execute) = probe("report", None)?;
    let refused = contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &file, 4);
    assert_eq!(
        refused.err().map(|error| error.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
    assert_eq!(fs::read(&path)?, text);
    Ok(())
}

#[test]
fn jobs_the_pool_cannot_take_back_are_reported_beside_a_successful_compile() -> io::Result<()> {
    let pool = Pool::holding("lossy", 4)?;
    // A handle that can read tokens but never write them back.
    let reader = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&pool.path)?;
    let (mut command, read, execute) = probe("report", None)?;
    let (_, output, _, jobs, lost, reason) =
        contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &reader, 4)?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(reported(&output.stdout).tokens, 4);
    assert_eq!((jobs, lost), (5, 4));
    assert!(!reason.is_empty());
    assert_eq!(pool.count()?, 0);
    Ok(())
}

#[test]
fn a_start_takes_what_other_readers_left_and_never_waits() -> io::Result<()> {
    let pool = Pool::holding("readers", 3)?;
    // Another reader of the shared, blocking description takes two tokens first.
    let mut shared = pool.blocking()?;
    let mut two = [0u8; 2];
    shared.read_exact(&mut two)?;
    let (mut command, read, execute) = probe("report", None)?;
    let (_, output, _, jobs, lost, _) =
        contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &pool.pipe, 4)?;
    assert_eq!(lost, 0);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!((reported(&output.stdout).tokens, jobs), (1, 2));
    // With the pool empty and that reader blocked waiting for a token, a start still returns at once with its own job.
    let mut last = [0u8; 1];
    (&pool.pipe).read_exact(&mut last)?;
    let waiting = thread::spawn(move || -> io::Result<File> {
        let mut token = [0u8; 1];
        shared.read_exact(&mut token)?;
        Ok(shared)
    });
    let (mut command, read, execute) = probe("report", None)?;
    let (_, output, _, jobs, lost, _) =
        contained_compiler_with_jobs(&mut command, read, vec![], vec![], execute, &pool.pipe, 4)?;
    assert_eq!(lost, 0);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!((reported(&output.stdout).tokens, jobs), (0, 1));
    (&pool.pipe).write_all(&last)?;
    let shared = waiting
        .join()
        .map_err(|_| io::Error::other("the waiting reader panicked"))??;
    (&shared).write_all(&[two[0], two[1], b'+'])?;
    assert_eq!(pool.count()?, 3);
    Ok(())
}

#[test]
fn a_start_that_fails_returns_every_job_it_took() -> io::Result<()> {
    let pool = Pool::holding("failed", 4)?;
    let unrunnable = pool.directory.join("unrunnable");
    fs::write(&unrunnable, "not a program")?;
    fs::set_permissions(&unrunnable, fs::Permissions::from_mode(0o600))?;
    let (_, _, execute) = probe("report", None)?;
    let mut command = Command::new(&unrunnable);
    let started = contained_compiler_with_jobs(&mut command, vec![], vec![], vec![], execute, &pool.pipe, 4);
    assert!(
        started.is_err()
            || started
                .as_ref()
                .is_ok_and(|(_, output, _, _, _, _)| !output.status.success())
    );
    assert_eq!(pool.count()?, 4);
    Ok(())
}

/// Set in the driver of the descriptor-limit test.
const LIMIT_VARIABLE: &str = "INCAN_TEST_HANDOVER_LIMITS";
/// How many free descriptor slots the driver tries, from none upward.
const SLOTS_TRIED: usize = 64;

/// The first slot count at which a start returned rather than failed, after checking that every later one did too.
fn first_start(outcomes: &str) -> usize {
    let first = outcomes.find('O').unwrap_or(outcomes.len());
    assert!(first < outcomes.len(), "no start succeeded: {outcomes}");
    assert!(outcomes[..first].bytes().all(|outcome| outcome == b'E'), "{outcomes}");
    assert!(outcomes[first..].bytes().all(|outcome| outcome == b'O'), "{outcomes}");
    first
}

#[test]
fn a_start_that_fails_in_the_child_aborts_and_returns_every_job() -> io::Result<()> {
    // The driver runs uncontained in its own process, since it lowers its own descriptor limit.
    let (mut driver, _) = this_test("handover_limit_driver")?;
    let output = driver.env(LIMIT_VARIABLE, "1").output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcomes = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))
            .unwrap_or_default()
            .to_owned()
    };
    // `E` is a start that returned an error, from the parent or from the child before exec; `O` one that returned the
    // compiler's output, whatever its exit status, so a failure after exec counts on neither side. Without jobs the
    // start needs P free descriptors in the parent, whose peak during the start can lie above what it holds when it
    // forks. With jobs the parent needs the two reserved numbers more, so every count from P + 2 on has room
    // for the parent's whole start. The child then needs two numbers above what it inherited for its pipe, in
    // `create_job_pipe`, while a job-free child creates none. So the first job start comes later than P + 2: those
    // counts failed in the child. And it comes at most at P + 4. The driver found every job back in the pool after
    // each attempt, in the child failures too.
    let plain = first_start(&outcomes("plain:"));
    let with_jobs = first_start(&outcomes("jobs:"));
    assert!(with_jobs > plain + 2, "no start failed in the child: {text}");
    assert!(with_jobs <= plain + 4, "the child needed more than its pipe: {text}");
    Ok(())
}

/// Inside the driver: fill every free descriptor below the highest open one, then for each count of free slots above
/// it start a contained `true` under that limit without jobs and with up to four, recording `E` for a start that
/// failed and `O` for one that returned, and require the pool to hold every token after each.
#[test]
#[ignore = "started by a_start_that_fails_in_the_child_aborts_and_returns_every_job in its own process"]
fn handover_limit_driver() -> io::Result<()> {
    if std::env::var_os(LIMIT_VARIABLE).is_none() {
        return Ok(());
    }
    let pool = Pool::holding("limits", 4)?;
    let top = (0..4096)
        // SAFETY: F_GETFD only reads the descriptor table entry of each number.
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0)
        .max()
        .unwrap_or(2);
    let mut fillers = Vec::new();
    loop {
        let filler = File::open("/dev/null")?;
        if filler.as_raw_fd() > top {
            break;
        }
        fillers.push(filler);
    }
    let mut original = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one live struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut original) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (read, execute) = startup_grant(Path::new("/usr/bin/true"))?;
    let (mut plain, mut jobs) = (String::new(), String::new());
    for slots in 0..SLOTS_TRIED {
        let limited = libc::rlimit {
            rlim_cur: (top as usize + 1 + slots) as libc::rlim_t,
            rlim_max: original.rlim_max,
        };
        for with_jobs in [false, true] {
            let mut command = Command::new("/usr/bin/true");
            command.env_clear();
            // SAFETY: setrlimit only reads one live struct. A soft limit above the hard one fails with EINVAL, which
            // the test returns as its error.
            if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limited) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let started = if with_jobs {
                contained_compiler_with_jobs(
                    &mut command,
                    read.clone(),
                    vec![],
                    vec![],
                    execute.clone(),
                    &pool.pipe,
                    4,
                )
                .map(|_| ())
            } else {
                contained_compiler(&mut command, read.clone(), vec![], vec![], execute.clone()).map(|_| ())
            };
            // SAFETY: setrlimit reads one live struct, restoring the limits read at the start.
            if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &original) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let outcomes = if with_jobs { &mut jobs } else { &mut plain };
            outcomes.push(if started.is_ok() { 'O' } else { 'E' });
            assert_eq!(pool.count()?, 4, "after {slots} free slots: plain {plain} jobs {jobs}");
        }
    }
    drop(fillers);
    // libtest has printed the test's name without ending its line; the report starts on lines of its own.
    println!();
    println!("plain:{plain}");
    println!("jobs:{jobs}");
    Ok(())
}
