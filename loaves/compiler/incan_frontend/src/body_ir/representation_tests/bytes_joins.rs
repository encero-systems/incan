//! `+` and `+=` on bytes: two bytes values, owned or frozen in any combination, join through the one bytes helper,
//! which reads both operands in place.

use super::lent_reads::{body, copies, settled};
use super::{AbiV0RuntimeRequirement, bir, shared_reads};

/// The helper operations the calls of `body` select, in statement order.
fn helpers(body: &bir::Body) -> Vec<&'static str> {
    let mut names = Vec::new();
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Helper(helper),
            ..
        } = &statement.kind
        {
            names.push(helper.as_str());
        }
    });
    names
}

/// Verify that every owned and frozen combination of `+`, and `+=` on a bytes local, joins through the bytes helper
/// and records it as a runtime requirement, and that a join of two inputs copies neither of them.
#[test]
fn bytes_join_through_the_bytes_helper() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const HEAD: FrozenBytes = b\"ab\"\n\n\
                  def join(left: bytes, right: bytes) -> bytes:\n    return left + right\n\n\
                  def prefixed(tail: bytes) -> bytes:\n    return HEAD + tail\n\n\
                  def suffixed(head: bytes) -> bytes:\n    return head + HEAD\n\n\
                  def frozen() -> bytes:\n    return HEAD + HEAD\n\n\
                  def literal(head: bytes) -> bytes:\n    return head + b\"!\"\n\n\
                  def grown() -> bytes:\n    mut out = b\"head\"\n    out += b\"!\"\n    out += HEAD\n    \
                  return out\n";
    let module = settled(source)?;
    let required = AbiV0RuntimeRequirement::RuntimeHelper("bytes_concat".to_owned());
    for (name, joins) in [
        ("join", 1),
        ("prefixed", 1),
        ("suffixed", 1),
        ("frozen", 1),
        ("literal", 1),
        ("grown", 2),
    ] {
        let body = body(&module, name)?;
        let snapshot = body.render_snapshot();
        assert_eq!(helpers(body), vec!["bytes_concat"; joins], "{name}: {snapshot}");
        assert!(body.runtime_requirements.contains(&required), "{name}: {snapshot}");
    }
    let join = body(&module, "join")?;
    assert_eq!(copies(join), 0, "join: {}", join.render_snapshot());
    Ok(())
}
