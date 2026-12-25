//! Versioned native symbol names and the field encoding used by checked declaration records.
//!
//! The native projection describes a stable declaration. The checker still resolves references against its own
//! declaration records, which also retain authored coordinates.

use std::fmt;

use crate::{
    CanonicalSymbolId, HirSourceSpan, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use crate::stable_identity::package_path::{PackageDeclarationPath, PackagePathStep};
use crate::stable_identity::{DeclarationSignature, StableDeclarationId, StableDeclarationLocation};

/// Logical projection format for position-independent Incan names.
pub const INCAN_SYMBOL_PROJECTION_VERSION: &str = "incan-v3";

/// Rust-identifier-safe carrier prefix for the versioned hexadecimal payload.
pub const INCAN_SYMBOL_RUST_PREFIX: &str = "__incan_v3_";

const CHECKED_IDENTITY_PREFIX: &str = "incan-declaration/1:";

/// Failure to decode a malformed or unsupported Incan symbol payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmittedSymbolDecodeError {
    /// The marker names a projection version this compiler does not understand.
    UnsupportedVersion(String),
    /// The encoded payload is not well-formed lower-case hexadecimal.
    InvalidHex,
    /// A required field or variant tag is missing or invalid.
    InvalidPayload(&'static str),
    /// A length or integer in the payload does not fit on this host.
    IntegerOverflow,
    /// A string field is not valid UTF-8.
    InvalidUtf8,
    /// Bytes remained after the complete canonical identity was decoded.
    TrailingPayload,
}

impl fmt::Display for EmittedSymbolDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => write!(f, "unsupported Incan emitted-symbol version `{version}`"),
            Self::InvalidHex => f.write_str("invalid hexadecimal Incan emitted-symbol payload"),
            Self::InvalidPayload(field) => write!(f, "invalid Incan emitted-symbol payload field `{field}`"),
            Self::IntegerOverflow => f.write_str("Incan emitted-symbol integer does not fit on this host"),
            Self::InvalidUtf8 => f.write_str("Incan emitted-symbol string is not valid UTF-8"),
            Self::TrailingPayload => f.write_str("Incan emitted-symbol payload has trailing bytes"),
        }
    }
}

impl std::error::Error for EmittedSymbolDecodeError {}

/// Encode a stable declaration and its checked owners, outermost first.
pub fn encode_emitted_symbol(identity: &StableDeclarationId) -> String {
    let mut owners = Vec::new();
    let mut outermost = identity;
    while let StableDeclarationLocation::Nested { owner, binding_ordinal } = &outermost.location {
        owners.push((outermost, *binding_ordinal));
        outermost = owner;
    }
    let mut payload = Vec::new();
    write_usize(&mut payload, owners.len());
    encode_component(&mut payload, outermost);
    for (component, ordinal) in owners.into_iter().rev() {
        write_u64(&mut payload, u64::from(ordinal));
        encode_component(&mut payload, component);
    }
    format!("{INCAN_SYMBOL_RUST_PREFIX}{}", hex::encode(payload))
}

/// Encode the part of a stable declaration owned by one declaration record.
fn encode_component(payload: &mut Vec<u8>, identity: &StableDeclarationId) {
    payload.push(namespace_tag(identity.namespace));
    encode_origin(payload, &identity.origin);
    write_string(payload, &identity.declaration_name);
    encode_kind(payload, &identity.kind);
    match &identity.signature {
        Some(signature) => {
            payload.push(1);
            write_string(payload, signature.as_str());
        }
        None => payload.push(0),
    }
}

