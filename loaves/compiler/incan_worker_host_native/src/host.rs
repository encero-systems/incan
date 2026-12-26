//! The compiler worker host: it listens on the worker's private socket, admits one request at a time, hands it to the
//! compiler entry, answers it with the entry's outcome and applies the worker's lifecycle.
//!
//! A retiring worker withdraws its socket before it sends its last reply, so no later request dials it; it then answers
//! every request that connected before the withdrawal, each reply marked retired, unless the process is unsafe or its
//! caller required teardown after one activation. Between requests the worker waits on its socket without polling and
//! decides for itself: it retires once it has been idle for its idle period, or once nothing can reach it any more.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use incan_worker_host_bindings::{
    Clock, Connection, Emitter, Listener, Operation, Owner, SocketFile, bound_reads, bound_writes, close_connection,
    connection_descriptor, dial, emit_worker_operation, finish_connection, listen, open_emitter, peer_owner,
    poll_listener, reachable, receive_frame, send_frame, socket_file, socket_owner, trace_begin, wait_for_caller,
    withdraw,
};

use crate::endpoint::CallerWatch;
use crate::lifecycle::{
    ActivationOutcome, Bounds, FOOTPRINT_CEILING, FOOTPRINT_MARGIN, IDLE_SECONDS, Lifecycle, RELEASE_IDLE_MILLIS,
    Retirement, lifecycle,
};
use crate::protocol::{
    Admission, CompileRequest, MISMATCH, Reply, WorkerCommand, admit, read_ready_acknowledgment, ready_frame,
    reply_frame,
};
use crate::record_protocol::{RecordAdmission, RecordMessage, accept_record_reply, admit_record, record_frame};
use crate::retention::{Retention, Selection};

/// An incoming activation has no authenticated caller lifetime. Bound its request and reply I/O.
const READ_SECONDS: u64 = 5;
const WRITE_SECONDS: u64 = 10;
/// Lower-only bounds for tests and constrained machines, both read once when the worker starts: each shortens its bound
/// and never lengthens it. The footprint ceiling, in bytes.
pub const FOOTPRINT_SETTING: &str = "INCAN_WORKER_FOOTPRINT_BOUND";
/// The release window, in milliseconds.
const RELEASE_SETTING: &str = "INCAN_WORKER_RELEASE_BOUND_MILLIS";
/// How often a waiting worker checks that its socket still reaches it.
const REACHABILITY_MILLIS: u128 = 1000;

/// What a worker host starts with.
#[derive(Clone, Debug)]
pub struct HostSettings {
    pub socket: String,
    pub generation: String,
    /// The socket of the process that started the worker, told when it listens; empty tells nobody.
    pub ready: String,
    /// The private directory of the home the worker serves; once it is gone, the worker retires.
    pub home: String,
    pub bounds: Bounds,
    /// The only user served; `None` serves the user that owns the socket, which is the worker's own.
    pub owner: Option<Owner>,
    /// The descriptor directory authorizing record reads; socket lifecycle continues to use home.
    pub snapshot_authority: String,
}

/// Where a worker is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Serving,
    /// The socket is withdrawn; requests that connected before are answered, each reply marked retired.
    Draining,
    Ended,
}

/// One admitted compile command or record request, never both protocols for one activation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerActivation {
    Compile(CompileRequest),
    Record(RecordMessage),
    /// The ordinary idle period has passed while retained work keeps the worker: drop what it keeps for the next
    /// request and keep the process. Handed out once per idle period; nothing is answered.
    Idle,
}

/// Data the host accepts for one invocation and the executable consumes with that invocation.
#[derive(Default)]
pub struct ActivationContext {
    /// The request's issuing Oven, which may reopen staged peer data for this compiler.
    pub oven: String,
    /// The request's absolute temporary directory.
    pub temporary: String,
    /// The request's compiler-side settings.
    pub environment: BTreeMap<String, String>,
    /// The record request's absolute snapshot authority.
    pub authority: String,
}

