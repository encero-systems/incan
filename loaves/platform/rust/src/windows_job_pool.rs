//! The job pool that compilers of one request share on Windows: a named semaphore, the form `rustc` and Cargo read
//! from `CARGO_MAKEFLAGS` there.
//!
//! The count of the semaphore is the number of extra jobs that are free; every compiler also has one job of its own.
//! The pool lives as long as any process holds a handle to it, so nothing is left on disk. Its name carries 128 random
//! bits and is looked up only within the login session, and Windows gives access to the creating account alone.
//!
//! A compiler that is killed never returns the jobs it holds. A caller that must not lose them hands each compiler a
//! pool of its own, filled with jobs taken from the shared one, and returns those itself when the compiler has ended.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};

/// The most jobs one pool holds, far above what one computer runs at once.
const MOST_JOBS: u32 = 4096;
const NAME_PREFIX: &str = "incan-jobs-";

const SEMAPHORE_MODIFY_STATE: u32 = 0x2;
const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
const ERROR_ALREADY_EXISTS: i32 = 183;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Create the named semaphore that holds the pool's free jobs.
    fn CreateSemaphoreW(attributes: *const c_void, initial: i32, maximum: i32, name: *const u16) -> RawHandle;
    /// Open the named semaphore of a pool that another process created.
    fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> RawHandle;
    /// Give jobs back to the pool.
    fn ReleaseSemaphore(semaphore: RawHandle, count: i32, previous: *mut i32) -> i32;
    /// Take a free job from the pool, waiting at most the given time.
    fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
}

#[link(name = "bcrypt", kind = "raw-dylib")]
unsafe extern "system" {
    /// Fill a buffer with random bytes from the system's generator, for the pool's unguessable name.
    fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, size: u32, flags: u32) -> i32;
}

/// One open handle of a job pool.
#[derive(Debug)]
pub struct JobPool {
    semaphore: OwnedHandle,
    name: String,
}