/// Decode the native spelling without assigning it any authored source position.
pub fn decode_emitted_symbol(identifier: &str) -> Result<Option<StableDeclarationId>, EmittedSymbolDecodeError> {
    let Some(hex) = identifier.strip_prefix(INCAN_SYMBOL_RUST_PREFIX) else {
        if let Some(version) = identifier.strip_prefix("__incan_v") {
            let version = version.split('_').next().unwrap_or(version);
            return Err(EmittedSymbolDecodeError::UnsupportedVersion(format!(
                "incan-v{version}"
            )));
        }
        return Ok(None);
    };
    let bytes = payload_bytes(hex)?;
    let mut reader = PayloadReader::new(&bytes);
    let count = reader.usize("owner_count")?;
    // Even the shortest valid component occupies more than one byte. Reject an unbounded allocation or loop.
    if count > reader.remaining().len() / 8 {
        return Err(EmittedSymbolDecodeError::InvalidPayload("owner_count"));
    }
    let mut identity = decode_component(&mut reader, StableDeclarationLocation::ModuleLevel)?;
    for _ in 0..count {
        let binding_ordinal =
            u32::try_from(reader.u64("binding_ordinal")?).map_err(|_| EmittedSymbolDecodeError::IntegerOverflow)?;
        let location = StableDeclarationLocation::Nested {
            owner: Box::new(identity),
            binding_ordinal,
        };
        identity = decode_component(&mut reader, location)?;
    }
    if !reader.remaining().is_empty() {
        return Err(EmittedSymbolDecodeError::TrailingPayload);
    }
    Ok(Some(identity))
}

/// Decode one declaration in the owner's lexical chain, including its checked overload discriminator.
fn decode_component(
    reader: &mut PayloadReader<'_>,
    location: StableDeclarationLocation,
) -> Result<StableDeclarationId, EmittedSymbolDecodeError> {
    let namespace = decode_namespace(reader.byte("namespace")?)?;
    let origin = decode_origin(reader)?;
    let declaration_name = reader.string("declaration_name")?;
    let kind = decode_kind(reader)?;
    let signature = match reader.byte("signature_presence")? {
        0 => None,
        1 => Some(DeclarationSignature::from_wire(reader.string("signature")?)),
        _ => return Err(EmittedSymbolDecodeError::InvalidPayload("signature_presence")),
    };
    Ok(StableDeclarationId {
        namespace,
        origin,
        declaration_name,
        kind,
        location,
        signature,
    })
}

/// Recover a native declaration from one exact identifier component of a demangled symbol.
pub fn decode_incan_identity_from_demangled_symbol(
    demangled: &str,
) -> Result<Option<StableDeclarationId>, EmittedSymbolDecodeError> {
    let candidate = demangled
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .find(|component| component.starts_with("__incan_v"));
    candidate.map_or(Ok(None), decode_emitted_symbol)
}

/// Carry a positioned declaration in a checked record field whose schema stores that field as text.
pub fn encode_checked_declaration_identity(identity: &CanonicalSymbolId) -> String {
    format!(
        "{CHECKED_IDENTITY_PREFIX}{}",
        hex::encode(encode_checked_declaration_bytes(identity))
    )
}

/// Key a checked metadata property using the spelling shipped for callable outcomes and default documentation.
/// Existing Loaves use these prefixes as Crumb property names. Native symbols have their own projection.
pub fn encode_checked_declaration_property(identity: &CanonicalSymbolId) -> String {
    let prefix = if identity.declaration_span.expansion.is_some() {
        "__incan_v2_"
    } else {
        "__incan_v1_"
    };
    format!("{prefix}{}", hex::encode(encode_checked_declaration_bytes(identity)))
}

/// Encode the complete checked declaration identity for a binary field using the same domain as the text form.
pub fn encode_checked_declaration_bytes(identity: &CanonicalSymbolId) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(namespace_tag(identity.namespace));
    encode_origin(&mut payload, &identity.origin);
    write_string(&mut payload, &identity.declaration_name);
    encode_kind(&mut payload, &identity.kind);
    match identity.scope_discriminant {
        Some(ScopeDiscriminant(scope)) => {
            payload.push(1);
            write_usize(&mut payload, scope);
        }
        None => payload.push(0),
    }
    write_usize(&mut payload, identity.declaration_span.start);
    write_usize(&mut payload, identity.declaration_span.end);
    if let Some(expansion) = identity.declaration_span.expansion {
        payload.extend_from_slice(&expansion);
    }
    payload
}

