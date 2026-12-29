use std::io::{Read, Write};

use incan_authority::authority::{
    AuthorityRequest, AuthorityRestrictions, OperationAuthority, ReceiptDescriptor, ScopeConstraint, ScopeMatch,
    ScopedGrant,
};
use incan_authority::receipt_records::{BatchHeader, ProgramReceipts, read_program};
use incan_authority::receipts::{PlanValues, ReceiptStatus};
use incan_authority::{
    AuthorityDenialReason, AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin,
};

use super::{BATCH_RECEIPTS, Sink, StaticAuthority};
use crate::pipes::pipe_files;

/// The bundled `host.env.read` capability, as the compiler identifies it.
fn environment_read() -> CanonicalSymbolId {
    let module_path: Vec<String> = vec!["runtime".into(), "host".into(), "env".into()];
    let mut identity = CanonicalSymbolId::module_declaration(
        module_path.clone(),
        "read",
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(0, 0),
    );
    identity.origin = SymbolOrigin::Package {
        library: incan_lang::lang::stdlib::HOST_AUTHORITY_PACKAGE.into(),
        module_path,
    };
    identity
}

/// A checked read of the environment variable `key`.
fn read(key: &str) -> AuthorityRequest {
    AuthorityRequest {
        capability: environment_read(),
        operation: CanonicalSymbolId::module_declaration(
            vec!["std".into(), "env".into()],
            "get",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 0),
        ),
        request_span: HirSourceSpan::new(12, 30),
        requested_scope: vec![("key".into(), key.into())],
        suggested_grant: "host.env.read".into(),
    }
}

/// The grants of a launch that lets the program read the environment variable `ALLOWED` only.
fn grants() -> Vec<ScopedGrant> {
    vec![ScopedGrant {
        capability: environment_read(),
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact("ALLOWED".into()),
        }],
    }]
}

/// An authority source for `mode` with [`grants`].
fn source(mode: AuthorityMode) -> StaticAuthority {
    StaticAuthority::with_grants(mode, grants().into_iter().collect())
}

/// A sink over a new pipe, its write end non-blocking as an adopted one is, and the pipe's read end.
fn sink() -> std::io::Result<(Sink, std::fs::File)> {
    let (reader, writer) = pipe_files()?;
    let flags = rustix::fs::fcntl_getfl(&writer)?;
    rustix::fs::fcntl_setfl(&writer, flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok((Sink::new(writer, PlanValues::of(&grants())), reader))
}

/// Decide `key` under `authority` as the provider boundary does, recording into `sink`; returns the refusal.
fn decide(authority: &StaticAuthority, sink: &mut Sink, key: &str) -> Option<AuthorityDenialReason> {
    match authority.authorize(&read(key), &AuthorityRestrictions::default()) {
        OperationAuthority::Allowed(decision) => {
            decision.into_iter().for_each(|decision| sink.record(decision));
            None
        }
        OperationAuthority::Denied { reason, decision } => {
            decision.into_iter().for_each(|decision| sink.record(decision));
            Some(reason)
        }
    }
}

/// Send the final batch, close the write end and read everything the pipe carried.
fn finish(mut sink: Sink, mut reader: std::fs::File) -> std::io::Result<ProgramReceipts> {
    sink.flush(true);
    drop(sink);
    let mut delivered = Vec::new();
    reader.read_to_end(&mut delivered)?;
    Ok(read_program(&delivered))
}

/// Every checked operation of an observe run is one receipt, sent in whole batches and once at exit. A key the
/// launcher's plan names keeps its value; any other key is withheld.
#[test]
fn observe_run_receipt_per_operation() -> std::io::Result<()> {
    let (mut sink, reader) = sink()?;
    let authority = source(AuthorityMode::Observe);
    let operations = BATCH_RECEIPTS + 2;
    for index in 0..operations {
        let key = if index % 2 == 0 { "ALLOWED" } else { "OTHER" };
        assert_eq!(decide(&authority, &mut sink, key), None);
    }
    let read = finish(sink, reader)?;
    assert_eq!(read.refused, None);
    assert_eq!(read.batches, 2, "one full batch and the exit batch");
    assert_eq!(read.receipts.len(), operations);
    assert!(
        read.receipts
            .iter()
            .zip(1..)
            .all(|(receipt, sequence)| receipt.sequence() == sequence)
    );
    assert!(
        read.receipts
            .iter()
            .all(|receipt| receipt.status() == ReceiptStatus::Observed)
    );
    let shown = read
        .receipts
        .iter()
        .take(2)
        .map(|receipt| receipt.scope().first().and_then(|scope| scope.value()))
        .collect::<Vec<_>>();
    assert_eq!(shown, [Some("ALLOWED"), None]);
    let total = u64::try_from(operations).unwrap_or(u64::MAX);
    assert_eq!(
        read.header,
        Some(BatchHeader {
            total,
            dropped: 0,
            last: true
        })
    );
    Ok(())
}

/// A governed refusal the program goes on to handle still has its receipt, beside the grant it allowed.
#[test]
fn governed_denial_has_receipt() -> std::io::Result<()> {
    let (mut sink, reader) = sink()?;
    let authority = source(AuthorityMode::Governed);
    assert_eq!(decide(&authority, &mut sink, "ALLOWED"), None);
    assert_eq!(
        decide(&authority, &mut sink, "OTHER"),
        Some(AuthorityDenialReason::OutOfScope)
    );
    let read = finish(sink, reader)?;
    let statuses = read
        .receipts
        .iter()
        .map(|receipt| (receipt.status(), receipt.reason()))
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            (ReceiptStatus::Allowed, None),
            (ReceiptStatus::Denied, Some(AuthorityDenialReason::OutOfScope)),
        ]
    );
    Ok(())
}