impl ActivationContext {
    /// Read the context before admitting the existing typed compile or record message.
    fn decode(frame: &[u8]) -> Result<(Self, &[u8]), String> {
        let Some(end) = frame.iter().position(|byte| *byte == b'\n') else {
            return Err("compiler activation context is missing".to_owned());
        };
        let (schema, oven, temporary, authority, environment): (
            String,
            String,
            String,
            String,
            BTreeMap<String, String>,
        ) = serde_json::from_slice(&frame[..end]).map_err(|error| format!("compiler activation context: {error}"))?;
        if schema != "incan.compiler-activation/1" {
            return Err("compiler activation context version mismatch".to_owned());
        }
        if ![&oven, &temporary, &authority]
            .into_iter()
            .all(|path| path.is_empty() || Path::new(path.as_str()).is_absolute())
        {
            return Err("compiler activation context paths must be absolute".to_owned());
        }
        Ok((
            Self {
                oven,
                temporary,
                authority,
                environment,
            },
            &frame[end + 1..],
        ))
    }
}

/// What waiting for a caller ended with.
enum Waited {
    Caller(Connection),
    Idle,
    Closed,
}

/// One worker's socket, its policy state and the activation it is running, if any.
pub struct WorkerHost {
    pub generation: String,
    pub phase: Phase,
    home: String,
    socket: SocketFile,
    listener: Listener,
    owner: Owner,
    policy: Lifecycle,
    active: Option<Connection>,
    active_record: Option<RecordMessage>,
    context: Option<ActivationContext>,
    retire_after: bool,
    /// Whether the open activation only reads sources, which the footprint policy holds only to its ceiling.
    active_light: bool,
    active_editor: bool,
    active_record_build: bool,
    observer: Option<Emitter>,
    activation_clock: Option<Clock>,
    /// Whether this idle period's idle turn was handed out; the next activation starts a new period.
    idle_released: bool,
    /// The home-wide idle charge, absent for hosts constructed directly by protocol clients.
    retention: Option<Retention>,
    /// A native claim protects the activation even after its caller's slot lock is dropped.
    activation_lock: Option<File>,
}

impl WorkerHost {
    /// Transfer the context of the admitted activation to the executable, leaving nothing in the host.
    pub fn take_context(&mut self) -> Option<ActivationContext> {
        self.context.take()
    }
    /// The explicit home this resident worker was started to serve.
    pub fn selected_home(&self) -> String {
        self.home.clone()
    }

    /// The next request for the compiler entry, or `None` once the worker has retired. An activation the entry did
    /// not complete leaves the process in an unknown state, which ends the worker.
    pub fn next(&mut self) -> Option<WorkerActivation> {
        if self.active.is_some() {
            self.settle(
                ActivationOutcome::UnsafeCleanup("the compiler entry did not complete its activation".into()),
                -1,
                -1,
            );
            return None;
        }
        while self.phase != Phase::Ended {
            match self.connection() {
                Waited::Closed => self.phase = Phase::Ended,
                Waited::Idle => return Some(WorkerActivation::Idle),
                Waited::Caller(caller) => {
                    if let Some(request) = self.receive(caller) {
                        return Some(request);
                    }
                }
            }
        }
        None
    }

    /// Answer an open compile activation; using this completion for a record request is a protocol fault.
    pub fn complete(&mut self, outcome: ActivationOutcome, footprint: i64, live: i64) {
        if self.active.is_none() {
            return;
        }
        if self.active_record.is_some() {
            self.protocol_fault();
            return;
        }
        self.settle(outcome, footprint, live);
    }

    /// Answer one record request only with a member of that request's closed reply set.
    pub fn complete_record(&mut self, reply: RecordMessage, footprint: i64, live: i64) {
        if self.active.is_none() {
            return;
        }
        let accepted = match &self.active_record {
            None => None,
            Some(request) => accept_record_reply(request, reply).ok(),
        };
        match accepted {
            None => self.protocol_fault(),
            Some(accepted) => self.settle_record(accepted, footprint, live),
        }
    }

