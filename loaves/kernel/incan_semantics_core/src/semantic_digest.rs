//! A digest over checked meaning, computed from values.
//!
//! RFC 106 requires the semantic digest be computed from checked values rather than by normalizing a rendered
//! form, and the rule is not stylistic. A rendering embeds positional data *inside* composite strings — an identity
//! spelling carrying its own `@start..end`, for example — so scrubbing text after the fact reliably misses cases
//! that omitting a field cannot. An earlier probe did exactly that, stripped `span=` and `#decl.`, and still leaked
//! the offset through a nested identity rendering.
//!
//! The approach here is the one RFC 106 cites as prior art: normalize the structured value, then serialize.
//! [`DigestSerializer`] walks a value through `serde` and feeds a hasher, dropping fields whose names are
//! positional, retaining expansion context from spans. Because it works field-by-field over the real value, a field
//! added to Body IR later is included automatically — the drift that a hand-written visitor suffers, where a new field
//! is silently omitted and the digest quietly under-invalidates, cannot happen here.
//!
//! Excluding a field is the *over*-invalidating direction when done wrong: a positional field left in makes an
//! unrelated edit look like a change, which costs time. Omitting a meaningful field is the dangerous direction, and
//! it is the one this design removes.

use serde::{Serialize, ser};
use sha2::{Digest, Sha256};

use crate::stable_identity::source_signature::SourceSignatureContext;
use std::fmt::Display;
use std::sync::Arc;

mod prepared_scope;
pub use prepared_scope::PreparedFrameScope;

/// The exact semantic byte stream, sent either to its digest or to a request-owned prepared field.
trait DigestOutput {
    /// Append bytes without adding a tag or changing their boundaries.
    fn update(&mut self, bytes: impl AsRef<[u8]>);
}

impl DigestOutput for Sha256 {
    /// Feed the ordinary semantic hasher.
    fn update(&mut self, bytes: impl AsRef<[u8]>) {
        Digest::update(self, bytes);
    }
}

impl DigestOutput for Vec<u8> {
    /// Retain the serializer's exact bytes for reuse within one operation.
    fn update(&mut self, bytes: impl AsRef<[u8]>) {
        self.extend_from_slice(bytes.as_ref());
    }
}

/// Length-delimit a semantic value so adjoining values cannot forge the same hash input by shifting a boundary.
fn update_delimited(hasher: &mut impl DigestOutput, value: &[u8]) {
    hasher.update(length_bytes(value.len()));
    hasher.update(value);
}

/// The little-endian 64-bit spelling of a length or count that a digest records.
///
/// A `usize` is at most 64 bits wide on every target Rust supports, so the length keeps its value; `u64::MAX` stands
/// in only for a wider target, where no value reaches it.
fn length_bytes(length: usize) -> [u8; 8] {
    u64::try_from(length).unwrap_or(u64::MAX).to_le_bytes()
}

/// Node-identifier fields excluded from every semantic digest.
///
/// Most are [`crate::CompilerNodeId`]s, which embed the declaration span in their own spelling and so carry
/// position transitively even though their names do not say so.
///
/// `scope_discriminant` is the subtler one. It indexes a module-wide table filled in traversal order
/// (`loaves/compiler/incan_frontend/src/symbols.rs`: `self.current_scope = self.scopes.len() - 1`), so inserting or
/// moving any declaration renumbers every declaration traversed after it. Its *presence* is meaningful — it separates a
/// nested binding from a module-level namesake — and [`crate::stable_identity::StableDeclarationId`] keeps that
/// in the identity. Its value is position and belongs nowhere.
const POSITIONAL_ID_FIELDS: &[&str] = &["decl_id", "direct_call_id", "id", "module_id", "scope_discriminant"];

/// Whether a struct field is positional and must not reach the digest.
///
/// Span fields are handled separately: their coordinates are positional, but their expansion identity is meaningful.
///
/// The failure directions are asymmetric. A positional field wrongly left in makes an unrelated edit look like a
/// change, costing a rebuild. A meaningful field wrongly excluded makes a real change invisible, producing a wrong
/// build. This rule matches only the exact names in [`POSITIONAL_ID_FIELDS`], so it errs the safe way.
fn is_positional_field(name: &str) -> bool {
    POSITIONAL_ID_FIELDS.contains(&name)
}

