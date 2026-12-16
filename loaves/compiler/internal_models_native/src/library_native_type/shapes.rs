//! Typed preorder shapes whose depth and children are checked before type layout consumes them.

use incan_lang::interop::RustTypeShape;
use internal_models_bindings::Value;

use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_trait_implementation::{open_option, option};

pub(super) const LAYOUT: &str = "list<tuple<u8,option<string>,u32>>";
const MAX_DEPTH: usize = 128;

/// Project one native field or payload shape into a sequence of typed shape nodes.
pub(super) fn encode(shape: &RustTypeShape) -> Value {
    let mut nodes = Vec::new();
    push(shape, &mut nodes);
    Value::List(nodes)
}

/// Append the owning shape and its ordered children using the shared shape kinds.
fn push(shape: &RustTypeShape, nodes: &mut Vec<Value>) {
    use RustTypeShape as Kind;
    let (tag, name, first, second, children) = match shape {
        Kind::Never => (0, None, None, None, &[][..]),
        Kind::Bool => (1, None, None, None, &[][..]),
        Kind::Float => (2, None, None, None, &[][..]),
        Kind::Int => (3, None, None, None, &[][..]),
        Kind::Str => (4, None, None, None, &[][..]),
        Kind::Bytes => (5, None, None, None, &[][..]),
        Kind::Unit => (6, None, None, None, &[][..]),
        Kind::Option(inner) => (7, None, Some(inner.as_ref()), None, &[][..]),
        Kind::Result(ok, error) => (8, None, Some(ok.as_ref()), Some(error.as_ref()), &[][..]),
        Kind::Tuple(items) => (9, None, None, None, items.as_slice()),
        Kind::Ref(inner) => (10, None, Some(inner.as_ref()), None, &[][..]),
        Kind::RustPath { path, args } => (11, Some(path), None, None, args.as_slice()),
        Kind::TypeParam(name) => (12, Some(name), None, None, &[][..]),
        Kind::Unknown => (13, None, None, None, &[][..]),
    };
    let count = u64::from(first.is_some()) + u64::from(second.is_some()) + children.len() as u64;
    nodes.push(Value::Tuple(vec![
        unsigned(tag),
        option(name.cloned().map(Value::Text)),
        unsigned(count),
    ]));
    if let Some(first) = first {
        push(first, nodes);
    }
    if let Some(second) = second {
        push(second, nodes);
    }
    for child in children {
        push(child, nodes);
    }
}

/// Restore one selected shape and refuse unconsumed or malformed shape nodes.
pub(super) fn decode(value: Value) -> Result<RustTypeShape, String> {
    let Value::List(nodes) = value else {
        return Err("invalid stored Rust type shape".into());
    };
    let mut nodes = nodes.into_iter();
    let shape = take(&mut nodes, 0)?;
    if nodes.len() != 0 {
        return Err("stored Rust type shape has trailing nodes".into());
    }
    Ok(shape)
}

/// Check the shape kind's arity and optional owner spelling before descending into its own nodes.
fn take(nodes: &mut std::vec::IntoIter<Value>, depth: usize) -> Result<RustTypeShape, String> {
    use RustTypeShape as Kind;
    if depth >= MAX_DEPTH {
        return Err("stored Rust type shape exceeds its depth bound".into());
    }
    let Some(Value::Tuple(fields)) = nodes.next() else {
        return Err("stored Rust type shape is truncated".into());
    };
    let Ok([tag, name, count]) = <[Value; 3]>::try_from(fields) else {
        return Err("invalid Rust type shape node".into());
    };
    let name = match open_option(name)? {
        None => None,
        Some(Value::Text(name)) => Some(name),
        _ => return Err("invalid Rust type shape name".into()),
    };
    let tag = decode_unsigned(tag)?;
    let count = usize::try_from(decode_unsigned(count)?).map_err(|error| error.to_string())?;
    if count > nodes.len() {
        return Err("stored Rust type shape has truncated children".into());
    }
    let mut child = || take(nodes, depth + 1);
    Ok(match (tag, name, count) {
        (0, None, 0) => Kind::Never,
        (1, None, 0) => Kind::Bool,
        (2, None, 0) => Kind::Float,
        (3, None, 0) => Kind::Int,
        (4, None, 0) => Kind::Str,
        (5, None, 0) => Kind::Bytes,
        (6, None, 0) => Kind::Unit,
        (7, None, 1) => Kind::Option(Box::new(child()?)),
        (8, None, 2) => Kind::Result(Box::new(child()?), Box::new(child()?)),
        (9, None, count) => Kind::Tuple((0..count).map(|_| child()).collect::<Result<_, _>>()?),
        (10, None, 1) => Kind::Ref(Box::new(child()?)),
        (11, Some(path), count) => Kind::RustPath {
            path,
            args: (0..count).map(|_| child()).collect::<Result<_, _>>()?,
        },
        (12, Some(name), 0) => Kind::TypeParam(name),
        (13, None, 0) => Kind::Unknown,
        _ => return Err("invalid stored Rust type shape kind, name or arity".into()),
    })
}