    /// Answer the open activation: decide the reply and any retirement, which withdraws the socket before the reply is
    /// sent, then send the reply and close the activation.
    fn settle(&mut self, outcome: ActivationOutcome, footprint: i64, live: i64) {
        self.finish_observation();
        self.idle_released = false;
        // A saved build that handed rustc off completed checking and lowering; rustc runs in its caller's process.
        let succeeded = match &outcome {
            ActivationOutcome::Exited(code) => Some(*code == 0),
            ActivationOutcome::HandedOff(_) if self.active_record_build => Some(true),
            _ => None,
        };
        if (self.active_editor || self.active_record_build)
            && let Some(succeeded) = succeeded
            && (self.active_editor || succeeded)
        {
            self.policy.note_retained_activity(succeeded);
        }
        let settled = self.policy.settle(outcome, footprint, self.active_light, live);
        if let Some(reason) = settled.retirement {
            self.retire(reason);
        }
        if self.retire_after {
            self.retire(Retirement::ActivationComplete);
        }
        self.finish_retention(footprint);
        if let Some(caller) = self.active.take() {
            self.answer(caller, &settled.reply);
        }
        self.active_record = None;
        self.activation_lock = None;
    }

    /// Apply ordinary worker lifetime policy, then send the already validated record reply.
    fn settle_record(&mut self, reply: RecordMessage, footprint: i64, live: i64) {
        self.finish_observation();
        self.idle_released = false;
        let settled = self.policy.settle(ActivationOutcome::Exited(0), footprint, false, live);
        if let Some(reason) = settled.retirement {
            self.retire(reason);
        }
        self.finish_retention(footprint);
        if let Some(caller) = self.active.take() {
            self.answer_record(caller, &reply);
        }
        self.active_record = None;
        self.activation_lock = None;
    }

    /// Apply the idle budget only after the compiler has finished and cleaned up its activation.
    fn finish_retention(&mut self, footprint: i64) {
        if self.phase != Phase::Serving {
            return;
        }
        self.update_retention(|retention| retention.retain(footprint));
    }

    /// Refresh the idle charge when the compiler has dropped retained pages between requests.
    pub fn refresh_idle_footprint(&mut self, footprint: i64) {
        self.update_retention(|retention| retention.refresh(footprint));
    }

    /// Withdraw this worker when the home cannot retain it; preserve the reason before any reply.
    fn update_retention(&mut self, update: impl FnOnce(&Retention) -> io::Result<bool>) {
        if let Some(retention) = &self.retention {
            match update(retention) {
                Ok(true) => {}
                Ok(false) => self.retire(Retirement::Budget),
                Err(error) => {
                    let _ = retention.report(&format!(
                        "compiler worker retired: idle memory accounting failed ({error})"
                    ));
                    self.retire(Retirement::Budget);
                }
            }
        }
    }

    /// End the unsafe worker and close its caller without inventing a reply from another request's set.
    pub fn protocol_fault(&mut self) {
        self.finish_observation();
        self.retire(Retirement::Unsafe);
        if let Some(caller) = self.active.take() {
            hang_up(&caller);
        }
        self.active_record = None;
        self.activation_lock = None;
    }

    /// Flush one activation before its reply, so the caller's request span encloses the worker record.
    fn finish_observation(&mut self) {
        if let (Some(emitter), Some(clock)) = (&self.observer, &self.activation_clock) {
            emit_worker_operation(emitter, clock, &Operation::DriverRequest, "activation".to_owned());
        }
        self.activation_clock = None;
    }

    /// Whether the open compile, at this footprint after lowering, hands rustc to its caller instead of running it.
    pub fn hands_rustc_off(&self, footprint: i64) -> bool {
        self.policy.hands_rustc_off(footprint)
    }

    /// What the compiler entry watches while the open activation compiles, if one is open.
    pub fn caller_watch(&self) -> Option<CallerWatch> {
        self.active.as_ref().map(|caller| CallerWatch {
            descriptor: connection_descriptor(caller),
            socket: self.socket.clone(),
        })
    }

