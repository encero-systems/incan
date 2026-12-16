//! Home-wide accounting for idle compiler processes. The pool lock orders admissions and idle records. The
//! worker's activation lock and the caller's slot lock protect both submitted work and clients about to submit.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use incan_worker_host_bindings::{FileLock, dial, try_worker_slot};
use internal_models_bindings::Description;
use internal_models_native::crumb_rows::{ModelField, model_description, required_value};
use internal_models_native::graph_crumb_fields::{decode_graph_field, encode_graph_row, integer, number};

const POOL_LOCK: &str = "pool.lock";
const OWNER_LOCK: &str = "owner.lock";
const ACTIVATION_LOCK: &str = "activation.lock";
const IDLE: &str = "idle";
const ACTIVATION: &str = "activation";
const RETIRE: &str = "retire";
const BASELINE_ROW: &[u8] = b"wrkbas\x00";
const BASELINE_FIELD: &[u8] = b"memory";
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
    baseline: Option<u64>,
    _owner: File,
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

/// A live registration contributes either its idle footprint or the baseline retained during an activation.
enum ResidentCharge {
    Idle(IdleWorker),
    ActiveBaseline(u64),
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
    pub(crate) fn register(selection: Selection, socket: String, footprint: i64) -> io::Result<Self> {
        fs::create_dir_all(&selection.root)?;
        let _pool = lock(&selection.root.join(POOL_LOCK))?;
        let directory = new_registration(&selection.root)?;
        // Eviction opens this inode without creating it, even while the worker is first settling.
        lock_file(&directory.join(ACTIVATION_LOCK))?;
        let mut owner = lock_file(&directory.join(OWNER_LOCK))?;
        if !try_lock(&owner)? {
            return Err(io::Error::other(
                "new compiler worker registration already has an owner",
            ));
        }
        let baseline = retained_footprint(footprint).map(|bytes| bytes.min(selection.bytes));
        if let Some(bytes) = baseline {
            write_baseline(&mut owner, bytes)?;
        }
        Ok(Self {
            root: selection.root,
            directory,
            limit: selection.bytes,
            socket,
            slot: selection.slot,
            report: selection.report,
            baseline,
            _owner: owner,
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
        let activity = lock_file(&self.directory.join(ACTIVATION_LOCK))?;
        if !try_lock(&activity)? || self.withdrawing() {
            return Ok(None);
        }
        Ok(Some(activity))
    }

    /// Transfer the retained charge to this activation while the same registration still owns it.
    pub(crate) fn activate(&self) -> io::Result<()> {
        let _pool = lock(&self.root.join(POOL_LOCK))?;
        match fs::rename(self.directory.join(IDLE), self.directory.join(ACTIVATION)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Make room for a new resident before it accepts work. Startup itself is already covered by working memory.
    pub(crate) fn admit(&self, ready: &str) -> io::Result<()> {
        let Some(bytes) = self.baseline else {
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
        let record = fs::read(self.directory.join(IDLE))?;
        let (rank, _, _, _, _): IdleCharge = serde_json::from_slice(&record)?;
        let Some(bytes) = retained_footprint(bytes) else {
            self.report("compiler worker retired: idle footprint unavailable after cleanup")?;
            return Ok(false);
        };
        self.retain_bytes(bytes, Some(rank))
    }

    /// Keep the active baselines and evictable idle charges in the same home budget.
    fn resident_charges(&self) -> io::Result<(Vec<IdleWorker>, u128)> {
        let mut idle = Vec::new();
        let mut active_baselines = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with("worker-") || entry.path() == self.directory {
                continue;
            }
            match ResidentCharge::read(entry.path())? {
                Some(ResidentCharge::Idle(worker)) => idle.push(worker),
                Some(ResidentCharge::ActiveBaseline(bytes)) => active_baselines += u128::from(bytes),
                None => {}
            }
        }
        idle.sort_unstable_by_key(|worker| worker.rank);
        Ok((idle, active_baselines))
    }

    /// Atomically grant the incoming charge, or identify the exact lifetimes whose exits can make room.
    fn account(&self, incoming: u64, idle_rank: Option<u64>, starting: bool) -> io::Result<Admission> {
        let _pool = lock(&self.root.join(POOL_LOCK))?;
        let (idle, active_baselines) = self.resident_charges()?;
        let mut used: u128 = active_baselines + idle.iter().map(|worker| u128::from(worker.bytes)).sum::<u128>();
        let available = u128::from(self.limit - incoming);
        let rank = idle_rank.unwrap_or_else(|| idle.last().map_or(0, |worker| worker.rank.saturating_add(1)));
        if used <= available {
            // A just-started driver holds this charge until activation transfers it to working memory.
            self.write_charge(rank, incoming)?;
            return Ok(Admission::Granted);
        }
        let mut withdrawing = Vec::new();
        let mut claimed = Vec::new();
        let mut live_holders = active_baselines != 0;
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
        remove_if_present(&self.directory.join(ACTIVATION))
    }
}

impl Drop for Retention {
    /// Withdraw this unique control directory while its lifetime lock still belongs to this process.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

impl ResidentCharge {
    /// Read a live registration's current charge while the pool lock orders its mode changes.
    fn read(directory: PathBuf) -> io::Result<Option<Self>> {
        let Some(mut owner) = open_if_present(&directory.join(OWNER_LOCK))? else {
            discard_registration(&directory)?;
            return Ok(None);
        };
        if try_lock(&owner)? {
            discard_registration(&directory)?;
            return Ok(None);
        }
        let record = match fs::read(directory.join(IDLE)) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if directory.join(ACTIVATION).is_file() {
                    return Ok(Some(Self::ActiveBaseline(read_baseline(&mut owner)?)));
                }
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let (rank, bytes, pid, slot, socket): IdleCharge = serde_json::from_slice(&record)?;
        Ok(Some(Self::Idle(IdleWorker {
            directory,
            rank,
            bytes,
            pid,
            slot,
            socket,
            owner,
        })))
    }
}

impl IdleWorker {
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

/// The process registration owns this baseline throughout both idle and active turns.
fn baseline_description() -> Description {
    model_description(
        BASELINE_ROW,
        "incan.worker-process-baseline/1",
        &[ModelField::new(BASELINE_FIELD, "bytes", "i64")],
    )
}

/// Save the measured startup footprint with the inode already held for this process lifetime.
fn write_baseline(owner: &mut File, bytes: u64) -> io::Result<()> {
    let value = i64::try_from(bytes).map_err(io::Error::other)?;
    let encoded = encode_graph_row(
        BASELINE_ROW,
        &baseline_description(),
        vec![required_value(BASELINE_FIELD, integer(value))],
    )
    .map_err(io::Error::other)?;
    owner.write_all(&encoded)
}

/// Retain only the baseline of a working process in the home budget. Earlier owner locks have no baseline record.
fn read_baseline(owner: &mut File) -> io::Result<u64> {
    let mut encoded = Vec::new();
    owner.take(4096).read_to_end(&mut encoded)?;
    if encoded.is_empty() {
        return Ok(0);
    }
    let field = decode_graph_field(&encoded, &baseline_description(), BASELINE_FIELD).map_err(io::Error::other)?;
    let bytes = number(&field).map_err(io::Error::other)?;
    u64::try_from(bytes).map_err(io::Error::other)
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
    use super::{ACTIVATION, IDLE, OWNER_LOCK, Retention, Selection};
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
    fn worker(root: &Path, name: &str, footprint: i64) -> std::io::Result<Retention> {
        let selection = Selection {
            root: root.join("retention"),
            bytes: 128,
            slot: root.join(format!("{name}.lock")).display().to_string(),
            report: root.join(format!("{name}.events")),
        };
        Retention::register(
            selection,
            root.join(format!("{name}.sock")).display().to_string(),
            footprint,
        )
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
        let first = worker(&scratch.0, "first", 16)?;
        let second = worker(&scratch.0, "second", -1)?;
        let third = worker(&scratch.0, "third", -1)?;
        assert!(first.retain_bytes(64, None)?);
        assert!(second.retain_bytes(64, None)?);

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
        assert!(first.directory.join(OWNER_LOCK).is_file());
        assert!(first.directory.join(ACTIVATION).is_file());
        assert!(!first.directory.join(IDLE).exists());
        let (_, active_baselines) = third.resident_charges()?;
        assert_eq!(active_baselines, 16);
        assert!(first.retain_bytes(64, None)?);
        assert!(first.directory.join(IDLE).is_file());
        assert!(!first.directory.join(ACTIVATION).exists());
        drop(receiving);

        let fourth = worker(&scratch.0, "fourth", -1)?;
        let victim = std::thread::spawn(move || wait_for_retirement(third));
        assert!(fourth.retain_bytes(64, None)?);
        assert!(victim.join().map_err(|_| "third worker panicked")?);
        assert!(!first.withdrawing());
        let (idle, active_baselines) = fourth.resident_charges()?;
        assert_eq!(active_baselines, 0);
        assert_eq!(idle.len(), 1);
        assert_eq!(idle[0].directory, first.directory);
        Ok(())
    }

    #[test]
    /// Startup stays pending until an active caller releases its previous charge. An eviction also leaves that
    /// caller able to return the charge while the victim still holds its own lifetime lock.
    fn startup_waits_for_room_without_holding_the_home_lock() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-budget-admission-{}", std::process::id()));
        fs::create_dir(&root)?;
        let scratch = Scratch(root);
        let busy = worker(&scratch.0, "busy", -1)?;
        let idle = worker(&scratch.0, "idle", -1)?;
        let starting = worker(&scratch.0, "starting", -1)?;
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