/// Read the checked declaration record's own provenance. Native names cannot supply that provenance.
pub fn decode_checked_declaration_identity(field: &str) -> Result<Option<CanonicalSymbolId>, EmittedSymbolDecodeError> {
    let Some(hex) = field.strip_prefix(CHECKED_IDENTITY_PREFIX) else {
        return Ok(None);
    };
    let bytes = payload_bytes(hex)?;
    decode_checked_declaration_bytes(&bytes).map(Some)
}

/// Read one exact binary checked declaration identity and its authored provenance.
pub fn decode_checked_declaration_bytes(bytes: &[u8]) -> Result<CanonicalSymbolId, EmittedSymbolDecodeError> {
    let mut reader = PayloadReader::new(bytes);
    let namespace = decode_namespace(reader.byte("namespace")?)?;
    let origin = decode_origin(&mut reader)?;
    let declaration_name = reader.string("declaration_name")?;
    let kind = decode_kind(&mut reader)?;
    let scope_discriminant = match reader.byte("scope_presence")? {
        0 => None,
        1 => Some(ScopeDiscriminant(reader.usize("scope_discriminant")?)),
        _ => return Err(EmittedSymbolDecodeError::InvalidPayload("scope_presence")),
    };
    let mut declaration_span = HirSourceSpan::new(
        reader.usize("declaration_span.start")?,
        reader.usize("declaration_span.end")?,
    );
    if !reader.remaining().is_empty() {
        let expansion = reader
            .take(32, "declaration_span.expansion")?
            .try_into()
            .map_err(|_| EmittedSymbolDecodeError::InvalidPayload("declaration_span.expansion"))?;
        declaration_span = declaration_span.with_expansion(Some(expansion));
    }
    if !reader.remaining().is_empty() {
        return Err(EmittedSymbolDecodeError::TrailingPayload);
    }
    Ok(CanonicalSymbolId {
        namespace,
        origin,
        declaration_name,
        kind,
        scope_discriminant,
        declaration_span,
    })
}

/// Encode a package declaration path for a binary field: its top-level declaration as its library's declaration row is
/// keyed, then each named member step below it. The bytes hold no span and no ordinal.
pub fn encode_package_path_bytes(path: &PackageDeclarationPath) -> Vec<u8> {
    let mut payload = Vec::new();
    encode_component(&mut payload, path.declaration());
    write_usize(&mut payload, path.steps().len());
    for step in path.steps() {
        payload.push(namespace_tag(step.namespace));
        write_string(&mut payload, &step.name);
        encode_kind(&mut payload, &step.kind);
        match &step.signature {
            Some(signature) => {
                payload.push(1);
                write_string(&mut payload, signature.as_str());
            }
            None => payload.push(0),
        }
        payload.push(u8::from(step.generated));
    }
    payload
}

/// Read one package declaration path written by [`encode_package_path_bytes`].
pub fn decode_package_path_bytes(bytes: &[u8]) -> Result<PackageDeclarationPath, EmittedSymbolDecodeError> {
    let mut reader = PayloadReader::new(bytes);
    let declaration = decode_component(&mut reader, StableDeclarationLocation::ModuleLevel)?;
    let count = reader.usize("step_count")?;
    // Every step occupies more than one byte. Reject an unbounded allocation or loop.
    if count > reader.remaining().len() {
        return Err(EmittedSymbolDecodeError::InvalidPayload("step_count"));
    }
    let mut steps = Vec::with_capacity(count);
    for _ in 0..count {
        let namespace = decode_namespace(reader.byte("step.namespace")?)?;
        let name = reader.string("step.name")?;
        let kind = decode_kind(&mut reader)?;
        let signature = match reader.byte("step.signature_presence")? {
            0 => None,
            1 => Some(DeclarationSignature::from_wire(reader.string("step.signature")?)),
            _ => return Err(EmittedSymbolDecodeError::InvalidPayload("step.signature_presence")),
        };
        let generated = match reader.byte("step.generated")? {
            0 => false,
            1 => true,
            _ => return Err(EmittedSymbolDecodeError::InvalidPayload("step.generated")),
        };
        steps.push(PackagePathStep {
            namespace,
            name,
            kind,
            signature,
            generated,
        });
    }
    if !reader.remaining().is_empty() {
        return Err(EmittedSymbolDecodeError::TrailingPayload);
    }
    PackageDeclarationPath::new(declaration, steps).ok_or(EmittedSymbolDecodeError::InvalidPayload("declaration"))
}