    /// The next caller: wait for one while serving, retiring once idle or unreachable, and handing out the idle turn
    /// once the release window passes while retained work keeps the worker; take only those already queued while
    /// draining.
    fn connection(&mut self) -> Waited {
        let mut reachability = Instant::now();
        while self.phase == Phase::Serving {
            if self.retention.as_ref().is_some_and(Retention::withdrawing) {
                self.retire(Retirement::Budget);
                return Waited::Closed;
            }
            match poll_listener(&mut self.listener) {
                Ok(Some(found)) => return Waited::Caller(found),
                Ok(None) => {}
                Err(_) => {
                    // A listener that cannot accept serves nobody; retiring lets the next request start a worker.
                    self.retire(Retirement::Unsafe);
                    return Waited::Closed;
                }
            }
            // Sleep until a caller arrives, the next idle boundary or the next reachability check, so a waiting worker
            // uses no CPU.
            let to_check = REACHABILITY_MILLIS.saturating_sub(reachability.elapsed().as_millis());
            let mut wait = self
                .policy
                .until_idle()
                .min(i64::try_from(to_check).unwrap_or(i64::MAX));
            if !self.idle_released {
                wait = wait.min(self.policy.until_release());
            }
            if wait_for_caller(&self.listener, wait).is_err() {
                self.retire(Retirement::Unsafe);
                return Waited::Closed;
            }
            if self.policy.idle() {
                self.retire(Retirement::Idle);
            } else if !self.idle_released && self.policy.past_release_idle() {
                // Retained work keeps the process past its release window, but not what the requests left behind.
                self.idle_released = true;
                return Waited::Idle;
            } else if reachability.elapsed().as_millis() >= REACHABILITY_MILLIS {
                reachability = Instant::now();
                if !reachable(&self.socket) {
                    self.retire(Retirement::Unreachable);
                }
            }
        }
        if self.phase == Phase::Draining
            && let Ok(Some(found)) = poll_listener(&mut self.listener)
        {
            return Waited::Caller(found);
        }
        Waited::Closed
    }

    /// The request one caller sends, admitted, or `None` when the caller was refused or answered. Only the worker's
    /// own user is served; a frame that is not a request is refused; a request of another protocol or generation
    /// retires the worker; an admitted request opens the activation.
    fn receive(&mut self, mut connection: Connection) -> Option<WorkerActivation> {
        let activity = match &self.retention {
            Some(retention) => match retention.protect_activation() {
                Ok(Some(lock)) => Some(lock),
                Ok(None) => {
                    self.retire(Retirement::Budget);
                    return None;
                }
                Err(error) => {
                    self.retire(Retirement::Unsafe);
                    if self.served_peer(&connection) {
                        bound_writes(&mut connection, WRITE_SECONDS);
                        self.answer(connection, &Reply::Refused(error.to_string()));
                    }
                    return None;
                }
            },
            None => None,
        };
        let activation = self.receive_protected(connection);
        if activation.is_some() {
            self.activation_lock = activity;
        }
        activation
    }

    /// Authenticate and decode one caller while the native activity guard excludes idle retirement.
    fn receive_protected(&mut self, connection: Connection) -> Option<WorkerActivation> {
        let mut caller = connection;
        bound_reads(&mut caller, READ_SECONDS);
        bound_writes(&mut caller, WRITE_SECONDS);
        if !self.served_peer(&caller) {
            hang_up(&caller);
            return None;
        }
        let socket_clock = trace_begin(self.observer.is_some());
        let received = receive_frame(&caller);
        if let (Some(emitter), Some(clock)) = (&self.observer, socket_clock) {
            emit_worker_operation(emitter, &clock, &Operation::WorkerSocketIo, "read request".to_owned());
        }
        let payload = match received {
            Err(reason) => {
                self.answer(caller, &Reply::Refused(reason));
                return None;
            }
            Ok(payload) => payload,
        };
        let (context, payload) = if self.retention.is_some() {
            match ActivationContext::decode(&payload) {
                Ok((context, payload)) => (Some(context), payload),
                Err(reason) => {
                    self.answer(caller, &Reply::Refused(reason));
                    return None;
                }
            }
        } else {
            (None, payload.as_slice())
        };
        let activation = self.admit_payload(caller, payload);
        if activation.is_some() {
            self.context = context;
        }
        activation
    }

    /// Route the authenticated activation's payload through its compiler or record protocol.
    fn admit_payload(&mut self, caller: Connection, payload: &[u8]) -> Option<WorkerActivation> {
        match admit_record(payload, &self.generation) {
            RecordAdmission::Admitted(request) => {
                if !self.open(caller, false, false) {
                    return None;
                }
                self.active_record = Some(request.clone());
                Some(WorkerActivation::Record(request))
            }
            RecordAdmission::Incompatible => {
                self.retire(Retirement::Incompatible);
                hang_up(&caller);
                None
            }
            RecordAdmission::ProtocolFault => {
                self.retire(Retirement::Unsafe);
                hang_up(&caller);
                None
            }
            RecordAdmission::NotRecordProtocol => self.receive_compile(caller, payload),
        }
    }

