//! The grammar each checker record field's values follow, family by family; native objects never enter it.

use crate::call_artifact_codecs::call_artifact_codec;
pub use crate::checker_record_models::{CanonicalField, CodecFault};
use crate::checker_record_rust_calls::rust_artifact_end;
pub(crate) use crate::checker_record_types::{checked_type_end as type_end, parameters_end};
use crate::input_fields::{call_artifact_end, input_field_end};
use CodecFault::Malformed;
use incan_lang::lang::types::ownership::OWNERSHIP_MODES;

/// The complete checked identifier classification shared with native record restoration.
const IDENTIFIER_KINDS: [&str; 8] = [
    "value",
    "static",
    "type-name",
    "variant",
    "module",
    "rust-import",
    "rust-value",
    "trait",
];

/// Accept only a bounded unsigned canonical decimal spelling, including the one-byte zero.
pub fn decimal(text: &str) -> Result<i64, CodecFault> {
    crate::checker_record_types::canonical_decimal(text)
}

/// Decode an unsigned count for indexing retained fields.
pub(crate) fn number(s: &str) -> Result<usize, CodecFault> {
    usize::try_from(decimal(s)?).map_err(|_| Malformed)
}

/// Read the validated scope count or the validated binding ordinal for the record-wide range check.
pub fn allocated_scope_index(field: &CanonicalField) -> Result<i64, CodecFault> {
    let index = if field.family == "scope" { 0 } else { 1 };
    decimal(at(&field.values, index)?)
}

/// A normalized node root carries the full SHA-256 spelling, not a shortened hint or nonempty placeholder.
pub fn full_digest(value: &str) -> bool {
    value.chars().count() == 71
        && value
            .strip_prefix("sha256:")
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Get a borrowed token at a wire offset, retaining the schema's typed refusal on truncation.
pub(crate) fn at(values: &[String], index: usize) -> Result<&str, CodecFault> {
    values.get(index).map(String::as_str).ok_or(Malformed)
}

/// Read the optional diagnostic label and expectation after two counted note lists.
fn diagnostic_end(values: &[String]) -> Result<usize, CodecFault> {
    if values.len() < 7 || !matches!(values[0].as_str(), "error" | "syntax" | "type" | "warning" | "lint") {
        return Err(Malformed);
    }
    let mut end = 3;
    for _ in 0..2 {
        if end >= values.len() {
            return Err(Malformed);
        }
        end += 1 + number(&values[end])?;
        if end >= values.len() {
            return Err(Malformed);
        }
    }
    end += match values[end].as_str() {
        "primary-label" => 2,
        "no-primary-label" => 1,
        _ => return Err(Malformed),
    };
    end += match at(values, end)? {
        "expected-actual" => 3,
        "no-expected-actual" => 1,
        _ => return Err(Malformed),
    };
    let count = number(at(values, end)?)?;
    Ok(end + 1 + count * 2)
}

/// Whether a record value spells one of the prelude's ownership modes exactly.
fn names_ownership_mode(name: &str) -> bool {
    OWNERSHIP_MODES.iter().any(|mode| mode.as_str() == name)
}

/// The ownership modes whose names the owner's module declares for itself: at least one, each once, in vocabulary
/// order.
fn shadowed_modes_end(values: &[String]) -> Result<usize, CodecFault> {
    let mut modes = OWNERSHIP_MODES.iter();
    if values.is_empty() || !values.iter().all(|name| modes.any(|mode| mode.as_str() == name)) {
        return Err(Malformed);
    }
    Ok(values.len())
}

/// Explicit access modes, type component paths and stable source slots survive independently of source spelling.
fn ownership_end(v: &[String]) -> Result<usize, CodecFault> {
    if v.len() < 3 || v[0] != "1" {
        return Err(Malformed);
    }
    let count = number(&v[1])?;
    if count > v.len() {
        return Err(Malformed);
    }
    let mut end = 2;
    for _ in 0..count {
        if end + 3 >= v.len() || !names_ownership_mode(&v[end]) {
            return Err(Malformed);
        }
        if v[end + 1] != "result" {
            decimal(&v[end + 1])?;
        }
        let size = number(&v[end + 2])?;
        end += 3;
        if size > v.len() - end {
            return Err(Malformed);
        }
        for component in &v[end..end + size] {
            decimal(component)?;
        }
        end = type_end(v, end + size, 0)?;
    }
    match at(v, end)? {
        "none" if count == 0 => return Err(Malformed),
        "none" => return Ok(end + 1),
        "parameter" | "aggregate_parameter" => {
            decimal(at(v, end + 1)?)?;
            end += 2;
        }
        "receiver" | "aggregate_receiver" => end += 1,
        _ => return Err(Malformed),
    }
    let size = number(at(v, end)?)?;
    end += 1;
    if size > v.len() - end || v[end..end + size].iter().any(String::is_empty) {
        return Err(Malformed);
    }
    Ok(end + size)
}

/// A constructor's argument-to-field binding: its field count, its counted argument slots and its counted,
/// ascending defaulted slots, which together occupy every field once. A requirement names one checked field and
/// its owner.
fn constructor_field_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = &field.values;
    if field.node.is_empty() {
        return Err(Malformed);
    }
    if field.family == "requirement" {
        if field.selector != "constructor-field" || values.len() != 2 || values.iter().any(String::is_empty) {
            return Err(Malformed);
        }
        return Ok(2);
    }
    if field.selector != "field-binding" || values.len() < 3 {
        return Err(Malformed);
    }
    let counts = values
        .iter()
        .map(|value| number(value))
        .collect::<Result<Vec<_>, _>>()?;
    let defaults_at = counts[1] + 2;
    if defaults_at >= counts.len() || counts[defaults_at] != counts.len() - defaults_at - 1 {
        return Err(Malformed);
    }
    let defaulted = &counts[defaults_at + 1..];
    if defaulted.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(Malformed);
    }
    let mut slots: Vec<usize> = counts[2..defaults_at].iter().chain(defaulted).copied().collect();
    slots.sort_unstable();
    if !slots.iter().copied().eq(0..counts[0]) {
        return Err(Malformed);
    }
    Ok(values.len())
}

