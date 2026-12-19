//! Home-wide accounting for idle compiler processes. The pool lock orders admissions and idle records. The
//! worker's activation lock and the caller's slot lock protect both submitted work and clients about to submit.

use std::cell::Cell;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use incan_worker_host_bindings::{FileLock, dial, try_worker_slot};

const POOL_LOCK: &str = "pool.lock";
const OWNER_LOCK: &str = "owner.lock";
const ACTIVATION_LOCK: &str = "activation.lock";
const IDLE: &str = "idle";
const RETIRE: &str = "retire";
// The pool lock has no owner record and its critical sections do not run compiler work.
const POOL_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// The launcher's selection of the physical home, admission budget, and this endpoint's caller lock.
pub(crate) struct Selection {
    pub(crate) root: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) slot: String,
    pub(crate) report: PathBuf,
}

/// A registration belongs to one worker lifetime. A process killed before cleanup drops its owner lock in the kernel.
pub(crate) struct Retention {
    root: PathBuf,
    directory: PathBuf,
    limit: u64,
    socket: String,
    slot: String,
    report: PathBuf,
    _owner: File,
    charged_rank: Cell<Option<u64>>,
}

/// A retained charge and its recency, assigned under the home lock. The pathname belongs to one worker lifetime.
struct IdleWorker {
    directory: PathBuf,
    rank: u64,
    bytes: u64,
    pid: u32,
    slot: String,
    socket: String,
    owner: File,
}

/// A decision made while holding the home lock. Waiting for process exit always happens after releasing it.
enum Admission {
    Granted,
    /// At least one live charge is protected by a caller or an activation.
    Busy,
    Withdrawing(Vec<Withdrawal>),
}

/// Keep the victim's caller slot and activation guard until it has withdrawn its socket and exited.
struct Withdrawal {
    worker: IdleWorker,
    _claim: Option<(FileLock, File)>,
}

impl Retention {
    /// Register this lifetime before readiness. Only the worker removes its live registration.
    pub(crate) fn register(selection: Selection, socket: String) -> io::Result<Self> {
        fs::create_dir_all(&selection.root)?;
        let _pool = lock(&selection.root.join(POOL_LOCK))?;
        let directory = new_registration(&selection.root)?;
        // Eviction opens this inode without creating it, even while the worker is first settling.
        lock_file(&directory.join(ACTIVATION_LOCK))?;
        let owner = lock_file(&directory.join(OWNER_LOCK))?;
        if !try_lock(&owner)? {
            return Err(io::Error::other(
                "new compiler worker registration already has an owner",
            ));
        }
        Ok(Self {
            root: selection.root,
            directory,
            limit: selection.bytes,
            socket,
            slot: selection.slot,
            report: selection.report,
            _owner: owner,
            charged_rank: Cell::new(None),
        })
    }

    /// Whether a budget admission has selected this idle worker for withdrawal.
    pub(crate) fn withdrawing(&self) -> bool {
        self.directory.join(RETIRE).exists()
    }

    /// Append a reason to the caller's slot receipts before acknowledging its activation.
    pub(crate) fn report(&self, reason: &str) -> io::Result<()> {
        let mut file = OpenOptions::new().append(true).create(true).open(&self.report)?;
        writeln!(file, "{reason}")
    }