/// Decode an exact lowercase hexadecimal payload shared by the two boundaries.
fn payload_bytes(hex: &str) -> Result<Vec<u8>, EmittedSymbolDecodeError> {
    if hex.is_empty() || hex.len() % 2 != 0 {
        return Err(EmittedSymbolDecodeError::InvalidHex);
    }
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = decode_hex_digit(pair[0])?;
            let low = decode_hex_digit(pair[1])?;
            Ok((high << 4) | low)
        })
        .collect()
}

/// Encode one canonical symbol namespace as its stable payload tag.
fn namespace_tag(namespace: SymbolNamespace) -> u8 {
    match namespace {
        SymbolNamespace::OrdinaryLexical => 0,
        SymbolNamespace::Member => 1,
        SymbolNamespace::ModulePath => 2,
    }
}

/// Decode one stable namespace tag, rejecting values outside the declared encoding.
fn decode_namespace(tag: u8) -> Result<SymbolNamespace, EmittedSymbolDecodeError> {
    match tag {
        0 => Ok(SymbolNamespace::OrdinaryLexical),
        1 => Ok(SymbolNamespace::Member),
        2 => Ok(SymbolNamespace::ModulePath),
        _ => Err(EmittedSymbolDecodeError::InvalidPayload("namespace")),
    }
}

/// Append one canonical symbol origin to an emitted-symbol payload.
fn encode_origin(out: &mut Vec<u8>, origin: &SymbolOrigin) {
    match origin {
        SymbolOrigin::Module(path) => {
            out.push(0);
            write_strings(out, path);
        }
        SymbolOrigin::Package { library, module_path } => {
            out.push(1);
            write_string(out, library);
            write_strings(out, module_path);
        }
        SymbolOrigin::RustCrate(path) => {
            out.push(2);
            write_strings(out, path);
        }
        SymbolOrigin::Builtin => out.push(3),
    }
}

/// Decode one canonical symbol origin from an emitted-symbol payload.
fn decode_origin(reader: &mut PayloadReader<'_>) -> Result<SymbolOrigin, EmittedSymbolDecodeError> {
    match reader.byte("origin")? {
        0 => Ok(SymbolOrigin::Module(reader.strings("origin.module")?)),
        1 => Ok(SymbolOrigin::Package {
            library: reader.string("origin.package.library")?,
            module_path: reader.strings("origin.package.module_path")?,
        }),
        2 => Ok(SymbolOrigin::RustCrate(reader.strings("origin.rust_crate")?)),
        3 => Ok(SymbolOrigin::Builtin),
        _ => Err(EmittedSymbolDecodeError::InvalidPayload("origin")),
    }
}