impl JobPool {
    /// Create a pool with `jobs` free extra jobs and a name no other pool has. More than 4096 are refused.
    pub fn create(jobs: u32) -> io::Result<Self> {
        if jobs > MOST_JOBS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a job pool holds at most {MOST_JOBS} jobs, not {jobs}"),
            ));
        }
        let count = jobs.cast_signed();
        let mut random = [0_u8; 16];
        // SAFETY: the buffer is live and 16 bytes long; the system generator takes no algorithm handle.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                random.as_mut_ptr(),
                16,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "no random name for a job pool: status {status:#x}"
            )));
        }
        let name = format!("{NAME_PREFIX}{:032x}", u128::from_le_bytes(random));
        let wide = wide(&name)?;
        // SAFETY: the name ends in a zero, the default attributes make the handle private to this process, and the
        // maximum is at least 1, as Windows requires.
        let handle = unsafe { CreateSemaphoreW(std::ptr::null(), count, count.max(1), wide.as_ptr()) };
        let created = io::Error::last_os_error();
        if handle.is_null() {
            return Err(created);
        }
        // SAFETY: the call returned this new handle, which nothing else owns.
        let semaphore = unsafe { OwnedHandle::from_raw_handle(handle) };
        if created.raw_os_error() == Some(ERROR_ALREADY_EXISTS) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "another program already uses the name of a new job pool",
            ));
        }
        Ok(Self { semaphore, name })
    }

    /// Open the existing pool `name`. A name that [`JobPool::create`] did not make is refused, and a pool whose last
    /// handle is closed is `NotFound`.
    pub fn open(name: &str) -> io::Result<Self> {
        let made_here = name
            .strip_prefix(NAME_PREFIX)
            .is_some_and(|random| random.len() == 32 && random.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if !made_here {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{name}` does not name a job pool"),
            ));
        }
        let wide = wide(name)?;
        // SAFETY: the name ends in a zero.
        let handle = unsafe { OpenSemaphoreW(SEMAPHORE_MODIFY_STATE | SYNCHRONIZE, 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: the call returned this new handle, which nothing else owns.
            semaphore: unsafe { OwnedHandle::from_raw_handle(handle) },
            name: name.to_owned(),
        })
    }

    /// The name another process opens the pool by.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The `CARGO_MAKEFLAGS` value that hands this pool to a compiler which may run `jobs` jobs in all, its own
    /// included.
    pub fn make_flags(&self, jobs: u32) -> String {
        format!("-j{jobs} --jobserver-auth={}", self.name)
    }

    /// Take the jobs that are free now, at most `most`, without waiting. They return when the result is dropped.
    pub fn take(&self, most: u32) -> io::Result<TakenJobs<'_>> {
        let mut taken = TakenJobs { pool: self, count: 0 };
        while taken.count < most.min(MOST_JOBS) {
            // SAFETY: the handle is open for the borrow of this pool, and a zero wait returns at once.
            match unsafe { WaitForSingleObject(self.semaphore.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => taken.count += 1,
                WAIT_TIMEOUT => break,
                _ => return Err(io::Error::last_os_error()),
            }
        }
        Ok(taken)
    }
}

/// Jobs taken from a pool, returned to it by [`TakenJobs::give_back`] or when dropped.
#[derive(Debug)]
pub struct TakenJobs<'a> {
    pool: &'a JobPool,
    count: u32,
}

impl TakenJobs<'_> {
    /// How many jobs are held.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Return every job, all or none. The pool refuses them when it would then hold more than it was made with; the
    /// jobs are lost to it in that case, and the error says how many.
    pub fn give_back(mut self) -> io::Result<()> {
        self.release()
    }

    /// Keep the jobs out of the pool for good and say how many. For a compiler whose end cannot be observed: fewer
    /// jobs is the safe direction.
    pub fn keep(mut self) -> u32 {
        std::mem::take(&mut self.count)
    }

    /// Return the held jobs once; a second call has none left.
    fn release(&mut self) -> io::Result<()> {
        let count = std::mem::take(&mut self.count);
        if count == 0 {
            return Ok(());
        }
        // SAFETY: the handle is open for the borrow of the pool; the previous count is not asked for.
        let released = unsafe {
            ReleaseSemaphore(
                self.pool.semaphore.as_raw_handle(),
                count.cast_signed(),
                std::ptr::null_mut(),
            )
        };
        if released == 0 {
            let error = io::Error::last_os_error();
            return Err(io::Error::new(
                error.kind(),
                format!("{count} jobs could not be returned to the pool: {error}"),
            ));
        }
        Ok(())
    }
}

impl Drop for TakenJobs<'_> {
    /// Return the jobs of a start that failed or unwound.
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// A name as Windows takes it, ending in a zero.
fn wide(name: &str) -> io::Result<Vec<u16>> {
    if name.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name holds a zero character",
        ));
    }
    Ok(name.encode_utf16().chain([0]).collect())
}

#[cfg(test)]
mod tests {
    use super::{JobPool, TakenJobs};
    use std::io::ErrorKind;
    use std::process::Command;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Two handles share one count, taking never waits, and jobs return by call, by drop, or not at all.
    #[test]
    fn two_handles_share_the_jobs() -> TestResult {
        let pool = JobPool::create(3)?;
        let other = JobPool::open(pool.name())?;
        let held = other.take(2)?;
        assert_eq!(held.count(), 2);
        let rest = pool.take(9)?;
        assert_eq!(rest.count(), 1);
        assert_eq!(pool.take(1)?.count(), 0);
        held.give_back()?;
        drop(rest);
        assert_eq!(pool.take(9)?.keep(), 3);
        assert_eq!(pool.take(9)?.count(), 0);
        Ok(())
    }

    /// Returning more jobs than the pool was made with is refused as a whole, says how many are lost, and leaves the
    /// pool as it was.
    #[test]
    fn too_many_returned_jobs_are_refused() -> TestResult {
        let pool = JobPool::create(2)?;
        let one = pool.take(1)?;
        let refused = TakenJobs { pool: &pool, count: 2 }.give_back();
        let message = refused.err().ok_or("the pool took more than it holds")?.to_string();
        assert!(message.starts_with("2 jobs could not be returned"), "{message}");
        one.give_back()?;
        assert_eq!(pool.take(9)?.count(), 2);
        Ok(())
    }

    /// A pool without extra jobs is valid, every pool has its own name, and a pool ends with its last handle.
    #[test]
    fn a_pool_ends_with_its_last_handle() -> TestResult {
        let pool = JobPool::create(0)?;
        assert_eq!(pool.take(4)?.count(), 0);
        let other = JobPool::create(1)?;
        assert_ne!(pool.name(), other.name());
        let name = pool.name().to_owned();
        drop(pool);
        let gone = JobPool::open(&name).err().ok_or("the pool outlived its handles")?;
        assert_eq!(gone.kind(), ErrorKind::NotFound);
        for refused in ["", "incan-jobs-", "other", "incan-jobs-..\\x"] {
            let error = JobPool::open(refused).err().ok_or("opened a foreign name")?;
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        let many = JobPool::create(5000).err().ok_or("made a huge pool")?;
        assert_eq!(many.kind(), ErrorKind::InvalidInput);
        Ok(())
    }

    /// Started by the test below: hold one job of the pool in the environment until the input ends.
    #[test]
    #[ignore = "started as a child process by a_killed_process_does_not_return_its_jobs"]
    fn a_process_holds_a_job() -> TestResult {
        let pool = JobPool::open(&std::env::var("INCAN_TEST_JOB_POOL")?)?;
        let held = pool.take(1)?;
        assert_eq!(held.count(), 1);
        eprintln!("held");
        std::io::stdin().read_line(&mut String::new())?;
        Ok(())
    }

    /// Another process takes from the pool by its name; killed, it does not return the job, which is why a compiler
    /// gets a pool of its own.
    #[test]
    fn a_killed_process_does_not_return_its_jobs() -> TestResult {
        use std::io::BufRead;
        use std::process::Stdio;

        let pool = JobPool::create(2)?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["a_process_holds_a_job", "--ignored", "--nocapture"])
            .env("INCAN_TEST_JOB_POOL", pool.name())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.take().ok_or("no output")?).read_line(&mut line)?;
        let free = pool.take(9)?.count();
        child.kill()?;
        child.wait()?;
        assert_eq!((line.trim(), free, pool.take(9)?.count()), ("held", 1, 1));
        Ok(())
    }

    /// The pinned compiler, when it is installed, connects to the pool by its flags and returns every job; with the
    /// name of a pool that is gone it reports that it cannot connect.
    #[test]
    fn a_compiler_joins_the_pool() -> TestResult {
        let directory = std::env::temp_dir().join(format!("incan-job-pool-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let result = compile_with_pools(&directory);
        std::fs::remove_dir_all(&directory)?;
        result
    }

    /// Compile one small library with a live pool, then with a pool that is gone.
    fn compile_with_pools(directory: &std::path::Path) -> TestResult {
        let source = directory.join("source.rs");
        let functions: String = (0..64)
            .map(|index| format!("pub mod m{index} {{ pub fn f(x: u64) -> String {{ format!(\"{{x}}\") }} }}\n"))
            .collect();
        std::fs::write(&source, functions)?;
        let pool = JobPool::create(3)?;
        let live = pool.make_flags(4);
        let gone = {
            let closed = JobPool::create(3)?;
            closed.make_flags(4)
        };
        for (flags, connects) in [(live, true), (gone, false)] {
            let compiled = Command::new("rustc")
                .args(["--crate-type=lib", "-Copt-level=2", "-Ccodegen-units=16", "--out-dir"])
                .arg(directory)
                .arg(&source)
                .env("CARGO_MAKEFLAGS", flags)
                .output();
            let compiled = match compiled {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                other => other?,
            };
            let messages = String::from_utf8_lossy(&compiled.stderr);
            assert!(compiled.status.success(), "{messages}");
            assert_eq!(!messages.contains("jobserver"), connects, "{messages}");
        }
        assert_eq!(pool.take(9)?.count(), 3);
        Ok(())
    }
}
