//! The job pool that the compilers of one request share, under one interface on every host.
//!
//! The pool holds the jobs that are free beside the one each compiler has of its own. On Unix it is a named pipe with
//! one byte for each free job, on Windows the named semaphore of `JobPool`; both are forms that `rustc` and Cargo read
//! from `CARGO_MAKEFLAGS`. A process that starts further workers gives them the pool's name.

use std::io;

/// The most free jobs one pool holds: far above what one computer runs at once, and a count that fits in a pipe.
const MOST_JOBS: u32 = 4096;

/// One open handle of a request's job pool. The pool works as long as any process holds a handle to it.
#[derive(Debug)]
pub struct RequestJobs {
    pool: host::Pool,
}

impl RequestJobs {
    /// Create a pool with `free` jobs. More than 4096 are refused.
    ///
    /// On Unix the pool is a new pipe called `jobs` in `folder`, which the caller made for this pool alone, private to
    /// the user, and removes afterwards. Windows leaves nothing on disk and does not use `folder`.
    pub fn create(folder: &str, free: u32) -> io::Result<Self> {
        if free > MOST_JOBS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a job pool holds at most {MOST_JOBS} jobs, not {free}"),
            ));
        }
        Ok(Self {
            pool: host::Pool::create(folder, free)?,
        })
    }

    /// Join the pool that another process created, by its [`RequestJobs::name`], and add no job to it. A name that
    /// leads to anything but a job pool is refused.
    pub fn join(name: &str) -> io::Result<Self> {
        Ok(Self {
            pool: host::Pool::join(name)?,
        })
    }

    /// The name another process joins the pool by: the pipe's path on Unix, the semaphore's name on Windows.
    pub fn name(&self) -> &str {
        self.pool.name()
    }

    /// The `CARGO_MAKEFLAGS` value that hands the pool to a compiler, where `jobs` is the most that may run at once,
    /// the compiler's own included.
    pub fn make_flags(&self, jobs: u32) -> String {
        self.pool.make_flags(jobs)
    }
}

/// The Unix side: a named pipe.
#[cfg(unix)]
mod host {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use crate::open_job_pool;

    /// The pipe's path, and a handle that keeps the pipe's bytes.
    #[derive(Debug)]
    pub(super) struct Pool {
        path: String,
        _pipe: File,
    }

    impl Pool {
        /// Make the pipe and write one byte for each free job.
        pub(super) fn create(folder: &str, free: u32) -> io::Result<Self> {
            let path = Path::new(folder)
                .join("jobs")
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path is not Unicode"))?;
            let made = Command::new("/usr/bin/mkfifo")
                .arg(&path)
                .stderr(Stdio::null())
                .status()?;
            if !made.success() {
                return Err(io::Error::other(format!("cannot create the job pool pipe {path}")));
            }
            // Open for both, so that neither this open nor a later one waits for the other end.
            let mut pipe = OpenOptions::new().read(true).write(true).open(&path)?;
            let jobs = usize::try_from(free).map_err(io::Error::other)?;
            pipe.write_all(&vec![b'+'; jobs])?;
            Ok(Self { path, _pipe: pipe })
        }

        /// Open an existing pipe.
        pub(super) fn join(name: &str) -> io::Result<Self> {
            Ok(Self {
                path: name.to_owned(),
                _pipe: open_job_pool(name)?,
            })
        }

        /// The pipe's path.
        pub(super) fn name(&self) -> &str {
            &self.path
        }

        /// The flags for a named pipe.
        pub(super) fn make_flags(&self, jobs: u32) -> String {
            format!("-j{jobs} --jobserver-auth=fifo:{}", self.path)
        }
    }
}

/// The Windows side: a named semaphore.
#[cfg(windows)]
mod host {
    use std::io;

    use crate::JobPool;

    /// A handle of the semaphore.
    #[derive(Debug)]
    pub(super) struct Pool(JobPool);

    impl Pool {
        /// Create the semaphore. It has no place in the file system.
        pub(super) fn create(_folder: &str, free: u32) -> io::Result<Self> {
            JobPool::create(free).map(Self)
        }

        /// Open an existing semaphore.
        pub(super) fn join(name: &str) -> io::Result<Self> {
            JobPool::open(name).map(Self)
        }

        /// The semaphore's name.
        pub(super) fn name(&self) -> &str {
            self.0.name()
        }