/// The error type for digest serialization.
///
/// Serialization cannot fail on I/O. A checked-body projection also refuses a nominal binding whose checked
/// identity cannot produce the shared stable declaration identity.
#[derive(Debug)]
pub struct DigestError(String);

impl Display for DigestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "semantic digest serialization failed: {}", self.0)
    }
}

impl std::error::Error for DigestError {}

impl ser::Error for DigestError {
    fn custom<T: Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

/// Hash any checked value into a stable semantic digest, omitting positional fields.
///
/// The digest is `sha256:`-prefixed so a caller can tell one apart from a bare hex string in a receipt or a graph
/// record, matching how RFC 124 spells payload digests.
///
/// # Errors
///
/// Returns [`DigestError`] only if the value's own `Serialize` implementation fails.
pub fn semantic_digest<T: Serialize>(value: &T) -> Result<String, DigestError> {
    digest_with_scope_bytes(value, None)
}

/// Hash the ordinary semantic stream, optionally lending its root Body's already serialized nominal field.
fn digest_with_scope_bytes<T: Serialize>(value: &T, scope_bytes: Option<&[u8]>) -> Result<String, DigestError> {
    let mut hasher = Sha256::new();
    value.serialize(DigestSerializer {
        hasher: &mut hasher,
        scope_bytes,
        mode: DigestMode::Meaning,
        body: None,
        layout: false,
    })?;
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// A `serde` serializer for the exact semantic stream, sent to a hasher or a prepared field's byte buffer.
///
/// Every value is written with a type tag and, for anything variable-length, an explicit length. Both matter: a tag
/// stops two differently-typed values with the same bytes from colliding, and a length stops adjacent values from
/// running together — without one, the single identifier `aIb` and the pair `a` `b` hash identically.
struct DigestSerializer<'hasher, 'body, Output> {
    hasher: &'hasher mut Output,
    scope_bytes: Option<&'body [u8]>,
    mode: DigestMode,
    body: Option<&'body SourceSignatureContext<'body>>,
    layout: bool,
}

/// Select which parts of a checked field contribute to its semantic digest.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DigestMode {
    Meaning,
    Span(&'static str),
    Expansion(&'static str),
    /// An optional executable locator contributes its presence, with coordinates witnessed by the source frame.
    Presence,
    /// A checked IncanType nominal leaf or generic head, never an arbitrary string.
    Nominal,
}

impl<Output: DigestOutput> DigestSerializer<'_, '_, Output> {
    /// Write a type tag, so values of different shapes cannot collide on identical payload bytes.
    fn tag(&mut self, tag: u8) {
        if self.mode == DigestMode::Meaning {
            self.hasher.update([tag]);
        }
    }

    /// Write a length-delimited byte run, so adjacent values cannot run together.
    fn bytes(&mut self, value: &[u8]) {
        if self.mode == DigestMode::Meaning {
            update_delimited(self.hasher, value);
        }
    }
}

// A deliberate exception to the repository's rule against `macro_rules!` outside `incan_derive`. The two macros
// below write the serde `Serializer` methods for every primitive and every sequence shape, which differ only in
// the type tag and the byte encoding they fold; written by hand, a tag typo in one of the twenty methods would be
// a silent digest collision rather than a compile error. `type_projection.rs`'s `type_fields!` is the same
// exception for the same reason.
macro_rules! digest_primitive {
    ($method:ident, $ty:ty, $tag:expr) => {
        fn $method(mut self, value: $ty) -> Result<(), DigestError> {
            self.tag($tag);
            if self.mode == DigestMode::Meaning {
                self.hasher.update(value.to_le_bytes());
            }
            Ok(())
        }
    };
}

impl<'hasher, 'body, Output: DigestOutput> ser::Serializer for DigestSerializer<'hasher, 'body, Output> {
    type Ok = ();
    type Error = DigestError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = StructDigest<'hasher, 'body, Output>;
    type SerializeStructVariant = StructDigest<'hasher, 'body, Output>;

    /// Tag a boolean and write its single byte.
    fn serialize_bool(mut self, value: bool) -> Result<(), DigestError> {
        self.tag(0x01);
        if self.mode == DigestMode::Meaning {
            self.hasher.update([u8::from(value)]);
        }
        Ok(())
    }

    digest_primitive!(serialize_i8, i8, 0x02);
    digest_primitive!(serialize_i16, i16, 0x03);
    digest_primitive!(serialize_i32, i32, 0x04);
    digest_primitive!(serialize_i64, i64, 0x05);
    digest_primitive!(serialize_u8, u8, 0x06);
    digest_primitive!(serialize_u16, u16, 0x07);
    digest_primitive!(serialize_u32, u32, 0x08);
    digest_primitive!(serialize_u64, u64, 0x09);
    digest_primitive!(serialize_f32, f32, 0x0a);
    digest_primitive!(serialize_f64, f64, 0x0b);

    // `serde`'s defaults for these reject the value. Body IR carries 128-bit numeric constants, so without them
    // the digest cannot cover a standard library at all -- a gap no fixture exercised and only a corpus found.
    digest_primitive!(serialize_i128, i128, 0x19);
    digest_primitive!(serialize_u128, u128, 0x1a);

    /// Tag a character and write its UTF-8 encoding, length-delimited.
    fn serialize_char(mut self, value: char) -> Result<(), DigestError> {
        self.tag(0x0c);
        self.bytes(value.to_string().as_bytes());
        Ok(())
    }

    /// Tag a string and write its bytes, length-delimited so adjacent values cannot run together.
    fn serialize_str(mut self, value: &str) -> Result<(), DigestError> {
        if self.mode == DigestMode::Nominal {
            if let Some(context) = self.body
                && let Some(canonical) = context.nominals.binding(value)
            {
                let identity = context
                    .nominal_identity(value)
                    .ok_or_else(|| DigestError("checked nominal has no stable declaration identity".into()))?;
                return (identity, canonical.declaration_span.expansion).serialize(DigestSerializer {
                    hasher: self.hasher,
                    scope_bytes: None,
                    mode: DigestMode::Meaning,
                    body: None,
                    layout: false,
                });
            }
            if self.layout && value.starts_with("__incan_carrier_") {
                return Err(DigestError("checked layout uses an unbound nominal carrier".into()));
            }
            self.mode = DigestMode::Meaning;
        }
        self.tag(0x0d);
        self.bytes(value.as_bytes());
        Ok(())
    }

    /// Tag a byte string and write it, length-delimited.
    fn serialize_bytes(mut self, value: &[u8]) -> Result<(), DigestError> {
        self.tag(0x0e);
        self.bytes(value);
        Ok(())
    }

    /// Tag an absent optional, so absence and a present empty value differ.
    fn serialize_none(mut self) -> Result<(), DigestError> {
        if self.mode == DigestMode::Presence {
            self.mode = DigestMode::Meaning;
        }
        self.tag(0x0f);
        Ok(())
    }

    /// Tag a present optional and hash its content when the content carries meaning.
    fn serialize_some<T: ?Sized + Serialize>(mut self, value: &T) -> Result<(), DigestError> {
        if self.mode == DigestMode::Presence {
            self.mode = DigestMode::Meaning;
            self.tag(0x10);
            return Ok(());
        }
        if let DigestMode::Expansion(field) = self.mode {
            self.mode = DigestMode::Meaning;
            self.bytes(b"span.expansion");
            self.bytes(field.as_bytes());
        }
        self.tag(0x10);
        value.serialize(DigestSerializer {
            hasher: self.hasher,
            scope_bytes: None,
            mode: self.mode,
            body: self.body,
            layout: self.layout,
        })
    }

    /// Tag the unit value.
    fn serialize_unit(mut self) -> Result<(), DigestError> {
        self.tag(0x11);
        Ok(())
    }

    /// Hash a unit struct by name, since it carries nothing else to distinguish it.
    fn serialize_unit_struct(self, name: &'static str) -> Result<(), DigestError> {
        self.serialize_str(name)
    }

    /// A unit variant contributes its *name*, never its index, so reordering an enum's variants is not a change.
    fn serialize_unit_variant(
        mut self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<(), DigestError> {
        self.tag(0x12);
        self.bytes(variant.as_bytes());
        Ok(())
    }

    /// Hash a newtype's inner value directly; the wrapper adds no meaning of its own.
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), DigestError> {
        value.serialize(self)
    }

    /// Tag a newtype variant by name, then hash the value it wraps.
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        mut self,
        name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), DigestError> {
        self.tag(0x13);
        self.bytes(variant.as_bytes());
        value.serialize(DigestSerializer {
            hasher: self.hasher,
            scope_bytes: None,
            mode: if name == "IncanType" && variant == "Named" && self.body.is_some() {
                DigestMode::Nominal
            } else {
                self.mode
            },
            body: self.body,
            layout: self.layout,
        })
    }

    /// Tag a sequence and write its length, so two sequences cannot concatenate into one.
    fn serialize_seq(mut self, length: Option<usize>) -> Result<Self, DigestError> {
        self.tag(0x14);
        if self.mode == DigestMode::Meaning {
            self.hasher.update(length_bytes(length.unwrap_or_default()));
        }
        Ok(self)
    }

    /// Hash a tuple as a fixed-length sequence.
    fn serialize_tuple(self, length: usize) -> Result<Self, DigestError> {
        self.serialize_seq(Some(length))
    }

    /// Hash a tuple struct as a fixed-length sequence; its name adds nothing the fields do not.
    fn serialize_tuple_struct(self, _name: &'static str, length: usize) -> Result<Self, DigestError> {
        self.serialize_seq(Some(length))
    }

    /// Tag a tuple variant by name, then write its length and fields.
    fn serialize_tuple_variant(
        mut self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        length: usize,
    ) -> Result<Self, DigestError> {
        self.tag(0x15);
        self.bytes(variant.as_bytes());
        if self.mode == DigestMode::Meaning {
            self.hasher.update(length_bytes(length));
        }
        Ok(self)
    }

    /// Tag a map and write its length, then hash each key and value in turn.
    fn serialize_map(mut self, length: Option<usize>) -> Result<Self, DigestError> {
        self.tag(0x16);
        if self.mode == DigestMode::Meaning {
            self.hasher.update(length_bytes(length.unwrap_or_default()));
        }
        Ok(self)
    }

    /// Tag a struct; its fields are hashed by [`StructDigest`], which drops the positional ones.
    fn serialize_struct(
        mut self,
        name: &'static str,
        _length: usize,
    ) -> Result<StructDigest<'hasher, 'body, Output>, DigestError> {
        self.tag(0x17);
        Ok(StructDigest {
            hasher: self.hasher,
            scope_bytes: self.scope_bytes,
            mode: self.mode,
            body: self.body,
            layout: self.layout,
            generic_type: false,
            structure: name,
        })
    }

    /// Tag a struct variant by name; its fields are hashed by [`StructDigest`].
    fn serialize_struct_variant(
        mut self,
        name: &'static str,
        _index: u32,
        variant: &'static str,
        _length: usize,
    ) -> Result<StructDigest<'hasher, 'body, Output>, DigestError> {
        self.tag(0x18);
        self.bytes(variant.as_bytes());
        Ok(StructDigest {
            hasher: self.hasher,
            scope_bytes: None,
            mode: self.mode,
            body: self.body,
            layout: self.layout,
            generic_type: name == "IncanType" && variant == "Generic",
            structure: "",
        })
    }
}

macro_rules! digest_sequence {
    ($trait_name:ident, $method:ident) => {
        impl<Output: DigestOutput> ser::$trait_name for DigestSerializer<'_, '_, Output> {
            type Ok = ();
            type Error = DigestError;

            fn $method<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), DigestError> {
                value.serialize(DigestSerializer {
                    hasher: self.hasher,
                    scope_bytes: None,
                    mode: self.mode,
                    body: self.body,
                    layout: self.layout,
                })
            }

            fn end(self) -> Result<(), DigestError> {
                Ok(())
            }
        }
    };
}

digest_sequence!(SerializeSeq, serialize_element);
digest_sequence!(SerializeTuple, serialize_element);
digest_sequence!(SerializeTupleStruct, serialize_field);
digest_sequence!(SerializeTupleVariant, serialize_field);

impl<Output: DigestOutput> ser::SerializeMap for DigestSerializer<'_, '_, Output> {
    type Ok = ();
    type Error = DigestError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), DigestError> {
        key.serialize(DigestSerializer {
            hasher: self.hasher,
            scope_bytes: None,
            mode: self.mode,
            body: self.body,
            layout: self.layout,
        })
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), DigestError> {
        value.serialize(DigestSerializer {
            hasher: self.hasher,
            scope_bytes: None,
            mode: self.mode,
            body: self.body,
            layout: self.layout,
        })
    }