    /// Exclude retirement as soon as the worker accepts a caller, independently of the caller's lifetime.
    pub(crate) fn protect_activation(&self) -> io::Result<Option<File>> {
        let path = self.directory.join(ACTIVATION_LOCK);
        let lock_error = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("compiler worker activation lock {}: {error}", path.display()),
            )
        };
        let activity = lock_file(&path).map_err(lock_error)?;
        if !try_lock(&activity).map_err(lock_error)? || self.withdrawing() {
            return Ok(None);
        }
        Ok(Some(activity))
    }

    /// The request is accepted. Its memory is now working memory, so return its previous idle charge.
    pub(crate) fn activate(&self) -> io::Result<()> {
        let _pool = lock(&self.root.join(POOL_LOCK))?;
        remove_if_present(&self.directory.join(IDLE))?;
        self.charged_rank.set(None);
        Ok(())
    }

    /// Make room for a new resident before it accepts work. Startup itself is already covered by working memory.
    pub(crate) fn admit(&self, bytes: i64, ready: &str) -> io::Result<()> {
        let Some(bytes) = retained_footprint(bytes) else {
            return Ok(());
        };
        self.admit_bytes(bytes, Some(Path::new(ready)))
    }

    /// Resolve contention before readiness. Each admit holds just one charge until its activation opens.
    fn admit_bytes(&self, bytes: u64, ready: Option<&Path>) -> io::Result<()> {
        let bytes = bytes.min(self.limit);
        let mut waiting = None;
        loop {
            let victims = match self.account(bytes, None, true)? {
                Admission::Granted => break,
                Admission::Busy => None,
                Admission::Withdrawing(victims) => Some(victims),
            };
            if waiting.is_none() {
                waiting = Some(Instant::now());
                if let Some(path) = ready {
                    fs::write(path.with_extension("waiting"), [])?;
                }
            }
            match victims {
                // Recheck the charges, so an activation can release one even while its worker stays alive.
                None => std::thread::sleep(Duration::from_millis(2)),
                Some(victims) => wait_for_withdrawals(&victims)?,
            }
        }
        if let Some(started) = waiting {
            self.report(&format!(
                "compiler worker waited: budget has no unclaimed idle driver ({} ns)",
                started.elapsed().as_nanos()
            ))?;
        }
        Ok(())
    }

    /// Retain the completed worker at its sampled footprint, evicting the oldest available idle workers for space.
    /// If this worker alone will not fit, or other callers already hold the space, return it to the process budget.
    pub(crate) fn retain(&self, bytes: i64) -> io::Result<bool> {
        let Some(bytes) = retained_footprint(bytes) else {
            self.report("compiler worker retired: idle footprint unavailable")?;
            return Ok(false);
        };
        self.retain_bytes(bytes, None)
    }

    /// Admit a measured idle footprint. Only a granted worker adds its charge to the home.
    fn retain_bytes(&self, bytes: u64, idle_rank: Option<u64>) -> io::Result<bool> {
        if bytes <= self.limit {
            loop {
                match self.account(bytes, idle_rank, false)? {
                    Admission::Granted => return Ok(true),
                    Admission::Busy => break,
                    Admission::Withdrawing(victims) => wait_for_withdrawals(&victims)?,
                }
            }
        }
        self.report(&retirement_reason(std::process::id(), bytes, self.limit))?;
        Ok(false)
    }

    /// Return bytes released on an idle turn without making the worker more recently used.
    pub(crate) fn refresh(&self, bytes: i64) -> io::Result<bool> {
        let Some(_activity) = self.protect_activation()? else {
            return Ok(false);
        };
        let rank = self
            .charged_rank
            .get()
            .ok_or_else(|| io::Error::other("cannot refresh an uncharged compiler worker"))?;
        let Some(bytes) = retained_footprint(bytes) else {
            self.report("compiler worker retired: idle footprint unavailable after cleanup")?;
            return Ok(false);
        };
        self.retain_bytes(bytes, Some(rank))
    }

    /// Snapshot charged workers from this home, oldest first; reclaim dead registrations under the same lock.
    fn idle_workers(&self) -> io::Result<Vec<IdleWorker>> {
        let mut idle = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with("worker-") || entry.path() == self.directory {
                continue;
            }
            if let Some(worker) = IdleWorker::read(entry.path())? {
                idle.push(worker);
            }
        }
        idle.sort_unstable_by_key(|worker| worker.rank);
        Ok(idle)
    }

    /// Atomically grant the incoming charge, or identify the exact lifetimes whose exits can make room.
    fn account(&self, incoming: u64, idle_rank: Option<u64>, starting: bool) -> io::Result<Admission> {
        let _pool = lock(&self.root.join(POOL_LOCK))?;
        let idle = self.idle_workers()?;
        let mut used: u128 = idle.iter().map(|worker| u128::from(worker.bytes)).sum();
        let available = u128::from(self.limit - incoming);
        let rank = idle_rank.unwrap_or_else(|| idle.last().map_or(0, |worker| worker.rank.saturating_add(1)));
        if used <= available {
            // A just-started driver holds this charge until activation transfers it to working memory.
            self.write_charge(rank, incoming)?;
            return Ok(Admission::Granted);
        }
        let mut withdrawing = Vec::new();
        let mut claimed = Vec::new();
        let mut live_holders = false;
        for worker in idle {
            if used <= available {
                break;
            }
            if try_lock(&worker.owner)? {
                used -= u128::from(worker.bytes);
                discard_registration(&worker.directory)?;
                continue;
            }
            if worker.directory.join(RETIRE).exists() {
                used -= u128::from(worker.bytes);
                withdrawing.push(Withdrawal { worker, _claim: None });
                continue;
            }
            let Some(slot) = try_worker_slot(worker.slot.clone()).map_err(io::Error::other)? else {
                live_holders = true;
                continue;
            };
            if let Some(activity) = open_if_present(&worker.directory.join(ACTIVATION_LOCK))?
                && try_lock(&activity)?
            {
                used -= u128::from(worker.bytes);
                claimed.push((worker, slot, activity));
            } else {
                live_holders = true;
            }
        }
        if used > available {
            if !live_holders {
                return Err(io::Error::other(
                    "compiler worker budget is exhausted with no live charge holder",
                ));
            }
            if !starting {
                return Ok(Admission::Busy);
            }
        }
        for (worker, slot, activity) in claimed {
            if worker.mark_withdrawn()? {
                self.report(&retirement_reason(worker.pid, worker.bytes, self.limit))?;
            }
            withdrawing.push(Withdrawal {
                worker,
                _claim: Some((slot, activity)),
            });
        }
        if withdrawing.is_empty() {
            if used > available {
                return Ok(Admission::Busy);
            }
            self.write_charge(rank, incoming)?;
            return Ok(Admission::Granted);
        }
        Ok(Admission::Withdrawing(withdrawing))
    }

    /// Install or replace this worker's one idle or readiness charge under the home lock.
    fn write_charge(&self, rank: u64, bytes: u64) -> io::Result<()> {
        let record = (rank, bytes, std::process::id(), &self.slot, &self.socket);
        fs::write(self.directory.join(IDLE), serde_json::to_vec(&record)?)?;
        self.charged_rank.set(Some(rank));
        Ok(())
    }
}

