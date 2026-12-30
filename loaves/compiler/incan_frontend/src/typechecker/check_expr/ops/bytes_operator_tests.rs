//! `bytes` follows `str` form for form: two bytes values compare and test membership as two texts do, owned and
//! frozen in any combination, and `len()` is a method. What `str` refuses, `bytes` refuses: bytes beside text with the
//! remedy of encoding or decoding, a single-element probe, `*`, and `is_empty()` on the runtime type.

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

/// Every comparison and both memberships take owned bytes, frozen bytes and a bytes literal in any combination, and
/// `len()` gives an `int`.
#[test]
fn bytes_compare_and_contain_in_every_owned_and_frozen_combination() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const RAW: FrozenBytes = b\"abc\"\n\n\
                  def compare(data: bytes, other: bytes) -> list[bool]:\n    \
                  return [data == other, data != RAW, RAW == data, data < RAW, RAW <= data, data > b\"a\", \
                  b\"a\" >= data, RAW == RAW]\n\n\
                  def contain(data: bytes) -> list[bool]:\n    \
                  return [b\"b\" in data, RAW in data, b\"a\" in RAW, data not in RAW, RAW not in RAW]\n\n\
                  def measure(data: bytes) -> int:\n    count: int = data.len()\n    return count + len(data)\n";
    assert_eq!(refusals(source)?, Vec::new());
    Ok(())
}

/// Bytes beside text, compared or tested for membership in either order, is refused once with the encode-or-decode
/// remedy, as `+` is.
#[test]
fn bytes_beside_text_is_refused_in_comparisons_and_membership() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "data == \"ab\"",
            "Type mismatch: '==' does not combine 'Bytes' and 'Str'",
        ),
        ("\"ab\" < data", "Type mismatch: '<' does not combine 'Str' and 'Bytes'"),
        (
            "data != RAW_TEXT",
            "Type mismatch: '!=' does not combine 'Bytes' and 'FrozenStr'",
        ),
        (
            "\"a\" in data",
            "Type mismatch: 'in' does not combine 'Str' and 'Bytes'",
        ),
        (
            "data not in \"abc\"",
            "Type mismatch: 'not in' does not combine 'Bytes' and 'Str'",
        ),
    ];
    for (expression, message) in cases {
        let source =
            format!("const RAW_TEXT: FrozenStr = \"ab\"\n\ndef run(data: bytes) -> bool:\n    return {expression}\n");
        let refused = refusals(&source)?;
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
    Ok(())
}

/// What `str` refuses, `bytes` refuses with the same message: an integer probe (text has no single-element probe
/// either), repetition with `*`, and `is_empty()`, which only the frozen form has.
#[test]
fn bytes_refuses_the_forms_text_refuses() -> Result<(), Box<dyn std::error::Error>> {
    let refused = |declaration: &str, expression: &str| -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let source = format!("def run({declaration}) -> None:\n    value = {expression}\n");
        Ok(refusals(&source)?.into_iter().map(|(message, _)| message).collect())
    };
    let pairs = [
        ("97 in data", "1 in text", "'Int in Bytes'", "'Int in Str'"),
        ("data * 2", "text * 2", "'Bytes * Int'", "'Str * Int'"),
        ("data.is_empty()", "text.is_empty()", "'Bytes'", "'Str'"),
    ];
    for (bytes_form, text_form, bytes_found, text_found) in pairs {
        let bytes_messages = refused("data: bytes", bytes_form)?;
        let text_messages = refused("text: str", text_form)?;
        let [bytes_message] = bytes_messages.as_slice() else {
            return Err(format!("{bytes_form}: {bytes_messages:?}").into());
        };
        let [text_message] = text_messages.as_slice() else {
            return Err(format!("{text_form}: {text_messages:?}").into());
        };
        assert!(bytes_message.contains(bytes_found), "{bytes_message}");
        assert_eq!(
            &bytes_message.replace(bytes_found, text_found),
            text_message,
            "{bytes_form}"
        );
    }
    assert_eq!(
        refused("data: bytes", "data.len(1)")?,
        ["bytes.len() expects 0 argument(s), got 1"]
    );
    Ok(())
}
