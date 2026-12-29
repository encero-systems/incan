//! Prepare the Incan-owned logical and stored executable models once per compiler generation.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use incan_crumb_codec::crumb::columns::Budget;
use incan_crumb_codec::crumb::hash::{Node, hex_string, selector_spelling};
use incan_crumb_codec::crumb::row_items::Closures;
use incan_crumb_codec::crumb::rows::{Meta, Stored, admit, parse_type};
use incan_publication_codec::{Description, Metadata};
use sha2::{Digest, Sha256};

use super::super::{ExecutableRepresentationError, malformed};

/// One declared child edge, bound by both its stored selector and logical target type.
pub(super) struct Field {
    pub name: String,
    pub identity: Vec<u8>,
    pub storage: String,
    pub canonical: bool,
}

/// An enum alternative has its own fixed member identities.
pub(super) struct Variant {
    pub name: String,
    pub identity: Vec<u8>,
    pub fields: Vec<Field>,
    pub tuple: bool,
}

/// A logical checked nominal type, before its edges become pool-slot references.
pub(super) struct Nominal {
    pub fields: Vec<Field>,
    pub variants: HashMap<String, Variant>,
    pub by_identity: HashMap<Vec<u8>, String>,
    pub tuple: bool,
}

/// One distinct declared storage type and the exact physical pool model that stores its nodes.
pub(super) struct Storage {
    pub node: Node,
    pub key: Vec<u8>,
    pub slot: usize,
    pub arguments: Vec<String>,
}

/// Immutable declaration ownership and item closure caching for this compiler generation only.
pub(super) struct Models {
    pub dictionary: Vec<Stored>,
    pub closures: Closures,
    pub nominal: HashMap<String, Nominal>,
    pub storage: BTreeMap<String, Storage>,
    pub by_key: HashMap<Vec<u8>, String>,
    pub digest: [u8; 32],
}

static MODELS: LazyLock<Result<Models, ExecutableRepresentationError>> = LazyLock::new(prepare);

/// Borrow the one admitted declaration roster, preserving a preparation failure for every subsequent caller.
pub(super) fn models() -> Result<&'static Models, ExecutableRepresentationError> {
    MODELS.as_ref().map_err(Clone::clone)
}

/// The same independent allowance used by the retired executable metadata table.
pub(super) fn budget() -> Budget {
    Budget::new(1_073_741_824, 16_777_216, 512)
}

/// Move declaration metadata from the existing Incan ABI into the native Crumb schema reader.
fn metadata(value: Metadata) -> Meta {
    match value {
        Metadata::Null => Meta::Null,
        Metadata::Boolean(flag) => Meta::Boolean(flag),
        Metadata::Integer(number) => Meta::Integer(number),
        Metadata::Text(text) => Meta::Text(text),
        Metadata::Binary(bytes) => Meta::Binary(bytes),
        Metadata::Symbol(name) => Meta::Symbol(name),
        Metadata::List(items) => Meta::List(items.into_iter().map(metadata).collect()),
        Metadata::Map(items) => Meta::Map(items.into_iter().map(|item| (item.key, metadata(item.value))).collect()),
    }
}

/// Require one named schema member; checked values never use this metadata map as storage.
fn member<'a>(value: &'a Meta, key: &str) -> Result<&'a Meta, ExecutableRepresentationError> {
    if let Meta::Map(items) = value
        && let Some((_, value)) = items.iter().find(|(name, _)| name == key)
    {
        return Ok(value);
    }
    Err(malformed(format!("checked executable declaration is missing {key}")))
}

/// Borrow schema text without allocating a second copy of the complete declaration.
fn text(value: &Meta) -> Result<&str, ExecutableRepresentationError> {
    match value {
        Meta::Text(text) => Ok(text),
        _ => Err(malformed("expected checked declaration text")),
    }
}

/// Borrow the finite schema member list during one generation's preparation.
fn list(value: &Meta) -> Result<&[Meta], ExecutableRepresentationError> {
    match value {
        Meta::List(items) => Ok(items),
        _ => Err(malformed("expected checked declaration list")),
    }
}

/// Copy only the stable member selector needed after the temporary declaration metadata is released.
fn binary(value: &Meta) -> Result<Vec<u8>, ExecutableRepresentationError> {
    match value {
        Meta::Binary(bytes) => Ok(bytes.clone()),
        _ => Err(malformed("expected checked declaration identity")),
    }
}

/// Retain the checked boundary's field names for serde binding and its fixed selectors for stored values.
fn fields(value: &Meta) -> Result<Vec<Field>, ExecutableRepresentationError> {
    list(member(value, "fields")?)?
        .iter()
        .map(|field| {
            Ok(Field {
                name: text(member(field, "name")?)?.to_owned(),
                identity: binary(member(field, "id")?)?,
                storage: text(member(field, "type")?)?.to_owned(),
                canonical: matches!(member(field, "canonical")?, Meta::Boolean(true)),
            })
        })
        .collect()
}

/// Name the compiler's declared storage type in exactly the canonical spelling the Incan factory uses.
pub(super) fn spelling(node: &Node) -> Result<String, ExecutableRepresentationError> {
    selector_spelling(node).ok_or_else(|| malformed("unsupported checked pool storage type"))
}