    /// Admit a compile request, or refuse or retire for it.
    fn receive_compile(&mut self, caller: Connection, payload: &[u8]) -> Option<WorkerActivation> {
        match admit(payload, &self.generation) {
            Admission::Refused(reason) => {
                self.answer(caller, &Reply::Refused(reason));
                None
            }
            Admission::Incompatible => {
                // The socket is withdrawn before the refusal, so its caller starts a fresh worker.
                self.retire(Retirement::Incompatible);
                self.answer(caller, &Reply::Refused(MISMATCH.to_owned()));
                None
            }
            Admission::Admitted(request) => {
                if !self.open(caller, request.retire_after, request.command.light()) {
                    return None;
                }
                self.active_editor = request.command == WorkerCommand::Check
                    && request
                        .arguments
                        .iter()
                        .any(|argument| argument == "--retain-checked-modules");
                self.active_record_build = request.command == WorkerCommand::Unit
                    && request
                        .arguments
                        .iter()
                        .any(|argument| argument == "--graph-body-output")
                    && request
                        .arguments
                        .iter()
                        .any(|argument| argument == "--plan-record-products");
                Some(WorkerActivation::Compile(request))
            }
        }
    }

    /// Open an activation for this caller: the caller stays connected until its activation is answered.
    fn open(&mut self, caller: Connection, retire_after: bool, light: bool) -> bool {
        if let Some(retention) = &self.retention
            && let Err(error) = retention.activate()
        {
            self.retire(Retirement::Budget);
            self.answer(
                caller,
                &Reply::Refused(format!("compiler worker idle memory accounting: {error}")),
            );
            return false;
        }
        self.activation_clock = trace_begin(self.observer.is_some());
        self.active = Some(caller);
        self.retire_after = retire_after;
        self.active_light = light;
        true
    }

    /// Whether the OS reports the caller as the user this worker serves. A caller whose owner cannot be read is not.
    fn served_peer(&self, caller: &Connection) -> bool {
        peer_owner(caller).is_ok_and(|owner| owner == self.owner)
    }

    /// Send one reply, marked retired once the socket is withdrawn, then close the connection. A refusal can leave
    /// part of the caller's input unread, so its connection is finished rather than closed: the caller reads the
    /// refusal on every host. A served request was read whole, so its connection closes at once.
    fn answer(&self, caller: Connection, reply: &Reply) {
        if let Ok(frame) = reply_frame(reply, self.phase != Phase::Serving, &self.generation) {
            // A reply whose caller has gone needs no delivery: it already left.
            let _ = send_frame(&caller, &frame);
        }
        if matches!(reply, Reply::Refused(_)) {
            let _ = finish_connection(&caller);
        } else {
            hang_up(&caller);
        }
    }

    /// Send one record reply and close its activation; lifecycle never adds fields to this schema.
    fn answer_record(&self, caller: Connection, reply: &RecordMessage) {
        if let Ok(frame) = record_frame(reply, &self.generation) {
            let _ = send_frame(&caller, &frame);
        }
        hang_up(&caller);
    }

    /// Withdraw the socket; unsafe and one-activation workers end, while other retirements drain queued requests.
    fn retire(&mut self, reason: Retirement) {
        if self.phase == Phase::Serving {
            withdraw(&self.socket);
        }
        if matches!(
            reason,
            Retirement::Unsafe | Retirement::ActivationComplete | Retirement::Budget
        ) {
            self.phase = Phase::Ended;
            return;
        }
        self.phase = Phase::Draining;
    }
}

