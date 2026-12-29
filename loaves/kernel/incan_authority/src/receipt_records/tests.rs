use super::{
    BATCH_BYTES, BatchHeader, PROGRAM_ENTRY_BYTES, PROGRAM_RECEIPTS, RECEIPT_SCOPE_ENTRIES, RUN_ENTRY_BYTES,
    ReadAllowance, encode_batch, entry_cost, read_program, read_program_within,
};
use crate::receipts::tests::{decision, host_identity};
use crate::receipts::{OperationReceipt, PlanValues, ReceiptFacts, ReceiptStatus, ScopeSensitivity, ScopeValue};
use crate::{AuthorityDenialReason, AuthorityMode};

/// A batch header with the given running total.
pub(crate) fn header(total: u64, last: bool) -> BatchHeader {
    BatchHeader {
        total,
        dropped: 0,
        last,
    }
}

/// An allowed environment read and a refused one, as receipts `first` and `first + 1`.
pub(crate) fn two_receipts(first: u64) -> Vec<OperationReceipt> {
    let environment = || host_identity("env", "read");
    let allowed = decision(
        environment(),
        AuthorityMode::Governed,
        None,
        &[("key", "REPORT_ALLOWED")],
    );
    let refused = decision(
        environment(),
        AuthorityMode::Governed,
        Some(AuthorityDenialReason::OutOfScope),
        &[("key", "REPORT_REFUSED")],
    );
    let grants = vec![crate::authority::ScopedGrant {
        capability: environment(),
        scope: vec![crate::authority::ScopeConstraint {
            dimension: "key".into(),
            matcher: crate::authority::ScopeMatch::Exact("REPORT_ALLOWED".into()),
        }],
    }];
    let plan = PlanValues::of(&grants);
    [allowed, refused]
        .into_iter()
        .zip(first..)
        .map(|(decision, sequence)| OperationReceipt::from_decision(sequence, decision, &plan))
        .collect::<Result<_, _>>()
        .unwrap_or_default()
}

/// Two batches read back as written, in order, the last header kept; no description travels in a frame.
#[test]
fn batches_read_back_as_written() -> Result<(), String> {
    let receipts = two_receipts(1);
    assert_eq!(receipts.len(), 2);
    let mut pipe = encode_batch(header(2, false), receipts.clone())?;
    let first = pipe.len();
    pipe.extend(encode_batch(header(2, true), Vec::new())?);
    let read = read_program(&pipe);
    assert_eq!(read.refused, None);
    assert_eq!(read.receipts, receipts);
    assert_eq!(read.header, Some(header(2, true)));
    assert_eq!((read.batches, read.bytes), (2, u64::try_from(pipe.len()).unwrap_or(0)));
    assert!(
        !pipe
            .windows(b"incan.runtime".len())
            .any(|window| window == b"incan.runtime")
    );
    assert!(first < 1024, "a batch of two receipts is {first} bytes");
    Ok(())
}

/// A batch cut off mid-write stops the read there and keeps every batch before it.
#[test]
fn a_cut_off_tail_keeps_the_batches_before_it() -> Result<(), String> {
    let mut pipe = encode_batch(header(0, false), Vec::new())?;
    let whole = pipe.len();
    let next = encode_batch(header(0, true), Vec::new())?;
    pipe.extend_from_slice(next.get(..next.len() / 2).unwrap_or_default());
    let read = read_program(&pipe);
    assert_eq!(read.header, Some(header(0, false)));
    assert!(
        read.refused
            .as_deref()
            .is_some_and(|reason| reason.starts_with(&format!("receipt frame at byte {whole}:")))
    );
    Ok(())
}

/// A frame whose length is over a batch's bound is refused from its length, before anything of it is read.
#[test]
fn a_frame_over_its_bound_is_refused_before_it_is_read() {
    let length = u32::try_from(BATCH_BYTES + 1).unwrap_or(u32::MAX);
    let mut pipe = length.to_le_bytes().to_vec();
    pipe.extend_from_slice(&[0; 16]);
    let read = read_program(&pipe);
    assert_eq!(read.batches, 0);
    assert!(
        read.refused
            .as_deref()
            .is_some_and(|reason| reason.contains("over its bound"))
    );
}

/// A program that delivers more receipts than a report keeps is cut at that many, and says so.
#[test]
fn receipts_past_the_bound_are_not_kept() -> Result<(), String> {
    let batch = encode_batch(header(2, false), two_receipts(1))?;
    let batches = PROGRAM_RECEIPTS / 2 + 1;
    let pipe = batch.repeat(batches);
    let read = read_program(&pipe);
    assert_eq!(read.receipts.len(), PROGRAM_RECEIPTS);
    assert!(read.over);
    Ok(())
}