impl Drop for Retention {
    /// Withdraw this unique control directory while its lifetime lock still belongs to this process.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

impl IdleWorker {
    /// Read a live worker's idle charge, if it has one. Exit during this read simply returned the charge.
    fn read(directory: PathBuf) -> io::Result<Option<Self>> {
        let Some(owner) = open_if_present(&directory.join(OWNER_LOCK))? else {
            discard_registration(&directory)?;
            return Ok(None);
        };
        if try_lock(&owner)? {
            discard_registration(&directory)?;
            return Ok(None);
        }
        let record = match fs::read(directory.join(IDLE)) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let (rank, bytes, pid, slot, socket): IdleCharge = serde_json::from_slice(&record)?;
        Ok(Some(Self {
            directory,
            rank,
            bytes,
            pid,
            slot,
            socket,
            owner,
        }))
    }

    /// Publish the retirement while the caller slot and activation guard still prove this worker is idle.
    fn mark_withdrawn(&self) -> io::Result<bool> {
        match fs::write(self.directory.join(RETIRE), []) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Join the exact process lifetime outside the pool lock before making its physical bytes available again.
    fn wait_for_exit(&self) -> io::Result<()> {
        while !try_lock(&self.owner)? {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.owner.unlock()
    }
}

/// Wake pending retirees and wait for their charges to be returned while other workers can lock the pool.
fn wait_for_withdrawals(victims: &[Withdrawal]) -> io::Result<()> {
    for victim in victims {
        let _ = dial(&victim.worker.socket);
    }
    for victim in victims {
        victim.worker.wait_for_exit()?;
    }
    Ok(())
}

/// Rank, charged bytes, diagnostic PID, caller slot path, and the worker's wake socket.
type IdleCharge = (u64, u64, u32, String, String);

/// Linux's resident reading excludes swapped pages. Charge both so swapping a driver cannot make space on paper.
#[cfg(target_os = "linux")]
fn retained_footprint(resident: i64) -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let swap = status.lines().find_map(|line| line.strip_prefix("VmSwap:"))?;
    let kib = swap.split_whitespace().next()?.parse::<u64>().ok()?;
    u64::try_from(resident).ok()?.checked_add(kib.checked_mul(1024)?)
}

/// Darwin's physical footprint already includes the process's compressed pages.
#[cfg(not(target_os = "linux"))]
fn retained_footprint(footprint: i64) -> Option<u64> {
    u64::try_from(footprint).ok()
}

/// A worker's PID is diagnostic only. A recycled PID gets its own directory even after a crash.
fn new_registration(root: &Path) -> io::Result<PathBuf> {
    for attempt in 0..u32::MAX {
        let directory = root.join(format!("worker-{}-{attempt}", std::process::id()));
        match fs::create_dir(&directory) {
            Ok(()) => return Ok(directory),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("no compiler worker registration directory available"))
}

/// Open the stable inode of a lock owned through its descriptor.
fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// Hold a lock until the guard leaves its scope. The kernel cannot identify a stalled holder of this pool lock.
fn lock(path: &Path) -> io::Result<File> {
    let file = lock_file(path)?;
    let started = Instant::now();
    while !try_lock(&file)? {
        if started.elapsed() >= POOL_LOCK_TIMEOUT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("compiler worker lock {} timed out", path.display()),
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(file)
}

/// Separate normal contention from a failed kernel lock operation.
fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Open an existing lock without recreating a registration that exited.
fn open_if_present(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Remove a completed charge; a worker that was never idle has no record.
fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Reclaim a registration after its process exited, including concurrent cleanup by that worker.
fn discard_registration(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// The reason and measured bytes appear on the engine report of the admission that needed them.
fn retirement_reason(pid: u32, bytes: u64, limit: u64) -> String {
    format!("compiler worker {pid} retired: idle memory budget ({bytes} bytes, home limit {limit} bytes)")
}

#[cfg(test)]
mod tests {
    use super::{Retention, Selection};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// A private home for the control files, removed after every simulated lifetime has ended.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        /// Reclaim only the test's own registrations and slot locks.
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Each worker owns a unique registration and uses the same home budget.
    fn worker(root: &Path, name: &str) -> std::io::Result<Retention> {
        let selection = Selection {
            root: root.join("retention"),
            bytes: 128,
            slot: root.join(format!("{name}.lock")).display().to_string(),
            report: root.join(format!("{name}.events")),
        };
        Retention::register(selection, root.join(format!("{name}.sock")).display().to_string())
    }

    /// Model the idle listener releasing its lifetime lock only after receiving the retirement decision.
    fn wait_for_retirement(worker: Retention) -> bool {
        let end = Instant::now() + Duration::from_secs(3);
        while !worker.withdrawing() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        worker.withdrawing()
    }

    #[test]
    /// Pressure skips a worker receiving an activation, then reusing it updates its eviction order.
    fn retains_the_most_recent_unclaimed_workers() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-retention-{}", std::process::id()));
        fs::create_dir(&root)?;
        let scratch = Scratch(root);
        let first = worker(&scratch.0, "first")?;
        let second = worker(&scratch.0, "second")?;
        let third = worker(&scratch.0, "third")?;
        assert!(first.retain_bytes(64, None)?);
        assert!(second.retain_bytes(64, None)?);
        let idle_charge = first.directory.join(super::IDLE);
        let rank = first.charged_rank.get().ok_or("the retained worker had no rank")?;
        fs::remove_file(&idle_charge)?;
        assert!(first.refresh(64)?);
        assert!(idle_charge.is_file());
        assert_eq!(first.charged_rank.get(), Some(rank));

        let receiving = first.protect_activation()?.ok_or("could not claim the first worker")?;
        let busy = second
            .protect_activation()?
            .ok_or("could not claim the second worker")?;
        assert!(!third.retain_bytes(64, None)?);
        assert!(!first.withdrawing() && !second.withdrawing());
        drop(busy);
        let victim = std::thread::spawn(move || wait_for_retirement(second));
        assert!(third.retain_bytes(64, None)?);
        assert!(victim.join().map_err(|_| "second worker panicked")?);
        assert!(!first.withdrawing());
        first.activate()?;
        assert!(first.retain_bytes(64, None)?);
        drop(receiving);

        let fourth = worker(&scratch.0, "fourth")?;
        let victim = std::thread::spawn(move || wait_for_retirement(third));
        assert!(fourth.retain_bytes(64, None)?);
        assert!(victim.join().map_err(|_| "third worker panicked")?);
        assert!(!first.withdrawing());
        let idle = fourth.idle_workers()?;
        assert_eq!(idle.len(), 1);
        assert_eq!(idle[0].directory, first.directory);
        let lock = first.directory.join(super::ACTIVATION_LOCK);
        fs::remove_file(&lock)?;
        fs::create_dir(&lock)?;
        let error = first
            .protect_activation()
            .err()
            .ok_or("a directory was accepted as an activation lock")?;
        assert!(
            error
                .to_string()
                .contains(&format!("compiler worker activation lock {}", lock.display()))
        );
        Ok(())
    }

    #[test]
    /// Startup stays pending until an active caller releases its previous charge. An eviction also leaves that
    /// caller able to return the charge while the victim still holds its own lifetime lock.
    fn startup_waits_for_room_without_holding_the_home_lock() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-budget-admission-{}", std::process::id()));
        fs::create_dir(&root)?;
        let scratch = Scratch(root);
        let busy = worker(&scratch.0, "busy")?;
        let idle = worker(&scratch.0, "idle")?;
        let starting = worker(&scratch.0, "starting")?;
        assert!(busy.retain_bytes(64, None)?);
        assert!(idle.retain_bytes(64, None)?);
        let held = busy.protect_activation()?.ok_or("busy worker was not protected")?;
        std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
            let (send, received) = std::sync::mpsc::channel();
            let admission = scope.spawn(move || send.send(starting.admit_bytes(128, None)));
            let deadline = Instant::now() + Duration::from_secs(3);
            while !idle.withdrawing() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            let withdrew = idle.withdrawing();
            let home_lock = super::lock_file(&busy.root.join(super::POOL_LOCK))?;
            let lock_free = super::try_lock(&home_lock)?;
            drop(home_lock);
            drop(idle);
            // The one remaining charge is protected by a caller. Readiness must not be announced yet.
            let blocked = received.recv_timeout(Duration::from_millis(30));
            busy.activate()?;
            drop(held);
            assert!(withdrew);
            assert!(lock_free, "withdrawal held the home's lock");
            assert!(blocked.is_err(), "startup ignored the protected charge");
            received.recv_timeout(Duration::from_secs(3))??;
            admission.join().map_err(|_| "admission panicked")??;
            Ok(())
        })
    }
}