    fn end(self) -> Result<(), DigestError> {
        Ok(())
    }
}

/// Serializes a struct's fields, dropping the positional ones.
///
/// The field *name* is hashed alongside its value, so moving a value between two same-typed fields is a change
/// rather than a coincidence.
struct StructDigest<'hasher, 'body, Output> {
    hasher: &'hasher mut Output,
    scope_bytes: Option<&'body [u8]>,
    mode: DigestMode,
    body: Option<&'body SourceSignatureContext<'body>>,
    layout: bool,
    generic_type: bool,
    structure: &'static str,
}

impl<Output: DigestOutput> ser::SerializeStruct for StructDigest<'_, '_, Output> {
    type Ok = ();
    type Error = DigestError;

    /// Hash semantic fields and leave executable declaration coordinates to the source frame (#3581).
    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), DigestError> {
        if let DigestMode::Span(field) = self.mode {
            return if key == "expansion" {
                value.serialize(DigestSerializer {
                    hasher: self.hasher,
                    scope_bytes: None,
                    mode: DigestMode::Expansion(field),
                    body: self.body,
                    layout: self.layout,
                })
            } else {
                Ok(())
            };
        }
        if key == "span" || key.ends_with("_span") {
            return value.serialize(DigestSerializer {
                hasher: self.hasher,
                scope_bytes: None,
                mode: DigestMode::Span(key),
                body: self.body,
                layout: self.layout,
            });
        }
        if is_positional_field(key) {
            return Ok(());
        }
        // These locators duplicate canonical identities already in the same record.
        if matches!(
            (self.structure, key),
            (
                "NominalPatternTarget"
                    | "NominalDeclaration"
                    | "EnumDeclaration"
                    | "EnumVariantDeclaration"
                    | "FieldlessEnumDeclaration"
                    | "FieldlessEnumVariantDeclaration"
                    | "ValueEnumDeclaration"
                    | "ValueEnumVariantDeclaration",
                "direct_declaration_id",
            ) | (
                "FieldlessEnumVariantTarget" | "ValueEnumVariantTarget",
                "enum_declaration_id" | "variant_declaration_id",
            )
        ) {
            return Ok(());
        }
        if self.layout
            && (key == "direct_declaration_id"
                || matches!(
                    (self.structure, key),
                    ("NominalDeclaration" | "EnumDeclaration", "name")
                        | ("NominalDeclaration", "field_default_body")
                        | ("MethodPartialDefaults", "frame")
                ))
        {
            // The source owner and concrete arguments identify the layout. Each deferred body is witnessed in its own
            // binding context by model_layout_witness, including its position in the partial-default list.
            return Ok(());
        }
        update_delimited(self.hasher, key.as_bytes());
        if self.structure == "Body"
            && key == "named_type_identities"
            && let Some(bytes) = self.scope_bytes
        {
            self.hasher.update(bytes);
            return Ok(());
        }
        if (self.structure == "Body"
            || self.layout && matches!(self.structure, "NominalDeclaration" | "EnumDeclaration"))
            && key == "named_type_identities"
            && let Some(context) = self.body
        {
            let identities = context
                .nominals
                .entries()
                .map(|(name, canonical)| {
                    context
                        .nominal_identity(name)
                        .map(|identity| (identity, canonical.declaration_span.expansion))
                        .ok_or_else(|| DigestError("checked nominal has no stable declaration identity".into()))
                })
                .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
            return identities.serialize(DigestSerializer {
                hasher: self.hasher,
                scope_bytes: None,
                mode: DigestMode::Meaning,
                body: None,
                layout: false,
            });
        }
        value.serialize(DigestSerializer {
            hasher: self.hasher,
            scope_bytes: None,
            mode: if self.structure == "ConstructorTarget" && key == "direct_declaration_id" {
                DigestMode::Presence
            } else if self.generic_type && key == "base" && self.body.is_some() {
                DigestMode::Nominal
            } else {
                self.mode
            },
            body: self.body,
            layout: self.layout,
        })
    }

    fn end(self) -> Result<(), DigestError> {
        Ok(())
    }
}