/// Permissive returns no decision to record: its program sends only its final count, and no receipt.
#[test]
fn permissive_run_has_no_receipts() -> std::io::Result<()> {
    let (mut sink, reader) = sink()?;
    let authority = source(AuthorityMode::Permissive);
    for key in ["ALLOWED", "OTHER"] {
        assert_eq!(decide(&authority, &mut sink, key), None);
    }
    assert!(sink.pending.is_empty());
    let read = finish(sink, reader)?;
    assert!(read.receipts.is_empty());
    assert_eq!(
        read.header,
        Some(BatchHeader {
            total: 0,
            dropped: 0,
            last: true
        })
    );
    Ok(())
}

/// When the pipe is full the program does not wait: the batch is dropped whole and counted in its final batch.
#[test]
fn a_full_pipe_drops_the_batch_and_counts_it() -> std::io::Result<()> {
    let (mut sink, mut reader) = sink()?;
    // Fill in pages, then byte by byte, so not even a part of a batch fits.
    let mut filled = 0_usize;
    for chunk in [4096, 1] {
        loop {
            match (&sink.pipe).write(&vec![0; chunk]) {
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
    }
    let authority = source(AuthorityMode::Observe);
    for _ in 0..BATCH_RECEIPTS {
        decide(&authority, &mut sink, "ALLOWED");
    }
    assert!(sink.pending.is_empty(), "the full buffer was given up, not kept");
    let mut room = vec![0; filled];
    reader.read_exact(&mut room)?;
    let read = finish(sink, reader)?;
    let batch = u64::try_from(BATCH_RECEIPTS).unwrap_or(u64::MAX);
    assert!(read.receipts.is_empty());
    assert_eq!(
        read.header,
        Some(BatchHeader {
            total: batch,
            dropped: batch,
            last: true
        })
    );
    Ok(())
}

/// Only the write end of the named pipe is adopted, and once adopted it closes on exec and never blocks.
#[test]
fn only_the_named_pipe_is_adopted() -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, IntoRawFd};
    use std::os::unix::fs::MetadataExt;

    let named = |file: &std::fs::File| -> std::io::Result<ReceiptDescriptor> {
        let metadata = file.metadata()?;
        Ok(ReceiptDescriptor {
            descriptor: file.as_raw_fd(),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    };
    let (reader, writer) = pipe_files()?;
    rustix::io::fcntl_setfd(&writer, rustix::io::FdFlags::empty())?;
    let mut wrong = named(&writer)?;
    wrong.inode += 1;
    assert!(super::inherited_pipe(wrong).is_none(), "another pipe's identity");
    assert!(super::inherited_pipe(named(&reader)?).is_none(), "the read end");
    let folder = incan_stdlib_tempfile::tempdir()?;
    let file = std::fs::File::create(folder.path().join("not-a-pipe"))?;
    assert!(super::inherited_pipe(named(&file)?).is_none(), "a regular file");
    let descriptor = named(&writer)?;
    let _ = writer.into_raw_fd();
    let adopted = super::inherited_pipe(descriptor).ok_or_else(|| std::io::Error::other("the pipe was refused"))?;
    assert!(rustix::io::fcntl_getfd(&adopted)?.contains(rustix::io::FdFlags::CLOEXEC));
    assert!(rustix::fs::fcntl_getfl(&adopted)?.contains(rustix::fs::OFlags::NONBLOCK));
    Ok(())
}

/// Adopting the pipe sends the opening batch at once, so a program killed before its first full batch still shows that
/// it recorded, and that its final receipts are missing.
#[test]
fn an_adopted_pipe_carries_an_opening_batch_before_any_receipt() -> std::io::Result<()> {
    let (reader, writer) = pipe_files()?;
    let mut sink = Sink::opened(writer, PlanValues::of(&grants()));
    decide(&source(AuthorityMode::Observe), &mut sink, "ALLOWED");
    // Dropped with a receipt pending and no final batch, as a killed process leaves it.
    drop(sink);
    let mut reader = reader;
    let mut delivered = Vec::new();
    reader.read_to_end(&mut delivered)?;
    let read = read_program(&delivered);
    assert_eq!((read.batches, read.receipts.len()), (1, 0));
    assert_eq!(
        read.header,
        Some(BatchHeader {
            total: 0,
            dropped: 0,
            last: false
        })
    );
    Ok(())
}