/// Start the worker host of `--resident SOCKET GENERATION READY HOME [SNAPSHOT_AUTHORITY]`. The endpoints and the
/// home are absolute, because the worker leaves its caller's directory; its own directory is the root. The
/// startup footprint is the launch's initial idle-budget admission charge.
pub fn start(arguments: &[String], footprint: i64) -> Result<WorkerHost, String> {
    if !(4..=5).contains(&arguments.len()) {
        return Err("usage: --resident SOCKET GENERATION READY SOCKET_DIRECTORY [SNAPSHOT_AUTHORITY]".to_owned());
    }
    if [0, 2, 3]
        .iter()
        .any(|index| !Path::new(&arguments[*index]).is_absolute())
    {
        return Err("compiler worker endpoints and home must be absolute".to_owned());
    }
    let mut authority = arguments[3].clone();
    if let Some(selected) = arguments.get(4) {
        if !Path::new(selected).is_absolute() {
            return Err("compiler snapshot authority must be absolute".to_owned());
        }
        authority = selected.clone();
    }
    std::env::set_current_dir("/").map_err(|error| format!("cannot leave the starting directory: {error}"))?;
    let settings = HostSettings {
        socket: arguments[0].clone(),
        generation: arguments[1].clone(),
        ready: arguments[2].clone(),
        home: arguments[3].clone(),
        snapshot_authority: authority,
        bounds: Bounds {
            release_idle_millis: lowered(RELEASE_SETTING, RELEASE_IDLE_MILLIS),
            ..Bounds::new(
                IDLE_SECONDS * 1000,
                FOOTPRINT_MARGIN,
                footprint_ceiling(&environment_or(FOOTPRINT_SETTING)),
            )
        },
        owner: None,
    };
    bind_host(&settings, retention_selection(&settings.ready)?, footprint)
}

/// Read the launcher-owned settings beside readiness, outside the environment visible to compiled code.
fn retention_selection(ready: &str) -> Result<Option<Selection>, String> {
    let path = format!("{ready}.retention");
    let encoded = match fs::read(&path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("compiler worker retention settings: {error}")),
    };
    let (root, bytes, slot, report): (String, u64, String, String) =
        serde_json::from_slice(&encoded).map_err(|error| format!("compiler worker retention settings: {error}"))?;
    if ![&root, &slot, &report]
        .iter()
        .all(|path| Path::new(path.as_str()).is_absolute())
    {
        return Err("compiler worker retention paths must be absolute".to_owned());
    }
    Ok(Some(Selection {
        root: PathBuf::from(root),
        bytes,
        slot,
        report: PathBuf::from(report),
    }))
}

/// The resident worker's explicit home, for its native executable entry.
pub fn selected_home(host: &WorkerHost) -> String {
    host.selected_home()
}

/// A listening worker host: bind the private socket, polled, remember the exact file it created and the home it
/// belongs to, and tell the starting process the worker listens.
pub fn host_for(settings: &HostSettings) -> Result<WorkerHost, String> {
    bind_host(settings, None, -1)
}

/// Set up the endpoint and any idle-memory registration before telling the starter it can submit.
fn bind_host(settings: &HostSettings, selection: Option<Selection>, footprint: i64) -> Result<WorkerHost, String> {
    let listener = listen(&settings.socket, false)?;
    let bound = socket_file(settings.socket.clone(), settings.home.clone())?;
    let home = if settings.snapshot_authority.is_empty() {
        settings.home.clone()
    } else {
        settings.snapshot_authority.clone()
    };
    let owner = settings.owner.clone().unwrap_or_else(|| socket_owner(&bound));
    let mut host = WorkerHost {
        generation: settings.generation.clone(),
        phase: Phase::Serving,
        home,
        socket: bound,
        listener,
        owner,
        policy: lifecycle(settings.bounds),
        active: None,
        active_record: None,
        context: None,
        retire_after: false,
        active_light: false,
        active_editor: false,
        active_record_build: false,
        observer: worker_observer(),
        activation_clock: None,
        idle_released: false,
        retention: None,
        activation_lock: None,
    };
    if let Some(selection) = selection {
        let clock = trace_begin(host.observer.is_some());
        let admitted = Retention::register(selection, settings.socket.clone()).and_then(|retention| {
            retention.admit(footprint, &settings.ready)?;
            Ok(retention)
        });
        if let (Some(emitter), Some(clock)) = (&host.observer, clock) {
            emit_worker_operation(emitter, &clock, &Operation::WorkerBudgetAdmission, "startup".to_owned());
        }
        match admitted {
            Ok(retention) => host.retention = Some(retention),
            Err(error) => {
                host.retire(Retirement::Budget);
                let reason = format!("compiler worker idle memory admission: {error}");
                // The starter only reads this private readiness receipt after reaping this child.
                let _ = fs::write(PathBuf::from(&settings.ready).with_extension("failed"), &reason);
                return Err(reason);
            }
        }
    }
    // A worker that cannot announce itself is never sent a request. A write can succeed after the starter has gone
    // (Windows reports the closed peer only on the next write), so only the starter's answer confirms that a starter
    // took the announcement and records this worker; without it no caller would ever find the worker, so it retires.
    if !settings.ready.is_empty() {
        let mut announcing = dial(&settings.ready)?;
        send_frame(
            &announcing,
            &ready_frame(&settings.generation, i64::from(std::process::id()))?,
        )?;
        bound_reads(&mut announcing, READ_SECONDS);
        let taken = receive_frame(&announcing).and_then(|answer| read_ready_acknowledgment(&answer));
        hang_up(&announcing);
        if let Err(reason) = taken {
            host.retire(Retirement::Unreachable);
            return Err(format!("compiler worker readiness was not taken: {reason}"));
        }
    }
    Ok(host)
}

