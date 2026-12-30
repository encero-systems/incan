//! `+` joins two bytes values as it joins two texts: owned and frozen bytes in any combination give a new `bytes`,
//! `+=` writes that join to a bytes binding, and a constant joins frozen bytes. Bytes beside text is refused, with the
//! remedy of encoding or decoding, wherever `+` or `+=` meets them.

use crate::typechecker::TypeChecker;

/// The message and hints of each error the checker refuses `source` with; none when it passes.
fn refusals(source: &str) -> Result<Vec<(String, Vec<String>)>, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    Ok(match checker.check_test_program(&program) {
        Ok(()) => Vec::new(),
        Err(errors) => errors
            .into_iter()
            .map(|error| (error.message.clone(), error.hints().to_vec()))
            .collect(),
    })
}

/// Verify that every owned and frozen combination of `+` gives `bytes`, that `+=` takes owned and frozen bytes, and
/// that a constant joins frozen bytes into frozen bytes.
#[test]
fn bytes_join_in_every_owned_and_frozen_combination() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const HEAD: FrozenBytes = b\"ab\"\n\
                  const JOINED: FrozenBytes = HEAD + b\"cd\"\n\n\
                  def join(left: bytes, right: bytes) -> bytes:\n    return left + right\n\n\
                  def prefixed(tail: bytes) -> bytes:\n    return HEAD + tail\n\n\
                  def suffixed(head: bytes) -> bytes:\n    return head + HEAD\n\n\
                  def frozen() -> bytes:\n    return HEAD + JOINED\n\n\
                  def grown() -> bytes:\n    mut out = b\"head\"\n    out += b\"!\"\n    out += HEAD\n    \
                  return out\n";
    assert_eq!(refusals(source)?, Vec::new());
    Ok(())
}

/// Verify that `+` and `+=` between bytes and text, in either order and in a constant, are refused once each with the
/// encode-or-decode remedy, and that bytes beside another type is a plain mismatch.
#[test]
fn bytes_beside_text_is_refused_with_the_encode_or_decode_remedy() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "def run(data: bytes, text: str) -> None:\n    joined = data + text\n",
            "Type mismatch: '+' does not combine 'Bytes' and 'Str'",
        ),
        (
            "def run(data: bytes, text: str) -> None:\n    joined = text + data\n",
            "Type mismatch: '+' does not combine 'Str' and 'Bytes'",
        ),
        (
            "def run(data: bytes, text: str) -> None:\n    mut out = data\n    out += text\n",
            "Type mismatch: '+=' does not combine 'Bytes' and 'Str'",
        ),
        (
            "def run(data: bytes, text: str) -> None:\n    mut out = text\n    out += data\n",
            "Type mismatch: '+=' does not combine 'Str' and 'Bytes'",
        ),
        (
            "const HEAD: FrozenBytes = b\"ab\"\nconst MIXED: FrozenBytes = HEAD + \"cd\"\n",
            "Type mismatch: '+' does not combine 'FrozenBytes' and 'FrozenStr'",
        ),
    ];
    for (source, message) in cases {
        let refused = refusals(source)?;
        let [(found, hints)] = refused.as_slice() else {
            return Err(format!("expected one refusal of:\n{source}\nfound {refused:?}").into());
        };
        assert_eq!(found, message, "{source}");
        assert!(
            hints
                .iter()
                .any(|hint| hint.contains(".encode()") && hint.contains(".decode()")),
            "{source}: {hints:?}"
        );
    }
    let other = refusals("def run(data: bytes) -> None:\n    joined = data + 1\n")?;
    let messages: Vec<&str> = other.iter().map(|(message, _)| message.as_str()).collect();
    assert_eq!(messages, ["Type mismatch: expected 'bytes', found 'Bytes + Int'"]);
    Ok(())
}