/// Accept the canonical root marker or at most 32 dot-separated canonical component indices.
fn validate_type_identity_path(path: &str) -> Result<(), CodecFault> {
    if path == "root" {
        return Ok(());
    }
    let components: Vec<&str> = path.split('.').collect();
    if components.len() > 32 {
        return Err(Malformed);
    }
    for component in components {
        decimal(component)?;
    }
    Ok(())
}

/// The profile defines each primitive field grammar; unknown selectors or extra primitives are unsupported.
pub fn validate_field(field: &CanonicalField) -> Result<(), CodecFault> {
    let end = field_end(field)?;
    if end != field.values.len() {
        return Err(Malformed);
    }
    Ok(())
}

/// Each family's values follow that family's grammar; return where it stops.
fn field_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    let unsupported = |name: &str| Err(CodecFault::Unsupported(name.to_owned()));
    match field.family.as_str() {
        "type" => {
            match selector {
                "expr" | "body-expr" | "assignment" | "destination" => {}
                "vocabulary-expr" | "nominal-callable" | "numeric-conversion" if node => {}
                _ => return unsupported(selector),
            }
            type_end(values, 0, 0)
        }
        "type-identity" => {
            if !node || values.len() != 1 || values[0].is_empty() {
                return Err(Malformed);
            }
            validate_type_identity_path(selector)?;
            Ok(1)
        }
        "identity-context" => identity_context_end(field),
        "binding-type" => binding_type_end(field),
        "mutation" => mutation_end(field),
        "input-call" | "input-local" | "input-flow" | "input-copy" => input_field_end(field),
        "ownership" => {
            if !node {
                return Err(Malformed);
            }
            match selector {
                "contract" => ownership_end(values),
                "shadowed" => shadowed_modes_end(values),
                _ => Err(Malformed),
            }
        }
        "signature" => signature_end(values, selector),
        "constructor" | "requirement" => constructor_field_end(field),
        "builtin" => match (selector, values) {
            ("call", [function]) if !function.is_empty() => Ok(1),
            ("method", [owner, method]) if !owner.is_empty() && !method.is_empty() => Ok(2),
            _ => Err(Malformed),
        },
        "scope" => scope_end(field),
        "binding" if values.len() == 2 => {
            if selector != "declaration" || !node || values[0].is_empty() || decimal(&values[1])? > 2047 {
                return Err(Malformed);
            }
            Ok(2)
        }
        "binding" | "reference" | "write" | "default" => {
            if values.len() != 1 || values[0].is_empty() {
                return Err(Malformed);
            }
            Ok(1)
        }
        "return-value" => match (selector, values) {
            ("name", [name]) if node && !name.is_empty() => Ok(1),
            ("expression", [present]) if node && present == "true" => Ok(1),
            _ => Err(Malformed),
        },
        "parameter" => type_end(values, 0, 0),
        "identifier" if selector == "namespace" => match values {
            [kind] if node && matches!(kind.as_str(), "module" | "rust-import") => Ok(1),
            _ => Err(Malformed),
        },
        "identifier" => {
            if selector != "kind" || values.len() != 1 || !IDENTIFIER_KINDS.contains(&values[0].as_str()) {
                return unsupported("identifier");
            }
            Ok(1)
        }
        "artifact-protocol" => artifact_protocol_end(field),
        "artifact-call" => call_artifact_field_end(field),
        "target" => {
            if selector != "source" || values.len() < 2 {
                return Err(Malformed);
            }
            Ok(values.len())
        }
        "status" => status_end(field),
        "effect" => {
            if node || selector.is_empty() || values != ["checked"] {
                return Err(Malformed);
            }
            Ok(1)
        }
        "native-call" | "native-read" | "native-value" => native_field_end(field),
        "final-type" => match selector {
            "empty" if values == ["true"] => Ok(1),
            "expression" => type_end(values, 0, 0),
            "binding" if node => type_end(values, 0, 0),
            _ => Err(Malformed),
        },
        "diagnostic" => diagnostic_end(values),
        "artifact-rust" => rust_artifact_end(field),
        family => unsupported(family),
    }
}