        /// The flags for a named semaphore.
        pub(super) fn make_flags(&self, jobs: u32) -> String {
            self.0.make_flags(jobs)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind};
    use std::path::Path;
    use std::process::Command;

    use super::RequestJobs;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Run `body` with a new folder and remove the folder again.
    fn in_folder(name: &str, body: impl FnOnce(&Path, &str) -> TestResult) -> TestResult {
        let folder = std::env::temp_dir().join(format!("incan-request-jobs-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let result = folder
            .to_str()
            .ok_or_else(|| "not Unicode".into())
            .and_then(|text| body(&folder, text));
        std::fs::remove_dir_all(&folder)?;
        result
    }

    /// Take every free job of the pool called `name` without waiting, and return how many there were. They stay taken.
    #[cfg(unix)]
    fn take_all(name: &str) -> io::Result<u32> {
        let mut pool = crate::open_job_pool(name)?;
        let mut taken = 0;
        loop {
            match io::Read::read(&mut pool, &mut [0]) {
                Ok(count) if count > 0 => taken += 1,
                Ok(_) => return Ok(taken),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(taken),
                Err(error) => return Err(error),
            }
        }
    }

    /// Take every free job of the pool called `name` without waiting, and return how many there were. They stay taken.
    #[cfg(windows)]
    fn take_all(name: &str) -> io::Result<u32> {
        Ok(crate::JobPool::open(name)?.take(u32::MAX)?.keep())
    }

    /// A joined pool is the same pool: it adds no job, shows the same flags, and holds the jobs when the creator's
    /// handle is closed.
    #[test]
    fn a_joined_pool_is_the_same_pool() -> TestResult {
        in_folder("joined", |_, folder| {
            let created = RequestJobs::create(folder, 3)?;
            let name = created.name().to_owned();
            let joined = RequestJobs::join(&name)?;
            assert_eq!(joined.name(), name);
            assert_eq!(joined.make_flags(4), created.make_flags(4));
            assert!(created.make_flags(4).starts_with("-j4 --jobserver-auth="));
            assert!(created.make_flags(4).ends_with(&name));
            drop(created);
            assert_eq!(take_all(&name)?, 3);
            assert_eq!(take_all(&name)?, 0);
            Ok(())
        })
    }

    /// A pool without free jobs is valid; too many jobs, a missing pool and an ordinary file are refused.
    #[test]
    fn what_is_no_pool_is_refused() -> TestResult {
        in_folder("refused", |path, folder| {
            let empty = RequestJobs::create(folder, 0)?;
            assert_eq!(take_all(empty.name())?, 0);
            let many = RequestJobs::create(folder, 4097).err().ok_or("made a huge pool")?;
            assert_eq!(many.kind(), ErrorKind::InvalidInput);
            let file = path.join("file");
            std::fs::write(&file, "+++")?;
            for name in [file, path.join("missing")] {
                assert!(RequestJobs::join(name.to_str().ok_or("not Unicode")?).is_err());
            }
            Ok(())
        })
    }

    /// The largest pool can be made, which needs all its bytes to fit in the pipe at once.
    #[test]
    fn the_largest_pool_can_be_made() -> TestResult {
        in_folder("largest", |_, folder| {
            let pool = RequestJobs::create(folder, super::MOST_JOBS)?;
            assert_eq!(take_all(pool.name())?, super::MOST_JOBS);
            Ok(())
        })
    }

    /// The compiler on the search path, when there is one, joins the pool by its flags and leaves every job in it.
    #[test]
    fn a_compiler_joins_the_pool_by_its_flags() -> TestResult {
        in_folder("compiler", |path, folder| {
            let source = path.join("source.rs");
            std::fs::write(
                &source,
                "pub mod a { pub fn f(x: u64) -> String { format!(\"{x}\") } }\n",
            )?;
            let pool = RequestJobs::create(folder, 3)?;
            let compiled = Command::new("rustc")
                .args(["--crate-type=lib", "-Copt-level=2", "--out-dir", folder])
                .arg(&source)
                .env("CARGO_MAKEFLAGS", pool.make_flags(4))
                .output();
            let compiled = match compiled {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                other => other?,
            };
            let messages = String::from_utf8_lossy(&compiled.stderr);
            assert!(compiled.status.success(), "{messages}");
            assert!(!messages.contains("jobserver"), "{messages}");
            assert_eq!(take_all(pool.name())?, 3);
            Ok(())
        })
    }
}