/// Discover each distinct field and container type once, without traversing any checked payload.
fn collect(node: Node, types: &mut BTreeMap<String, Node>) -> Result<(), ExecutableRepresentationError> {
    let name = spelling(&node)?;
    if types.contains_key(&name) {
        return Ok(());
    }
    if let Node::Container(_, children) = &node {
        for child in children {
            collect(child.clone(), types)?;
        }
    }
    types.insert(name, node);
    Ok(())
}

/// Admit an Incan-authored description with the standard native Crumb schema parser.
fn stored(description: Description, budget: &mut Budget) -> Result<Stored, ExecutableRepresentationError> {
    admit(metadata(description.metadata), false, &[], budget).map_err(malformed)
}

/// Bind all native checked types to their fixed typed-pool models. No model is inferred from a payload.
fn prepare() -> Result<Models, ExecutableRepresentationError> {
    let mut budget = budget();
    let mut nominal = HashMap::new();
    let mut types = BTreeMap::new();
    let mut hash = Sha256::new_with_prefix(b"compiler.library.typed-pool-roster/1\0");
    for description in incan_publication_codec::checked_logical_descriptions() {
        let entry = stored(description, &mut budget)?;
        hash.update(&entry.key);
        hash.update(&entry.digest);
        let name = spelling(&entry.selector)?;
        collect(entry.selector, &mut types)?;
        let (fields, variants) = if entry.record {
            (fields(&entry.metadata)?, HashMap::new())
        } else {
            let mut variants = HashMap::new();
            for variant in list(member(&entry.metadata, "variants")?)? {
                let name = serde_name(&name, text(member(variant, "name")?)?);
                let variant_fields = fields(variant)?;
                let tuple = is_tuple(&variant_fields);
                let value = Variant {
                    tuple,
                    identity: binary(member(variant, "id")?)?,
                    fields: variant_fields,
                    name: name.clone(),
                };
                if variants.insert(name, value).is_some() {
                    return Err(malformed("duplicate checked alternative"));
                }
            }
            (vec![], variants)
        };
        for field in fields
            .iter()
            .chain(variants.values().flat_map(|variant| &variant.fields))
        {
            collect(parse_type(&field.storage, &mut budget).map_err(malformed)?, &mut types)?;
        }
        let by_identity = variants
            .values()
            .map(|variant| (variant.identity.clone(), variant.name.clone()))
            .collect();
        let tuple = is_tuple(&fields);
        if nominal
            .insert(
                name,
                Nominal {
                    fields,
                    variants,
                    by_identity,
                    tuple,
                },
            )
            .is_some()
        {
            return Err(malformed("duplicate checked nominal"));
        }
    }
    for kind in ["index", "declaration", "body", "catalog", "module"] {
        let root = incan_publication_codec::checked_pool_root(&kind.to_owned()).map_err(malformed)?;
        collect(parse_type(&root, &mut budget).map_err(malformed)?, &mut types)?;
    }
    let mut dictionary = incan_publication_codec::checked_pool_descriptions()
        .map_err(malformed)?
        .into_iter()
        .map(|description| stored(description, &mut budget))
        .collect::<Result<Vec<_>, _>>()?;
    dictionary.sort_unstable_by(|left, right| left.key.cmp(&right.key));
    if dictionary.windows(2).any(|pair| pair[0].key == pair[1].key) {
        return Err(malformed("checked pool selector collision"));
    }
    for entry in &dictionary {
        hash.update(&entry.key);
        hash.update(&entry.digest);
    }
    let mut storage = BTreeMap::new();
    let mut by_key = HashMap::new();
    for (name, node) in types {
        let key = incan_publication_codec::checked_pool_identity(&name);
        let slot = dictionary
            .binary_search_by(|entry| entry.key.cmp(&key))
            .map_err(|_| malformed(format!("missing typed pool for {name} ({})", hex_string(&key))))?;
        if by_key.insert(key.clone(), name.clone()).is_some() {
            return Err(malformed("checked pool selector collision"));
        }
        let arguments = match &node {
            Node::Container(_, items) => items.iter().map(spelling).collect::<Result<Vec<_>, _>>()?,
            _ => vec![],
        };
        storage.insert(
            name,
            Storage {
                node,
                key,
                slot,
                arguments,
            },
        );
    }
    Ok(Models {
        dictionary,
        closures: Closures::default(),
        nominal,
        storage,
        by_key,
        digest: hash.finalize().into(),
    })
}

/// Positional checked wrappers retain their serde newtype/tuple ABI; named records retain their field binding.
fn is_tuple(fields: &[Field]) -> bool {
    !fields.is_empty()
        && fields
            .iter()
            .enumerate()
            .all(|(index, field)| field.name == format!("arg{index}"))
}

/// The identity enums explicitly retain their snake-case serde ABI, independent of graph declaration display names.
fn serde_name(storage: &str, name: &str) -> String {
    if matches!(storage, "enum@b3ba1ed741db" | "enum@ca6e161f17e2" | "enum@a9554703fa2e") {
        let mut output = String::new();
        for (index, letter) in name.chars().enumerate() {
            if letter.is_uppercase() && index != 0 {
                output.push('_');
            }
            output.extend(letter.to_lowercase());
        }
        return output;
    }
    if name == "ResolvedDeclarationOrder" {
        return "ResolvedFactory".to_owned();
    }
    name.to_owned()
}
