//! The lowering's side of the one tracing channel.
//!
//! With `INCAN_ENGINE_TRACE` naming a directory, a record goes to the compiler process's one file there,
//! `engine-compiler-<pid>.jsonl`, with an `operation` naming its category. Tracing never writes the console.
//! Otherwise, for one more release, a category's former variable selects its former destination: standard output
//! for `lowering` and `lowering_footprint`, the file `OVEN_TRACE` names for `redo`.

use std::ffi::OsStr;
use std::io::Write;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const CHANNEL: &str = "INCAN_ENGINE_TRACE";

/// One native planning stage in the existing timing trace. Ordinary compilation reads no clocks.
pub(crate) struct PlanningStage {
    name: &'static str,
    started: Option<Instant>,
    opening_heap: Option<u64>,
}

/// Record a planning stage under the same switch as native phase timing.
pub(crate) fn planning_stage(name: &'static str) -> PlanningStage {
    let timing = std::env::var_os("INCAN_NATIVE_TIMING");
    let opening_heap = timing
        .as_deref()
        .filter(|value| *value == OsStr::new("heap"))
        .and_then(|_| incan_platform_clock::current_process_live_allocated().ok());
    PlanningStage {
        name,
        started: timing.map(|_| Instant::now()),
        opening_heap,
    }
}

impl Drop for PlanningStage {
    /// Record the duration and wall-clock endpoint alongside the driver's native timings.
    fn drop(&mut self) {
        if let Some(started) = self.started
            && let Ok(ending) = SystemTime::now().duration_since(UNIX_EPOCH)
        {
            emit(
                "native_timing",
                "OVEN_TRACE",
                &format!(
                    "lowering-stage\t{}\t{}\t{}\t{}",
                    self.name,
                    std::process::id(),
                    ending.as_nanos(),
                    started.elapsed().as_nanos(),
                ),
            );
            if let Some(before) = self.opening_heap
                && let Ok(after) = incan_platform_clock::current_process_live_allocated()
            {
                emit(
                    "native_timing",
                    "OVEN_TRACE",
                    &format!(
                        "lowering-stage-heap\t{}\t{}\t{}\t{before}\t{after}",
                        self.name,
                        std::process::id(),
                        ending.as_nanos()
                    ),
                );
            }
        }
    }
}

/// Sample live allocation and physical bytes after the named planning owner has completed its work.
pub(crate) fn trace_lowering_footprint(enabled: bool, boundary: &str) {
    if !enabled {
        return;
    }
    let live = incan_platform_clock::current_process_live_allocated()
        .ok()
        .and_then(|bytes| i64::try_from(bytes).ok())
        .unwrap_or(-1);
    let footprint = incan_platform_clock::current_process_footprint()
        .ok()
        .and_then(|bytes| i64::try_from(bytes).ok())
        .unwrap_or(-1);
    emit(
        "lowering_footprint",
        "INCAN_TRACE_LOWERING_FOOTPRINT",
        &format!("lowering footprint: {boundary}: {live} live bytes, {footprint} physical bytes"),
    );
    if let Ok(ending) = SystemTime::now().duration_since(UNIX_EPOCH) {
        emit(
            "native_timing",
            "OVEN_TRACE",
            &format!(
                "lowering-heap-boundary\t{boundary}\t{}\t{}\t{live}\t{footprint}",
                std::process::id(),
                ending.as_nanos()
            ),
        );
    }
}

/// Whether a category is traced: the channel is on, or the category's former variable is set.
pub fn traced(former: &str) -> bool {
    !channel().is_empty() || std::env::var_os(former).is_some()
}

/// Trace one line of `category` in the selected channel, compiler-only timing file, or legacy destination.
pub fn emit(category: &str, former: &str, text: &str) {
    let directory = channel();
    if !directory.is_empty() {
        if let Ok(key) = serde_json::to_string(text) {
            let process = std::process::id();
            let head = "{\"schema\":\"incan.engine.trace/1\",\"kind\":\"line\",\"producer\":\"compiler\"";
            let record = format!("{head},\"operation\":\"{category}\",\"key\":{key},\"process\":{process}}}\n");
            append(&format!("{directory}/engine-compiler-{process}.jsonl"), &record);
        }
        return;
    }
    if category == "native_timing"
        && let Ok(destination) = std::env::var("INCAN_NATIVE_TIMING_FILE")
        && !destination.is_empty()
    {
        append(&destination, &format!("{text}\n"));
        return;
    }
    if former == "OVEN_TRACE" {
        if let Ok(destination) = std::env::var(former)
            && !destination.is_empty()
            && destination != "-"
        {
            append(&destination, &format!("{text}\n"));
        }
        return;
    }
    if std::env::var_os(former).is_some() {
        println!("{text}");
    }
}

/// Trace whether one keyed frame was restored from its product or lowered, into the channel only.
///
/// `outcome` is `reused`, `lowered`, `unkept` (lowered without a product) or `admitted` (restored from its module's
/// plan page); `kind` is `ordinary` or `instance`. A frame without a product key or page is not traced.
pub fn frame_product(outcome: &str, kind: &str, name: &str) {
    if !channel().is_empty() {
        emit("lowering_product", "", &format!("{outcome} {kind} {name}"));
    }
}

/// Trace into the channel only what became of one frame's stored header: `read`, `unread` when it names something
/// this unit no longer has, `kept` for the next build, or `unkept` or `unwritten` with the reason.
pub fn frame_header(outcome: &str, frame: &str) {
    if !channel().is_empty() {
        emit("frame_header", "", &format!("{outcome} {frame}"));
    }
}

/// Trace into the channel only how one settled function reached the native handoff: `encoded` when this build lowered
/// it, or `retained` when an earlier build's record passes on as its own bytes.
pub fn frame_body(outcome: &str, function: &str) {
    if !channel().is_empty() {
        emit("frame_body", "", &format!("{outcome} {function}"));
    }
}

/// Whether frame product outcomes are traced, so a caller computes a miss's reason only for the channel.
pub fn tracing_products() -> bool {
    !channel().is_empty()
}

/// The directory `INCAN_ENGINE_TRACE` names, or empty when the channel is off.
fn channel() -> String {
    std::env::var(CHANNEL).unwrap_or_default()
}

/// Append one whole line; a sink that cannot be written loses the line, never the compilation.
fn append(destination: &str, text: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(destination) {
        let _ = file.write_all(text.as_bytes());
    }
}