/// Append one semantic declaration-kind tag and any associated spelling.
fn encode_kind(out: &mut Vec<u8>, kind: &SemanticSourceTargetKind) {
    let tag = match kind {
        SemanticSourceTargetKind::Function => 0,
        SemanticSourceTargetKind::Model => 1,
        SemanticSourceTargetKind::Class => 2,
        SemanticSourceTargetKind::Newtype => 3,
        SemanticSourceTargetKind::Rusttype => 4,
        SemanticSourceTargetKind::Enum => 5,
        SemanticSourceTargetKind::TypeAlias => 6,
        SemanticSourceTargetKind::Partial => 7,
        SemanticSourceTargetKind::Variant => 8,
        SemanticSourceTargetKind::Trait => 9,
        SemanticSourceTargetKind::Capability => 10,
        SemanticSourceTargetKind::Field => 11,
        SemanticSourceTargetKind::Method => 12,
        SemanticSourceTargetKind::Property => 13,
        SemanticSourceTargetKind::Const => 14,
        SemanticSourceTargetKind::Static => 15,
        SemanticSourceTargetKind::Local => 16,
        SemanticSourceTargetKind::Parameter => 17,
        SemanticSourceTargetKind::Receiver => 18,
        SemanticSourceTargetKind::GenericBinder => 19,
        SemanticSourceTargetKind::Module => 20,
        SemanticSourceTargetKind::RustItem => 21,
        SemanticSourceTargetKind::Builtin => 22,
        SemanticSourceTargetKind::Other(_) => 255,
    };
    out.push(tag);
    if let SemanticSourceTargetKind::Other(value) = kind {
        write_string(out, value);
    }
}

/// Decode one semantic declaration kind from its stable payload representation.
fn decode_kind(reader: &mut PayloadReader<'_>) -> Result<SemanticSourceTargetKind, EmittedSymbolDecodeError> {
    match reader.byte("kind")? {
        0 => Ok(SemanticSourceTargetKind::Function),
        1 => Ok(SemanticSourceTargetKind::Model),
        2 => Ok(SemanticSourceTargetKind::Class),
        3 => Ok(SemanticSourceTargetKind::Newtype),
        4 => Ok(SemanticSourceTargetKind::Rusttype),
        5 => Ok(SemanticSourceTargetKind::Enum),
        6 => Ok(SemanticSourceTargetKind::TypeAlias),
        7 => Ok(SemanticSourceTargetKind::Partial),
        8 => Ok(SemanticSourceTargetKind::Variant),
        9 => Ok(SemanticSourceTargetKind::Trait),
        10 => Ok(SemanticSourceTargetKind::Capability),
        11 => Ok(SemanticSourceTargetKind::Field),
        12 => Ok(SemanticSourceTargetKind::Method),
        13 => Ok(SemanticSourceTargetKind::Property),
        14 => Ok(SemanticSourceTargetKind::Const),
        15 => Ok(SemanticSourceTargetKind::Static),
        16 => Ok(SemanticSourceTargetKind::Local),
        17 => Ok(SemanticSourceTargetKind::Parameter),
        18 => Ok(SemanticSourceTargetKind::Receiver),
        19 => Ok(SemanticSourceTargetKind::GenericBinder),
        20 => Ok(SemanticSourceTargetKind::Module),
        21 => Ok(SemanticSourceTargetKind::RustItem),
        22 => Ok(SemanticSourceTargetKind::Builtin),
        255 => Ok(SemanticSourceTargetKind::Other(reader.string("kind.other")?)),
        _ => Err(EmittedSymbolDecodeError::InvalidPayload("kind")),
    }
}

/// Append a length-prefixed sequence of UTF-8 strings.
fn write_strings(out: &mut Vec<u8>, values: &[String]) {
    write_usize(out, values.len());
    for value in values {
        write_string(out, value);
    }
}

/// Append one length-prefixed UTF-8 string.
fn write_string(out: &mut Vec<u8>, value: &str) {
    write_usize(out, value.len());
    out.extend_from_slice(value.as_bytes());
}

/// Append one unsigned integer in canonical big-endian form.
fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// Append one platform-sized value using the payload's fixed-width integer representation.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so the value keeps it; `u64::MAX` stands in only
/// for a wider target, where no length or position reaches it.
fn write_usize(out: &mut Vec<u8>, value: usize) {
    write_u64(out, u64::try_from(value).unwrap_or(u64::MAX));
}