/// A withheld scope value is not in the written bytes at all.
#[test]
fn a_withheld_value_is_never_written() -> Result<(), String> {
    let marked = "marked-secret-9c2e";
    let receipt = OperationReceipt::from_decision(
        1,
        decision(
            host_identity("tool", "invoke"),
            AuthorityMode::Governed,
            Some(AuthorityDenialReason::NotGranted),
            &[("name", marked)],
        ),
        &PlanValues::default(),
    )
    .map_err(|violation| violation.to_string())?;
    let pipe = encode_batch(header(1, true), vec![receipt])?;
    assert!(!pipe.windows(marked.len()).any(|window| window == marked.as_bytes()));
    let kept = read_program(&pipe)
        .receipts
        .first()
        .and_then(|receipt| receipt.scope().first())
        .map(|scope| scope.value().map(str::to_owned));
    assert_eq!(kept, Some(None));
    Ok(())
}

/// A receipt as a program could write it, with `entries` scope entries of a withheld dimension.
fn wide_receipt(sequence: u64, entries: usize) -> Result<OperationReceipt, String> {
    OperationReceipt::restore(ReceiptFacts {
        sequence,
        capability: "host.fs.read".into(),
        operation: "std.fs.read_file".into(),
        mode: AuthorityMode::Observe,
        status: ReceiptStatus::Observed,
        reason: None,
        span: (0, 1),
        ceiling: false,
        scope: (0..entries)
            .map(|_| ScopeValue::restore("path".into(), None, ScopeSensitivity::Internal))
            .collect::<Result<_, _>>()
            .map_err(|violation| violation.to_string())?,
    })
    .map_err(|violation| violation.to_string())
}

/// A receipt with more scope entries than a report keeps cuts its program's receipts there, with the reason; the
/// receipts before it are kept.
#[test]
fn a_receipt_over_its_scope_limit_cuts_the_program_there() -> Result<(), String> {
    let receipts = vec![
        wide_receipt(1, 1)?,
        wide_receipt(2, RECEIPT_SCOPE_ENTRIES + 1)?,
        wide_receipt(3, 1)?,
    ];
    let pipe = encode_batch(header(3, true), receipts)?;
    let read = read_program(&pipe);
    assert_eq!(read.receipts.len(), 1);
    assert!(read.cut.as_deref().is_some_and(|cut| cut.contains("scope entries")));
    Ok(())
}

/// A program can keep all the receipts its count allows, and a run many programs' worth, at the size of a usual
/// environment read, a refused one included.
#[test]
fn the_memory_limits_hold_the_usual_receipts() -> Result<(), String> {
    let costs = two_receipts(1).iter().map(entry_cost).collect::<Result<Vec<_>, _>>()?;
    let largest = costs.into_iter().max().ok_or("no receipts")?;
    assert!(largest * PROGRAM_RECEIPTS <= PROGRAM_ENTRY_BYTES, "{largest}");
    assert!(largest * 31_000 <= RUN_ENTRY_BYTES, "{largest}");
    Ok(())
}

/// The run's allowance is shared by its programs: a program read once it is spent is cut at once, and an
/// allowance is spent by what was read.
#[test]
fn the_run_allowance_cuts_the_program_that_passes_it() -> Result<(), String> {
    let pipe = encode_batch(header(2, true), two_receipts(1))?;
    let mut allowance = ReadAllowance::run();
    let first = read_program_within(&pipe, &mut allowance, |receipt| receipt);
    assert_eq!((first.receipts.len(), first.cut.is_some()), (2, false));
    assert!(allowance != ReadAllowance::run());
    let second = read_program_within(&pipe, &mut ReadAllowance::of(1), |receipt| receipt);
    assert!(second.receipts.is_empty());
    assert!(
        second
            .cut
            .as_deref()
            .is_some_and(|cut| cut.contains("the run's receipts passed"))
    );
    Ok(())
}

/// A pipe several programs wrote to in turn counts all of them; one that began before the one before had finished, or
/// wrote after its final batch, makes the counts unusable, also when they happen to add up.
#[test]
fn programs_that_share_a_pipe_are_counted_only_in_turn() -> Result<(), String> {
    let opening = encode_batch(header(0, false), Vec::new())?;
    let finished = encode_batch(header(2, true), two_receipts(1))?;
    let one = [opening.clone(), finished.clone()].concat();
    let in_turn = read_program(&[one.clone(), one.clone()].concat());
    assert_eq!((in_turn.receipts.len(), in_turn.mixed), (4, false));
    assert_eq!(in_turn.header, Some(header(4, true)));
    // The first was killed after its opening batch: the second alone would look complete.
    let ended_early = read_program(&[opening, one.clone()].concat());
    assert!(ended_early.mixed);
    let after_final = read_program(&[one, finished].concat());
    assert!(after_final.mixed);
    Ok(())
}