/// The next compile request for the compiler entry, or `None` once the worker has retired; a record request here is
/// a protocol fault.
pub fn next_request(host: &mut WorkerHost) -> Option<CompileRequest> {
    loop {
        match host.next() {
            Some(WorkerActivation::Compile(request)) => return Some(request),
            Some(WorkerActivation::Record(_)) => {
                host.protocol_fault();
                return None;
            }
            // A caller that serves compile requests alone keeps nothing for an idle turn to drop.
            Some(WorkerActivation::Idle) => {}
            None => return None,
        }
    }
}

/// The next compile or record activation for the compiler entry, or `None` once the worker retires.
pub fn next_activation(host: &mut WorkerHost) -> Option<WorkerActivation> {
    host.next()
}

/// Answer the open activation with the entry's outcome, given the physical footprint and live heap after it (each
/// negative when unknown), and apply the lifecycle.
pub fn complete(host: &mut WorkerHost, outcome: &ActivationOutcome, footprint: i64, live: i64) {
    host.complete(outcome.clone(), footprint, live);
}

/// Validate and answer the open record activation, applying the worker's ordinary lifetime policy.
pub fn complete_record(host: &mut WorkerHost, reply: RecordMessage, footprint: i64, live: i64) {
    host.complete_record(reply, footprint, live);
}

/// What the compiler entry watches while the open activation compiles; `None` when no activation is open.
pub fn caller_watch(host: &mut WorkerHost) -> Option<CallerWatch> {
    host.caller_watch()
}

/// Whether the open compile, at this physical footprint after checking and lowering, hands rustc to its caller.
pub fn hands_rustc_off(host: &WorkerHost, footprint: i64) -> bool {
    host.hands_rustc_off(footprint)
}

/// Open the requested canonical worker trace channel once; absent tracing starts no clock or writer.
fn worker_observer() -> Option<Emitter> {
    let directory = environment_or("INCAN_ENGINE_TRACE");
    if directory.is_empty() {
        return None;
    }
    open_emitter(
        &format!("{directory}/engine-compiler-{}.jsonl", std::process::id()),
        "compiler-worker".to_owned(),
        environment_or("INCAN_ENGINE_RUN"),
        environment_or("INCAN_ENGINE_REQUEST"),
    )
}

/// The footprint above which a worker does not go idle: [`FOOTPRINT_CEILING`], lowered by its setting's `text`. A
/// caller that keeps its own compiler processes holds them to the same ceiling.
pub fn footprint_ceiling(text: &str) -> i64 {
    lowered_bound(text, FOOTPRINT_CEILING)
}

/// A bound, lowered by its lower-only `setting` (see [`RELEASE_SETTING`]).
fn lowered(setting: &str, bound: i64) -> i64 {
    lowered_bound(&environment_or(setting), bound)
}

/// `bound`, or the smaller decimal number `text` spells; zero is such a number. Empty, non-numeric and larger values
/// leave the bound as it is.
pub(crate) fn lowered_bound(text: &str, bound: i64) -> i64 {
    if !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(lower) = text.parse::<i64>()
        && lower < bound
    {
        return lower;
    }
    bound
}

/// An environment value, or empty when it is unset or not text.
fn environment_or(key: &str) -> String {
    std::env::var(key).unwrap_or_default()
}

/// Close a connection; one its peer already closed needs nothing more.
fn hang_up(connection: &Connection) {
    let _ = close_connection(connection);
}