impl<Output: DigestOutput> ser::SerializeStructVariant for StructDigest<'_, '_, Output> {
    type Ok = ();
    type Error = DigestError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), DigestError> {
        ser::SerializeStruct::serialize_field(self, key, value)
    }

    fn end(self) -> Result<(), DigestError> {
        Ok(())
    }
}

/// Digest checked body meaning without cloning its locals, statements or identity tables.
///
/// An Incan docstring is a bare string expression at the head of a body and survives lowering as a leading
/// `StatementKind::Expr` whose operand is a string constant. Documentation does not change executable meaning and must
/// not enter the semantic digest.
///
/// Documentation remains output for published reference docs and manifest surfaces, so RFC 106 gives it a separate
/// `doc_digest`. This function detaches a leading docstring during serialization and restores it before returning,
/// including on a serialization error; every other field remains borrowed in place.
///
/// Only a leading bare string expression is documentation. A string expression anywhere else remains a real statement.
///
/// # Errors
///
/// Returns a serialization error after restoring the complete input body.
pub fn body_semantic_digest(body: &mut crate::body_ir::Body) -> Result<String, DigestError> {
    if body_docstring(body).is_none() {
        return projected_body_digest(body);
    }
    let docstring = Arc::make_mut(&mut body.block).stmts.remove(0);
    let digest = projected_body_digest(body);
    Arc::make_mut(&mut body.block).stmts.insert(0, docstring);
    digest
}