/// Validate the native call, read, and value variants of the checker field profile.
fn native_field_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    match field.family.as_str() {
        "native-call" => match selector {
            "argument-type" | "result-type" if node => type_end(values, 0, 0),
            "empty" if !node && values == ["true"] => Ok(1),
            _ => Err(CodecFault::Unsupported("native-call".to_owned())),
        },
        "native-read" if !node && !selector.is_empty() => match values {
            [outcome] if matches!(outcome.as_str(), "absent" | "projection") => Ok(1),
            [outcome, kind, identity, _]
                if outcome == "declaration"
                    && crate::library_declaration_rows::LIBRARY_DECLARATION_KINDS
                        .iter()
                        .any(|known| known.name() == kind)
                    && !identity.is_empty() =>
            {
                Ok(4)
            }
            _ => Err(Malformed),
        },
        "native-value" => {
            if !node || selector != "type" || values.len() < 2 || values[0].is_empty() {
                return Err(Malformed);
            }
            type_end(values, 1, 0)
        }
        family => Err(CodecFault::Unsupported(family.to_owned())),
    }
}

/// An identity context: its owner, name, decimal ordinal, member kind and member at a node.
fn identity_context_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    if !node
        || selector != "reference"
        || values.len() != 5
        || values[0].is_empty()
        || values[1].is_empty()
        || !matches!(values[3].as_str(), "field" | "method" | "property" | "variant")
        || values[4].is_empty()
    {
        return Err(Malformed);
    }
    decimal(&values[2])?;
    Ok(5)
}