/// Decode one lowercase hexadecimal byte used by a Rust-safe symbol spelling.
fn decode_hex_digit(value: u8) -> Result<u8, EmittedSymbolDecodeError> {
    match value {
        b'0'..=b'9' => Ok(value - b'0'),
        b'a'..=b'f' => Ok(value - b'a' + 10),
        _ => Err(EmittedSymbolDecodeError::InvalidHex),
    }
}

struct PayloadReader<'a> {
    remaining: &'a [u8],
}

impl<'a> PayloadReader<'a> {
    /// Start reading a canonical emitted-symbol payload.
    fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }

    /// Return the payload bytes that have not yet been consumed.
    fn remaining(&self) -> &'a [u8] {
        self.remaining
    }

    /// Consume exactly `length` bytes or attribute a truncated payload to `field`.
    fn take(&mut self, length: usize, field: &'static str) -> Result<&'a [u8], EmittedSymbolDecodeError> {
        if self.remaining.len() < length {
            return Err(EmittedSymbolDecodeError::InvalidPayload(field));
        }
        let (head, tail) = self.remaining.split_at(length);
        self.remaining = tail;
        Ok(head)
    }

    /// Consume one tagged byte for `field`.
    fn byte(&mut self, field: &'static str) -> Result<u8, EmittedSymbolDecodeError> {
        Ok(self.take(1, field)?[0])
    }

    /// Consume one fixed-width integer.
    fn u64(&mut self, field: &'static str) -> Result<u64, EmittedSymbolDecodeError> {
        let bytes = self
            .take(8, field)?
            .try_into()
            .map_err(|_| EmittedSymbolDecodeError::InvalidPayload(field))?;
        Ok(u64::from_be_bytes(bytes))
    }

    /// Convert one fixed-width integer to the host index type.
    fn usize(&mut self, field: &'static str) -> Result<usize, EmittedSymbolDecodeError> {
        usize::try_from(self.u64(field)?).map_err(|_| EmittedSymbolDecodeError::IntegerOverflow)
    }

    /// Consume one length-prefixed UTF-8 string.
    fn string(&mut self, field: &'static str) -> Result<String, EmittedSymbolDecodeError> {
        let length = self.usize(field)?;
        let bytes = self.take(length, field)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| EmittedSymbolDecodeError::InvalidUtf8)
    }

    /// Consume one bounded sequence of length-prefixed UTF-8 strings.
    fn strings(&mut self, field: &'static str) -> Result<Vec<String>, EmittedSymbolDecodeError> {
        let length = self.usize(field)?;
        // Every encoded string needs at least its eight-byte length prefix. Bound the advertised count before
        // reserving or iterating so a malformed payload cannot request an attacker-controlled allocation.
        if length > self.remaining.len() / std::mem::size_of::<u64>() {
            return Err(EmittedSymbolDecodeError::InvalidPayload(field));
        }
        let mut values = Vec::with_capacity(length);
        for _ in 0..length {
            values.push(self.string(field)?);
        }
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    #![deny(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        CanonicalSymbolId, DeclarationSignature, EmittedSymbolDecodeError, HirSourceSpan, INCAN_SYMBOL_RUST_PREFIX,
        ScopeDiscriminant, SemanticSourceTargetKind, StableDeclarationId, SymbolNamespace, SymbolOrigin,
        decode_checked_declaration_identity, decode_emitted_symbol, decode_incan_identity_from_demangled_symbol,
        encode_checked_declaration_identity, encode_checked_declaration_property, encode_emitted_symbol,
    };
    use crate::stable_identity::StableDeclarationContext;

    /// Project a fixture without owner context when it is a module-level declaration.
    fn module_identity(identity: &CanonicalSymbolId) -> Result<StableDeclarationId, &'static str> {
        StableDeclarationId::from_canonical(identity, None, None).ok_or("missing module identity")
    }

    /// Exercise each origin, namespace and declaration-kind tag with valid UTF-8.
    fn identities() -> Vec<CanonicalSymbolId> {
        let kinds = [
            SemanticSourceTargetKind::Function,
            SemanticSourceTargetKind::Model,
            SemanticSourceTargetKind::Class,
            SemanticSourceTargetKind::Newtype,
            SemanticSourceTargetKind::Rusttype,
            SemanticSourceTargetKind::Enum,
            SemanticSourceTargetKind::TypeAlias,
            SemanticSourceTargetKind::Partial,
            SemanticSourceTargetKind::Variant,
            SemanticSourceTargetKind::Trait,
            SemanticSourceTargetKind::Capability,
            SemanticSourceTargetKind::Field,
            SemanticSourceTargetKind::Method,
            SemanticSourceTargetKind::Property,
            SemanticSourceTargetKind::Const,
            SemanticSourceTargetKind::Static,
            SemanticSourceTargetKind::Local,
            SemanticSourceTargetKind::Parameter,
            SemanticSourceTargetKind::Receiver,
            SemanticSourceTargetKind::GenericBinder,
            SemanticSourceTargetKind::Module,
            SemanticSourceTargetKind::RustItem,
            SemanticSourceTargetKind::Builtin,
            SemanticSourceTargetKind::Other("future-kind".to_string()),
        ];
        kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| CanonicalSymbolId {
                namespace: match index % 3 {
                    0 => SymbolNamespace::OrdinaryLexical,
                    1 => SymbolNamespace::Member,
                    _ => SymbolNamespace::ModulePath,
                },
                origin: match index % 4 {
                    0 => SymbolOrigin::Module(vec!["app".to_string(), "café".to_string()]),
                    1 => SymbolOrigin::Package {
                        library: "widgets".to_string(),
                        module_path: vec!["api".to_string()],
                    },
                    2 => SymbolOrigin::RustCrate(vec!["std".to_string(), "io".to_string()]),
                    _ => SymbolOrigin::Builtin,
                },
                declaration_name: format!("symbol_{index}_λ"),
                kind,
                scope_discriminant: (index % 2 == 0).then_some(ScopeDiscriminant(index)),
                declaration_span: HirSourceSpan::new(index * 7, index * 7 + 5),
            })
            .collect()
    }

    /// The checked record retains authored provenance independently of the bytes the native symbol carries.
    #[test]
    fn emitted_symbol_and_checked_record_round_trip_each_variant() -> Result<(), Box<dyn std::error::Error>> {
        let owner = CanonicalSymbolId::module_declaration(
            vec!["app".into()],
            "owner",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 1000),
        );
        let owner = module_identity(&owner)?;
        for mut canonical in identities() {
            let authored_property = encode_checked_declaration_property(&canonical);
            assert!(authored_property.starts_with("__incan_v1_"));
            canonical.declaration_span = canonical.declaration_span.with_expansion(Some([7; 32]));
            let retained = encode_checked_declaration_identity(&canonical);
            assert_eq!(decode_checked_declaration_identity(&retained)?, Some(canonical.clone()));
            let generated_property = encode_checked_declaration_property(&canonical);
            assert_eq!(
                generated_property.strip_prefix("__incan_v2_"),
                retained.strip_prefix(super::CHECKED_IDENTITY_PREFIX),
            );
            assert!(
                generated_property
                    .chars()
                    .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            );
            let stable = StableDeclarationId::from_canonical(
                &canonical,
                Some(DeclarationSignature::from_wire("signature:checked".into())),
                Some(StableDeclarationContext {
                    owner: owner.clone(),
                    binding_ordinal: 3,
                }),
            )
            .ok_or("missing owned identity")?;
            let emitted = encode_emitted_symbol(&stable);
            assert!(emitted.starts_with(INCAN_SYMBOL_RUST_PREFIX));
            assert!(emitted.chars().all(|ch| ch == '_' || ch.is_ascii_alphanumeric()));
            assert_eq!(decode_emitted_symbol(&emitted)?, Some(stable));
        }
        Ok(())
    }

    /// A declaration can change authored position while keeping the same native spelling.
    #[test]
    fn inserting_a_line_above_a_declaration_keeps_its_emitted_symbol() -> Result<(), Box<dyn std::error::Error>> {
        let identity = |module: &str, span| {
            CanonicalSymbolId::module_declaration(
                vec![module.to_string()],
                "area",
                SemanticSourceTargetKind::Function,
                span,
            )
        };
        let before = identity("shapes", HirSourceSpan::new(100, 160));
        let after = identity("shapes", HirSourceSpan::new(101, 161));
        let moved_to_module = identity("details", before.declaration_span);
        assert_ne!(before, after);
        let before = encode_emitted_symbol(&module_identity(&before)?);
        assert_eq!(before, encode_emitted_symbol(&module_identity(&after)?));
        assert_ne!(before, encode_emitted_symbol(&module_identity(&moved_to_module)?));
        Ok(())
    }

    /// Artifact inspection identifies exact Incan identifiers inside rustc's demangled path.
    #[test]
    fn emitted_symbol_observer_requires_an_exact_path_component() -> Result<(), Box<dyn std::error::Error>> {
        let identity = CanonicalSymbolId::module_declaration(
            vec!["fixture".into()],
            "item",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 0),
        );
        let stable = module_identity(&identity)?;
        let emitted = encode_emitted_symbol(&stable);
        assert_eq!(
            decode_incan_identity_from_demangled_symbol(&format!("fixture::{emitted}::<u64>"))?,
            Some(stable)
        );
        assert_eq!(
            decode_incan_identity_from_demangled_symbol(&format!("host{emitted}"))?,
            None
        );
        assert_eq!(
            decode_incan_identity_from_demangled_symbol("std::panicking::begin_panic")?,
            None
        );
        Ok(())
    }

    /// The positioned native formats are no longer accepted and malformed new payloads fail closed.
    #[test]
    fn emitted_symbol_rejects_malformed_and_retired_formats() {
        for version in [1, 2] {
            assert_eq!(
                decode_emitted_symbol(&format!("__incan_v{version}_00")),
                Err(EmittedSymbolDecodeError::UnsupportedVersion(format!(
                    "incan-v{version}"
                )))
            );
        }
        assert_eq!(
            decode_emitted_symbol("__incan_v3_0g"),
            Err(EmittedSymbolDecodeError::InvalidHex)
        );
        assert_eq!(decode_emitted_symbol("ordinary_function"), Ok(None));
        assert!(matches!(
            decode_emitted_symbol("__incan_v3_ffffffffffffffff"),
            Err(EmittedSymbolDecodeError::InvalidPayload("owner_count") | EmittedSymbolDecodeError::IntegerOverflow)
        ));
    }

    #[test]
    fn a_package_path_reads_back_as_it_was_written() -> Result<(), EmittedSymbolDecodeError> {
        use crate::stable_identity::package_path::{PackageDeclarationPath, PackagePathStep};
        let owner = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package {
                library: "widgets".to_string(),
                module_path: vec!["api".to_string()],
            },
            declaration_name: "Relay".to_string(),
            kind: SemanticSourceTargetKind::Model,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(40, 90),
        };
        let top =
            PackageDeclarationPath::top_level(&owner, None).ok_or(EmittedSymbolDecodeError::InvalidPayload("top"))?;
        let path = top.member(PackagePathStep {
            namespace: SymbolNamespace::Member,
            name: "send".to_string(),
            kind: SemanticSourceTargetKind::Method,
            signature: Some(DeclarationSignature::from_wire("(int) -> None".to_string())),
            generated: false,
        });
        let bytes = super::encode_package_path_bytes(&path);
        assert_eq!(super::decode_package_path_bytes(&bytes)?, path);
        assert_eq!(
            super::decode_package_path_bytes(&bytes[..bytes.len() - 1]),
            Err(EmittedSymbolDecodeError::InvalidPayload("step.generated"))
        );
        Ok(())
    }
}