/// Hash every retained body field through typed nominal leaves and a stable binding inventory. Serde's IncanType
/// enum boundaries select nominal references, including nested generic heads, while ordinary strings remain exact.
/// Executable carriers and the input body are never rewritten. The profile separates earlier positional digests.
fn projected_body_digest(body: &crate::body_ir::Body) -> Result<String, DigestError> {
    let context = SourceSignatureContext {
        nominals: &body.named_type_identities,
        binders: &body.type_parameters,
    };
    scoped_digest(body, &context, b"incan.checked-body/2", false)
}

/// Hash `value`'s meaning under `profile`, with nominals and type parameters bound through `context`, as
/// `sha256:<hex>`. With `layout`, an unbound nominal carrier is refused and the fields a layout witness digests
/// separately are skipped.
pub(crate) fn scoped_digest<T: ?Sized + Serialize>(
    value: &T,
    context: &SourceSignatureContext<'_>,
    profile: &[u8],
    layout: bool,
) -> Result<String, DigestError> {
    let mut hasher = Sha256::new();
    update_delimited(&mut hasher, profile);
    value.serialize(DigestSerializer {
        hasher: &mut hasher,
        scope_bytes: None,
        mode: DigestMode::Meaning,
        body: Some(context),
        layout,
    })?;
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Digest a field-default or partial-default frame for a layout witness, in layout mode under the body's own bindings.
fn layout_body_digest(body: &crate::body_ir::Body) -> Result<String, DigestError> {
    let context = SourceSignatureContext {
        nominals: &body.named_type_identities,
        binders: &body.type_parameters,
    };
    scoped_digest(body, &context, b"incan.layout-body/1", true)
}

/// The specialization and complete checked version of a model, class or newtype, under its typed nominal bindings.
///
/// RFC 124 ignores physical source coordinates. The layout's generated symbol can contain such coordinates, while
/// the canonical source declaration, type arguments and all actual layout fields determine its meaning.
/// Each default frame owns an independent map of checked bindings.
///
/// # Errors
///
/// Returns an error when a referenced declaration lacks a stable identity or its checked fields cannot be serialized.
pub fn model_layout_witness(model: &crate::body_ir::NominalDeclaration) -> Result<(String, String), DigestError> {
    let context = SourceSignatureContext {
        nominals: &model.named_type_identities,
        binders: &model.type_parameters,
    };
    let specialization = model_specialization_digest(model)?;
    let declaration = scoped_digest(model, &context, b"incan.model-layout/1", true)?;
    let default = model
        .field_default_body
        .as_deref()
        .map(layout_body_digest)
        .transpose()?;
    let partials = model
        .method_partial_defaults
        .iter()
        .map(|partial| layout_body_digest(&partial.frame))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((specialization, semantic_digest(&(declaration, default, partials))?))
}

/// The type arguments that close a model, class or newtype, under its typed nominal bindings.
///
/// # Errors
///
/// Returns an error when a referenced declaration lacks a stable identity.
pub fn model_specialization_digest(model: &crate::body_ir::NominalDeclaration) -> Result<String, DigestError> {
    let context = SourceSignatureContext {
        nominals: &model.named_type_identities,
        binders: &model.type_parameters,
    };
    scoped_digest(
        &model.native_type_arguments,
        &context,
        b"incan.layout-arguments/1",
        true,
    )
}

/// The meaning of one default that `frame` declares: its computation and the first `locals` checked local types, which
/// are the ones the computation addresses. The frame's name, its other defaults and its body are not part of it.
///
/// # Errors
///
/// Returns an error when the computation cannot be serialized.
pub fn default_computation_digest(
    frame: &crate::body_ir::Body,
    computation: &crate::body_ir::DefaultComputation,
    locals: usize,
) -> Result<String, DigestError> {
    let types: Vec<_> = frame.locals.iter().take(locals).map(|local| &local.ty).collect();
    let context = SourceSignatureContext {
        nominals: &frame.named_type_identities,
        binders: &frame.type_parameters,
    };
    scoped_digest(&(computation, types), &context, b"incan.default-computation/1", false)
}

/// The receiver and type arguments that close `frame`, by which copies of one declaration differ.
///
/// # Errors
///
/// Returns an error when a closing type cannot be serialized.
pub fn frame_closing_digest(frame: &crate::body_ir::Body) -> Result<String, DigestError> {
    let context = SourceSignatureContext {
        nominals: &frame.named_type_identities,
        binders: &frame.type_parameters,
    };
    let closing = (
        &frame.nominal_instantiation,
        &frame.trait_default_instantiation,
        frame.declaring_receiver_type(),
    );
    scoped_digest(&closing, &context, b"incan.frame-closing/1", false)
}

/// The specialization and complete checked version of an enum under its actual source binding map.
///
/// # Errors
///
/// Returns an error when a referenced declaration lacks a stable identity or its checked fields cannot be serialized.
pub fn enum_layout_witness(declaration: &crate::body_ir::EnumDeclaration) -> Result<(String, String), DigestError> {
    let context = SourceSignatureContext {
        nominals: &declaration.named_type_identities,
        binders: &declaration.type_parameters,
    };
    let specialization = scoped_digest(
        &declaration.native_type_arguments,
        &context,
        b"incan.layout-arguments/1",
        true,
    )?;
    let version = scoped_digest(declaration, &context, b"incan.enum-layout/1", true)?;
    Ok((specialization, version))
}

/// Extract a body's docstring, if it has one.
///
/// The counterpart to [`body_semantic_digest`]: what that excludes, this returns, so a caller can compute RFC
/// 106's separate `doc_digest` over the same definition of what documentation is.
pub fn body_docstring(body: &crate::body_ir::Body) -> Option<&str> {
    use crate::body_ir::{Constant, Operand, StatementKind};

    match &body.block.stmts.first()?.kind {
        StatementKind::Expr {
            value: Operand::Constant(Constant::Str(text)),
        } => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Serialize, semantic_digest};
    use crate::body_ir::{ArgumentBinding, ConstructorTarget};
    use crate::{CanonicalSymbolId, CompilerNodeId, HirSourceSpan, SemanticSourceTargetKind};

    /// Adjacent variable-length values must not be able to run together.
    ///
    /// Without a length between them, the pair `("ab", "c")` encodes to the same bytes as `("a", "bc")`: two
    /// parameter names differing only in where the boundary falls would share a digest, and a rename that moved a
    /// character across that boundary would be invisible. This is under-invalidation, which yields a wrong build.
    #[test]
    fn adjacent_values_are_length_delimited() -> Result<(), Box<dyn std::error::Error>> {
        // The collision needs the string tag byte to appear *inside* the content, otherwise the tag itself
        // happens to act as a delimiter and the case proves nothing. `\r` is 0x0d, the string tag, and a
        // carriage return in a source literal or docstring is entirely ordinary.
        //
        // Without a length, both of these encode to the same six bytes:
        //   0x0d 'a' 0x0d 'b' 0x0d 'c'
        let split_late = vec!["a\rb".to_string(), "c".to_string()];
        let split_early = vec!["a".to_string(), "b\rc".to_string()];
        assert_ne!(
            semantic_digest(&split_late)?,
            semantic_digest(&split_early)?,
            "two values differing only in where the boundary falls must not share a digest"
        );
        Ok(())
    }

    /// A field's name must reach the digest, so moving a value between two same-typed fields is a change.
    ///
    /// Without the name, a struct is just its values in order, and swapping two same-typed fields — a real
    /// behavioral change — produces an identical digest.
    #[test]
    fn field_names_reach_the_digest() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Serialize)]
        struct Pair {
            first: u32,
            second: u32,
        }
        #[derive(Serialize)]
        struct Renamed {
            third: u32,
            fourth: u32,
        }
        assert_ne!(
            semantic_digest(&Pair { first: 1, second: 2 })?,
            semantic_digest(&Renamed { third: 1, fourth: 2 })?,
            "differently named fields holding the same values must differ"
        );
        assert_ne!(
            semantic_digest(&Pair { first: 1, second: 2 })?,
            semantic_digest(&Pair { first: 2, second: 1 })?,
            "swapping two same-typed field values must be a change"
        );
        Ok(())
    }

    /// Differently shaped values holding identical payload bytes must not collide.
    #[test]
    fn type_tags_separate_same_bytes_in_different_shapes() -> Result<(), Box<dyn std::error::Error>> {
        assert_ne!(semantic_digest(&Some("x"))?, semantic_digest(&"x")?);
        assert_ne!(semantic_digest(&1u32)?, semantic_digest(&1i32)?);
        assert_ne!(semantic_digest(&vec!["x"])?, semantic_digest(&"x")?);
        #[derive(Serialize)]
        struct Located {
            span: crate::HirSourceSpan,
        }
        let authored = Located {
            span: crate::HirSourceSpan::new(1, 2),
        };
        let moved = Located {
            span: crate::HirSourceSpan::new(10, 20),
        };
        let generated = Located {
            span: authored.span.with_expansion(Some([1; 32])),
        };
        let other = Located {
            span: authored.span.with_expansion(Some([2; 32])),
        };
        assert_eq!(semantic_digest(&authored)?, semantic_digest(&moved)?);
        assert_ne!(semantic_digest(&authored)?, semantic_digest(&generated)?);
        assert_ne!(semantic_digest(&generated)?, semantic_digest(&other)?);
        let mut constructor = ConstructorTarget {
            name: "Value".into(),
            canonical: Some(CanonicalSymbolId::module_declaration(
                vec!["app".into()],
                "Value",
                SemanticSourceTargetKind::Model,
                HirSourceSpan::new(1, 2),
            )),
            direct_declaration_id: Some(CompilerNodeId::declaration_span("app", 1, 2)),
            canonical_field_layout: Some(Vec::new()),
            binding: ArgumentBinding::resolved_positional(0),
        };
        let before = semantic_digest(&constructor)?;
        constructor.direct_declaration_id = Some(CompilerNodeId::declaration_span("app", 10, 20));
        assert_eq!(before, semantic_digest(&constructor)?);
        constructor.direct_declaration_id = None;
        assert_ne!(before, semantic_digest(&constructor)?);
        Ok(())
    }

    /// An enum variant contributes its name, so reordering variants in the source is not a change.
    #[test]
    fn variant_identity_is_by_name_not_index() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Serialize)]
        enum First {
            #[allow(dead_code)]
            Alpha,
            Beta,
        }
        #[derive(Serialize)]
        enum Reordered {
            Beta,
            #[allow(dead_code)]
            Alpha,
        }
        assert_eq!(semantic_digest(&First::Beta)?, semantic_digest(&Reordered::Beta)?);
        Ok(())
    }
}
