//! Home-wide accounting for idle compiler processes. The pool lock orders admissions and idle records. The
//! worker's activation lock and the caller's slot lock protect both submitted work and clients about to submit.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use incan_worker_host_bindings::{FileLock, dial, try_worker_slot};

#[path = "retention_charge.rs"]
mod charge;

use charge::{IdleCharge, Ledger, PoolRevision};

const POOL_LOCK: &str = "pool.lock";
const OWNER_LOCK: &str = "owner.lock";
const ACTIVATION_LOCK: &str = "activation.lock";
const RETIRE: &str = "retire";
// The pool lock has no owner record and its critical sections do not run compiler work.
const POOL_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const REGISTRATION_COLLECTION_INTERVAL: Duration = Duration::from_secs(60);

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
    registration: String,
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
    Busy(PoolRevision),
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
        collect_registrations(&selection.root)?;
        let (registration, directory) = new_registration(&selection.root)?;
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
            registration,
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
        if self.charged_rank.get().is_some() {
            let _pool = lock(&self.root.join(POOL_LOCK))?;
            self.return_charge()?;
            self.charged_rank.set(None);
        }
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
            let admission = self.account(bytes, None, true)?;
            if matches!(admission, Admission::Granted) {
                break;
            }
            if waiting.is_none() {
                waiting = Some(Instant::now());
                if let Some(path) = ready {
                    fs::write(path.with_extension("waiting"), [])?;
                }
            }
            match admission {
                Admission::Granted => break,
                Admission::Busy(revision) => revision.wait_for_change(&self.root),
                Admission::Withdrawing(victims) => wait_for_withdrawals(&victims)?,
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
                    Admission::Busy(_) => break,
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

    /// Atomically grant the incoming charge, or identify the exact lifetimes whose exits can make room.
    fn account(&self, incoming: u64, idle_rank: Option<u64>, starting: bool) -> io::Result<Admission> {
        let _pool = lock(&self.root.join(POOL_LOCK))?;
        let (mut ledger, revision) = Ledger::read(&self.root)?;
        let mut used: u128 = ledger
            .charges
            .iter()
            .filter(|charge| charge.worker != self.registration)
            .map(|charge| u128::from(charge.bytes))
            .sum();
        let available = u128::from(self.limit - incoming);
        if used <= available {
            self.write_charge(&mut ledger, idle_rank, incoming)?;
            return Ok(Admission::Granted);
        }

        // ---- Oldest eligible owners ----
        let mut withdrawing = Vec::new();
        let mut claimed = Vec::new();
        let mut departed = BTreeSet::new();
        let mut live_holders = false;
        for charge in &ledger.charges {
            if used <= available {
                break;
            }
            if charge.worker == self.registration {
                continue;
            }
            let directory = self.root.join(charge.worker.as_ref());
            let Some(worker) = IdleWorker::open(directory, charge)? else {
                used -= u128::from(charge.bytes);
                departed.insert(charge.worker.to_string());
                continue;
            };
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
        if !departed.is_empty() {
            ledger
                .charges
                .retain(|charge| !departed.contains(charge.worker.as_ref()));
        }

        // ---- Admission or withdrawal ----
        if used > available {
            if !live_holders {
                return Err(io::Error::other(
                    "compiler worker budget is exhausted with no live charge holder",
                ));
            }
            if !starting {
                if !departed.is_empty() {
                    ledger.publish(&self.root)?;
                }
                return Ok(Admission::Busy(revision));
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
        if withdrawing.is_empty() && used <= available {
            self.write_charge(&mut ledger, idle_rank, incoming)?;
            return Ok(Admission::Granted);
        }
        if !departed.is_empty() {
            ledger.publish(&self.root)?;
        }
        if withdrawing.is_empty() {
            return Ok(Admission::Busy(revision));
        }
        Ok(Admission::Withdrawing(withdrawing))
    }

    /// Replace this worker's one idle or readiness charge under the generation lock.
    fn write_charge(&self, ledger: &mut Ledger, rank: Option<u64>, bytes: u64) -> io::Result<()> {
        if let Some(rank) = rank {
            let at = ledger.charges.partition_point(|charge| charge.rank < rank);
            if ledger.charges.get(at).is_some_and(|charge| {
                charge.rank == rank && charge.worker == self.registration && charge.bytes == bytes
            }) {
                return Ok(());
            }
        }
        let rank = ledger.charge(
            IdleCharge {
                worker: self.registration.clone().into(),
                rank: 0,
                bytes,
                pid: std::process::id(),
                slot: self.slot.clone().into(),
                socket: self.socket.clone().into(),
            },
            rank,
        )?;
        ledger.publish(&self.root)?;
        self.charged_rank.set(Some(rank));
        Ok(())
    }

    /// Withdraw this charge while the pool lock and the lifetime's owner are both held.
    fn return_charge(&self) -> io::Result<()> {
        let (mut ledger, _) = Ledger::read(&self.root)?;
        if ledger.remove(&self.registration) {
            ledger.publish(&self.root)?;
        }
        Ok(())
    }
}

impl Drop for Retention {
    /// Withdraw this exact charge and unique control directory while the owner lock still belongs to this process.
    ///
    /// Both go under the home's lock, under which others read the registrations: Windows refuses to open what is just
    /// being removed. Without that lock, after its time limit, only the directory goes.
    fn drop(&mut self) {
        let pool = lock(&self.root.join(POOL_LOCK));
        if pool.is_ok() && self.charged_rank.get().is_some() {
            let _ = self.return_charge();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

impl IdleWorker {
    /// Open a reached owner's lock only under capacity pressure, then hold it across withdrawal.
    fn open(directory: PathBuf, charge: &IdleCharge<'_>) -> io::Result<Option<Self>> {
        let Some(owner) = open_if_present(&directory.join(OWNER_LOCK))? else {
            discard_registration(&directory)?;
            return Ok(None);
        };
        if try_lock(&owner)? {
            discard_registration(&directory)?;
            return Ok(None);
        }
        Ok(Some(Self {
            directory,
            bytes: charge.bytes,
            pid: charge.pid,
            slot: charge.slot.to_string(),
            socket: charge.socket.to_string(),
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

/// Retire abandoned registrations periodically at launch, including workers that never acquired an idle charge.
fn collect_registrations(root: &Path) -> io::Result<()> {
    let stamp = root.join("collected");
    let recent = fs::metadata(&stamp)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age < REGISTRATION_COLLECTION_INTERVAL);
    if recent {
        return Ok(());
    }
    let (mut ledger, _) = Ledger::read(root)?;
    let mut departed = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(worker) = name.to_str().filter(|name| name.starts_with("worker-")) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let directory = entry.path();
        if let Some(owner) = open_if_present(&directory.join(OWNER_LOCK))?
            && !try_lock(&owner)?
        {
            continue;
        }
        discard_registration(&directory)?;
        departed.insert(worker.to_owned());
    }
    let before = ledger.charges.len();
    ledger
        .charges
        .retain(|charge| !departed.contains(charge.worker.as_ref()));
    if ledger.charges.len() != before {
        ledger.publish(root)?;
    }
    fs::write(stamp, [])
}

/// A worker's PID is diagnostic only. A recycled PID gets its own directory even after a crash.
fn new_registration(root: &Path) -> io::Result<(String, PathBuf)> {
    for attempt in 0..u32::MAX {
        let name = format!("worker-{}-{attempt}", std::process::id());
        let directory = root.join(&name);
        match fs::create_dir(&directory) {
            Ok(()) => return Ok((name, directory)),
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
    use super::{Ledger, Retention, Selection};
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
        fs::create_dir_all(first.root.join("worker-unindexed").join(super::OWNER_LOCK))?;
        assert!(first.retain_bytes(64, None)?);
        assert!(second.retain_bytes(64, None)?);
        let rank = first.charged_rank.get().ok_or("the retained worker had no rank")?;
        let (mut ledger, _) = Ledger::read(&first.root)?;
        assert!(ledger.remove(&first.registration));
        ledger.publish(&first.root)?;
        assert!(first.refresh(64)?);
        let (ledger, _) = Ledger::read(&first.root)?;
        assert_eq!(ledger.charges.len(), 2);
        assert_eq!(ledger.charges[0].rank, rank);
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
        let (ledger, _) = Ledger::read(&fourth.root)?;
        assert_eq!(ledger.charges.len(), 2);
        assert_eq!(ledger.charges[0].worker, first.registration);
        assert_eq!(ledger.charges[1].worker, fourth.registration);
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

    /// Leaving a registration waits for the home's lock, so nobody who reads the registrations under that lock meets a
    /// folder that is being removed.
    #[test]
    fn a_registration_is_removed_under_the_home_lock() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-retention-leaving-{}", std::process::id()));
        fs::create_dir(&root)?;
        let scratch = Scratch(root);
        let leaving = worker(&scratch.0, "leaving")?;
        let directory = leaving.directory.clone();
        let home = super::lock(&leaving.root.join(super::POOL_LOCK))?;
        let left = std::thread::spawn(move || drop(leaving));
        std::thread::sleep(Duration::from_millis(100));
        let kept = directory.join(super::OWNER_LOCK).exists();
        drop(home);
        left.join().map_err(|_| "leaving panicked")?;
        assert!(kept, "the registration went while another held the home's lock");
        assert!(!directory.exists());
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
            // The mark is visible a moment before its writer has reported it and released the lock.
            let mut lock_free = super::try_lock(&home_lock)?;
            let released = Instant::now() + Duration::from_millis(100);
            while !lock_free && Instant::now() < released {
                std::thread::sleep(Duration::from_millis(1));
                lock_free = super::try_lock(&home_lock)?;
            }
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
