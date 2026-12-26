//! `+`, `+=`, `in` and `not in` on bytes: two bytes values, owned or frozen in any combination, join or test
//! membership through the bytes helpers, which read both operands in place.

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

/// The place each helper call of `body` reads first, in statement order.
fn first_helper_arguments(body: &bir::Body) -> Vec<bir::Place> {
    let mut places = Vec::new();
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Helper(_),
            args,
            ..
        } = &statement.kind
            && let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = args.first()
        {
            places.push(read.place.clone());
        }
    });
    places
}

/// Verify that `in` and `not in` between bytes values, owned or frozen, call the bytes membership helpers with the
/// haystack first and copy neither operand, and that owned bytes beside frozen bytes compare without a helper and
/// without a copy.
#[test]
fn bytes_membership_through_the_bytes_helpers() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const RAW: FrozenBytes = b\"ab\"\n\n\
                  def inside(needle: bytes, data: bytes) -> bool:\n    return needle in data\n\n\
                  def outside(data: bytes) -> bool:\n    return RAW not in data\n\n\
                  def frozen(needle: bytes) -> bool:\n    return needle in RAW\n\n\
                  def compared(data: bytes) -> bool:\n    return data < RAW\n";
    let module = settled(source)?;
    for (name, helper) in [
        ("inside", "bytes_contains"),
        ("outside", "bytes_not_contains"),
        ("frozen", "bytes_contains"),
    ] {
        let body = body(&module, name)?;
        let snapshot = body.render_snapshot();
        assert_eq!(helpers(body), vec![helper], "{name}: {snapshot}");
        let required = AbiV0RuntimeRequirement::RuntimeHelper(helper.to_owned());
        assert!(body.runtime_requirements.contains(&required), "{name}: {snapshot}");
        assert_eq!(copies(body), 0, "{name}: {snapshot}");
    }
    let inside = body(&module, "inside")?;
    let data = inside
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("data"))
        .ok_or("inside has no data local")?;
    assert_eq!(
        first_helper_arguments(inside),
        vec![bir::Place::from_local(data.id)],
        "{}",
        inside.render_snapshot()
    );
    let compared = body(&module, "compared")?;
    assert!(helpers(compared).is_empty(), "{}", compared.render_snapshot());
    assert_eq!(copies(compared), 0, "{}", compared.render_snapshot());
    Ok(())
}