/// A node binding's checked type, or a parameter's recorded requirement or its absence.
fn binding_type_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    if !node || values.is_empty() || values[0].is_empty() {
        return Err(Malformed);
    }
    match selector {
        "body" => type_end(values, 1, 0),
        "parameter-requirement" => match at(values, 1)? {
            "none" => Ok(2),
            "some" => type_end(values, 2, 0),
            _ => Err(Malformed),
        },
        _ => Err(CodecFault::Unsupported(selector.to_owned())),
    }
}

/// A node's call artifact, read by the codec its selector names.
fn call_artifact_field_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    if !node {
        return Err(Malformed);
    }
    match call_artifact_codec(selector) {
        Some(codec) => call_artifact_end(codec, values),
        None => Err(CodecFault::Unsupported(selector.to_owned())),
    }
}

/// A refused or pending record status, `true` or `false`, away from any node.
fn status_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    let node = !field.node.is_empty();
    if node || !matches!(selector, "refused" | "pending") || values.len() != 1 {
        return Err(Malformed);
    }
    if !matches!(values[0].as_str(), "true" | "false") {
        return Err(Malformed);
    }
    Ok(1)
}

/// Signatures: a declaration's flag, parameters and result type; a call's parameters; or a counted list of types,
/// its monomorphs or type arguments.
fn signature_end(values: &[String], selector: &str) -> Result<usize, CodecFault> {
    match selector {
        "declaration" => {
            if values.is_empty() || !matches!(values[0].as_str(), "true" | "false") {
                return Err(Malformed);
            }
            let end = parameters_end(values, 1, 0)?;
            type_end(values, end, 0)
        }
        "call" | "body-call" => parameters_end(values, 0, 0),
        "monomorphs" | "type-arguments" | "membership-operands" => {
            if values.is_empty() {
                return Err(Malformed);
            }
            let count = number(&values[0])?;
            if count > values.len() {
                return Err(Malformed);
            }
            let mut end = 1;
            for _ in 0..count {
                end = type_end(values, end, 0)?;
            }
            Ok(end)
        }
        _ => Err(CodecFault::Unsupported(selector.to_owned())),
    }
}

/// Read past `none`, or past `some` and one value that `present` accepts.
fn optional_end(values: &[String], index: usize, present: impl Fn(&str) -> bool) -> Result<usize, CodecFault> {
    match at(values, index)? {
        "none" => Ok(index + 1),
        "some" if present(at(values, index + 1)?) => Ok(index + 2),
        _ => Err(Malformed),
    }
}

/// An owner's counted forwards: each passes a named parameter on to a callee's, directly or through a local.
fn mutation_forwards_end(values: &[String]) -> Result<usize, CodecFault> {
    let named = |value: &str| !value.is_empty();
    if !named(at(values, 0)?) {
        return Err(Malformed);
    }
    let count = number(at(values, 1)?)?;
    if count == 0 || count > values.len() {
        return Err(Malformed);
    }
    let mut end = 2;
    for _ in 0..count {
        for part in 0..3 {
            if !named(at(values, end + part)?) {
                return Err(Malformed);
            }
        }
        end = optional_end(values, end + 3, named)?;
    }
    Ok(end)
}

/// The markers of the callables a body names: each callable's marked parameters by position and name. A parameter
/// known only by its type has no name.
fn mutation_marked_callees_end(values: &[String]) -> Result<usize, CodecFault> {
    let mut end = 1;
    let callees = number(at(values, 0)?)?;
    if callees == 0 || callees > values.len() {
        return Err(Malformed);
    }
    for _ in 0..callees {
        let parameters = number(at(values, end + 1)?)?;
        if at(values, end)?.is_empty() || parameters == 0 || parameters > values.len() {
            return Err(Malformed);
        }
        end += 2;
        let mut previous = None;
        for _ in 0..parameters {
            let position = number(at(values, end)?)?;
            at(values, end + 1)?;
            if previous.is_some_and(|previous| position <= previous) {
                return Err(Malformed);
            }
            previous = Some(position);
            end += 2;
        }
    }
    Ok(end)
}

/// One undecided argument for a `mut` parameter: its callee, the parameter's name and position, the place it comes
/// from, the type that cannot be copied, whether it borrows a native field and the local it was called through. The
/// parameter of a callable known only by its type has no name.
fn mutation_argument_end(values: &[String]) -> Result<usize, CodecFault> {
    let named = |value: &str| !value.is_empty();
    let flag = |value: &str| matches!(value, "true" | "false");
    let mut end = optional_end(values, 0, named)?;
    if !named(at(values, end)?) || decimal(at(values, end + 2)?)? == 0 {
        return Err(Malformed);
    }
    end += 3;
    end = match at(values, end)? {
        "temporary" | "element" | "static" => end + 1,
        "mutable" | "immutable" => optional_end(values, end + 1, named)?,
        "captured" if named(at(values, end + 1)?) => end + 2,
        "loop-variable" if named(at(values, end + 1)?) && flag(at(values, end + 2)?) => end + 3,
        _ => return Err(Malformed),
    };
    end = optional_end(values, end, named)?;
    if !flag(at(values, end)?) {
        return Err(Malformed);
    }
    optional_end(values, end + 1, named)
}

/// What a node changes: `reassigned` is just `true`; `changed` counts the names it changes, strictly sorted;
/// `forwards` and `argument:` keep what only the module's effects decide, and `marked-callees` which arguments a
/// callee can change.
fn mutation_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    if field.node.is_empty() {
        return Err(Malformed);
    }
    match field.selector.as_str() {
        "reassigned" => {
            if values != ["true"] {
                return Err(Malformed);
            }
            Ok(1)
        }
        "changed" => {
            if values.len() < 2 || values[0].is_empty() {
                return Err(Malformed);
            }
            if number(&values[1])? != values.len() - 2 {
                return Err(Malformed);
            }
            let mut previous = "";
            for name in &values[2..] {
                if name.as_str() <= previous {
                    return Err(Malformed);
                }
                previous = name;
            }
            Ok(values.len())
        }
        "forwards" => mutation_forwards_end(values),
        "marked-callees" => mutation_marked_callees_end(values),
        selector => match selector.strip_prefix("argument:") {
            Some(order) if order.len() == 8 && order.bytes().all(|byte| byte.is_ascii_digit()) => {
                mutation_argument_end(values)
            }
            _ => Err(Malformed),
        },
    }
}

/// One allocation inventory: each scope's parent ordinal, never later than itself, and its kind.
fn scope_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    if !field.node.is_empty() || field.selector != "allocation" || values.is_empty() {
        return Err(Malformed);
    }
    let count = number(&values[0])?;
    if count > 2047 || values.len() != 1 + count * 2 {
        return Err(Malformed);
    }
    for index in 0..count {
        if number(&values[1 + index * 2])? > index || !matches!(values[2 + index * 2].as_str(), "block" | "function") {
            return Err(Malformed);
        }
    }
    Ok(values.len())
}

/// Generated protocol artifact rows retain one checked receiver identity at its source node.
fn artifact_protocol_end(field: &CanonicalField) -> Result<usize, CodecFault> {
    let values = field.values.as_slice();
    let selector = field.selector.as_str();
    if field.node.is_empty() || values.len() != 1 {
        return Err(Malformed);
    }
    if selector == "body_ir_truthiness_receivers" && values[0].is_empty() {
        return Err(Malformed);
    }
    if matches!(
        selector,
        "item_taking_iterations" | "in_place_match_scrutinees" | "loan_free_scrutinees"
    ) && values != ["true"]
    {
        return Err(Malformed);
    }
    if selector == "comprehension_source_consumption" && !matches!(values[0].as_str(), "true" | "false") {
        return Err(Malformed);
    }
    if !matches!(
        selector,
        "body_ir_truthiness_receivers"
            | "comprehension_source_consumption"
            | "item_taking_iterations"
            | "in_place_match_scrutinees"
            | "loan_free_scrutinees"
    ) {
        return Err(CodecFault::Unsupported(selector.to_owned()));
    }
    Ok(1)
}
