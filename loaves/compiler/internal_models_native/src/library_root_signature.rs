//! Checked exported signatures and the compiler's existing callable, field, and type descriptions.

use std::sync::LazyLock;

use internal_models_bindings::Description;

use crate::callable_schema::shape_function_export;
use crate::crumb_rows::{ModelField, description_field_with_absence, model_description, model_description_with};
use crate::library_declaration_rows::LibraryDeclarationKind as Kind;
use crate::library_signature_wire::{ROOT_SIGNATURE, SignatureWire};
use crate::namespace_rows::{NamespaceAtom, NamespaceField};
use crate::namespace_schema::{METHOD_READ_DECORATORS, library_signature_descriptions};
use crate::plan_wire_rows::{PreparedWireReader, enum_schema, variant_schema};

const ROOT: &[u8] = b"libexp\0";
const EXPORT: &[u8] = b"export";
const VARIANTS: &[u8] = b"libexv\0";
// Use the checked callable's argument selector so the schema can complete an omitted result dependency.
const VALUE: &[u8; 6] = b"\xcc\x1d\x0d\xe5\xa7\x73";
const ROOT_KINDS: [(Kind, &[u8; 6], &str); 12] = [
    (Kind::Alias, b"alias_", "record@6c626578616c"),
    (Kind::Partial, b"partl_", "record@6c6265787074"),
    (Kind::Model, b"model_", "record@6c6265786d64"),
    (Kind::Class, b"class_", "record@6c626578636c"),
    (Kind::Function, b"\xc8\x03\x71\x03\x02\xd5", "record@bc0afdf0b3ec"),
    (Kind::Trait, b"trait_", "record@6c6265787472"),
    (Kind::Enum, b"enum__", "record@6c626578656e"),
    (Kind::TypeAlias, b"tyalis", "record@2fa968c701a3"),
    (Kind::Newtype, b"newtyp", "record@6c6265786e74"),
    (Kind::Const, b"const_", "record@6c6265787661"),
    (Kind::Static, b"static", "record@6c6265787661"),
    (Kind::MadePrivateType, b"privat", "record@6c6265787076"),
];

static READERS: [LazyLock<Result<SignatureWire, String>>; 2] =
    [LazyLock::new(|| prepare(false)), LazyLock::new(|| prepare(true))];

/// Prepare only the property fields carried by the selected current declaration profile.
fn prepare(properties: bool) -> Result<SignatureWire, String> {
    let mut schemas = library_signature_descriptions(properties);
    schemas.extend([
        shape_function_export(true),
        model_description(
            ROOT,
            "compiler.library.root-signature/1",
            &[ModelField::new(EXPORT, "export", "enum@6c6962657876")],
        ),
        enum_schema(
            VARIANTS,
            "compiler.library.root-signature.kind/1",
            ROOT_KINDS
                .iter()
                .map(|(kind, identity, storage)| {
                    variant_schema(*identity, kind.name(), &[ModelField::new(VALUE, "value", storage)])
                })
                .collect(),
        ),
        shape_alias(),
        shape_partial(),
        shape_model(),
        shape_class(),
        shape_trait(properties),
        shape_enum(),
        shape_newtype(),
        shape_value(),
        shape_private(),
        shape_method(),
        shape_requirement(),
    ]);
    SignatureWire::prepare(
        ROOT_SIGNATURE,
        PreparedWireReader::create(ROOT, &schemas, "compiled Loaf root declaration")?,
    )
}

/// Project one exported signature under its checked declaration kind.
pub fn encode(kind: Kind, mut value: NamespaceAtom) -> Result<Vec<u8>, String> {
    let properties = crate::property_signature_projection::extended(&value);
    crate::property_signature_projection::project(&mut value, properties)?;
    let root = fields(
        identity(b"export"),
        NamespaceAtom::Alternative(
            variant(kind)?,
            vec![NamespaceField {
                identity: identity(VALUE),
                value,
            }],
        ),
    );
    READERS[usize::from(properties)]
        .as_ref()
        .map_err(Clone::clone)?
        .encode(&root)
}

/// Verify the root, actual alternative, and member identity before exposing the export.
pub fn decode(kind: Kind, bytes: &[u8]) -> Result<NamespaceAtom, String> {
    let (properties, reader) = selected(bytes)?;
    let root = reader.decode(bytes)?;
    let NamespaceAtom::Fields(fields) = root else {
        return Err("invalid compiled export root".into());
    };
    let NamespaceAtom::Alternative(selected, fields) = take_field(fields, identity(b"export"))? else {
        return Err("invalid compiled export kind".into());
    };
    if selected != variant(kind)? {
        return Err("compiled export differs from its selected declaration kind".into());
    }
    let mut value = take_field(fields, identity(VALUE))?;
    crate::property_signature_projection::restore(&mut value, properties)?;
    Ok(value)
}

/// Hash the current typed signature by its declared canonical fields, leaving documentation and positions out.
pub(crate) fn canonical_digest(bytes: &[u8]) -> Result<Vec<u8>, String> {
    selected(bytes)?.1.canonical_digest(bytes)
}

/// Select the current profile by its exact model identity; no decoder retries a different shape.
fn selected(bytes: &[u8]) -> Result<(bool, &'static SignatureWire), String> {
    for properties in [false, true] {
        let reader = READERS[usize::from(properties)].as_ref().map_err(Clone::clone)?;
        if reader.matches(bytes) {
            return Ok((properties, reader));
        }
    }
    let expected = [false, true]
        .into_iter()
        .map(|properties| {
            READERS[usize::from(properties)]
                .as_ref()
                .map(SignatureWire::form)
                .map_err(Clone::clone)
        })
        .collect::<Result<Vec<_>, String>>()?;
    Err(format!(
        "selected root signature has form {}; expected {}",
        SignatureWire::observed(bytes),
        expected.join(" or "),
    ))
}

/// Preserve the registered export kind's stable identity.
fn variant(kind: Kind) -> Result<u64, String> {
    ROOT_KINDS
        .iter()
        .find(|(candidate, _, _)| *candidate == kind)
        .map(|(_, selector, _)| identity(selector))
        .ok_or("unregistered compiled export kind".into())
}

/// Move the single typed field of the root or selected alternative into its reader.
fn take_field(fields: Vec<NamespaceField>, expected: u64) -> Result<NamespaceAtom, String> {
    let Ok([field]) = <[NamespaceField; 1]>::try_from(fields) else {
        return Err("invalid compiled export field set".into());
    };
    if field.identity != expected {
        return Err("invalid compiled export field identity".into());
    }
    Ok(field.value)
}

/// Form one declared record member without copying its payload.
fn fields(selector: u64, value: NamespaceAtom) -> NamespaceAtom {
    NamespaceAtom::Fields(vec![NamespaceField {
        identity: selector,
        value,
    }])
}

/// Convert the six-byte registered selector into the bridge's numeric field identity.
fn identity(selector: &[u8; 6]) -> u64 {
    let [a, b, c, d, e, f] = *selector;
    u64::from_be_bytes([0, 0, a, b, c, d, e, f])
}

/// The shared checked name field.
fn name_field() -> ModelField {
    ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string")
}

/// The shared checked generics field.
fn generics_field() -> ModelField {
    ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@80549e0eb490>")
}

/// The shared checked traits field.
fn traits_field() -> ModelField {
    ModelField::new(b"\x9e\x27\x94\x08\x61\xd7", "traits", "list<string>")
}

/// The shared checked adoptions field.
fn adoptions_field() -> ModelField {
    ModelField::new(
        b"\x81\x2f\xff\x9c\x3c\xf4",
        "trait_adoptions",
        "list<record@520b906148ca>",
    )
}

/// The shared checked derives field.
fn derives_field() -> ModelField {
    ModelField::new(b"\xa8\x8f\xe6\xec\x61\x15", "derives", "list<string>")
}

/// Whether the declaration's values hold a borrow, as its own module answered it.
fn stored_borrows_field() -> ModelField {
    ModelField::new(
        b"\x2b\x59\x65\xbf\x72\x73",
        "stored_borrows",
        "option<record@468af221f671>",
    )
}

/// Every builtin derive that the declaration provides, as its own module resolved them.
fn builtin_derives_field() -> ModelField {
    ModelField::new(b"\x26\x27\x27\x72\x2d\xdd", "builtin_derives", "list<string>")
}

/// Whether an unlisted builtin derive is known to be absent.
fn derive_list_complete_field() -> ModelField {
    ModelField::new(b"\xe2\x6e\x78\xf2\x9e\xae", "derive_list_complete", "boolean")
}

/// The shared checked fields field.
fn fields_field() -> ModelField {
    ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@54738c6fe61a>")
}

/// The shared checked properties field.
fn properties_field() -> ModelField {
    ModelField::new(b"\x96\xad\xb9\x24\x52\x86", "properties", "list<record@65a8153729b5>")
}

/// The shared checked methods field.
fn methods_field() -> ModelField {
    ModelField::new(b"\x3f\x38\x67\x31\x3a\x9d", "methods", "list<record@6c6265786d74>")
}

/// The shared checked params field.
fn params_field() -> ModelField {
    ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@5e91aed5a32f>")
}

/// The shared checked return field.
fn return_field() -> ModelField {
    ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@20bf1c617420")
}

/// The shared checked async field.
fn async_field() -> ModelField {
    ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean")
}

/// The shared checked target path field.
fn target_path_field() -> ModelField {
    ModelField::new(b"\xab\x80\x1b\xe6\x56\xe0", "target_path", "list<string>")
}

/// The shared checked type field.
fn type_field() -> ModelField {
    ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@20bf1c617420")
}

/// A public binding and any callable or nominal type it projects.
fn shape_alias() -> Description {
    model_description(
        b"lbexal\0",
        "compiler.library.root-signature.alias/1",
        &[
            name_field(),
            target_path_field(),
            ModelField::new(
                b"\x99\x5c\x29\x0c\xb5\x9e",
                "projected_function",
                "option<record@bc0afdf0b3ec>",
            ),
            ModelField::new(
                b"\xf7\xea\x57\x60\x4f\x28",
                "projected_type",
                "option<enum@20bf1c617420>",
            ),
        ],
    )
}

/// A partial preset with its already checked target and callable signature.
fn shape_partial() -> Description {
    model_description(
        b"lbexpt\0",
        "compiler.library.root-signature.partial/1",
        &[
            name_field(),
            target_path_field(),
            ModelField::new(b"\xc6\x63\xf7\xf6\x0c\x47", "target_kind", "enum@73f5c6309ed9"),
            ModelField::new(b"\x47\x00\x15\x3d\x9b\xe6", "presets", "list<record@29479cd61f71>"),
            generics_field(),
            params_field(),
            return_field(),
            async_field(),
        ],
    )
}

/// Public storage, traits and callables of a model.
fn shape_model() -> Description {
    model_description(
        b"lbexmd\0",
        "compiler.library.root-signature.model/3",
        &[
            name_field(),
            generics_field(),
            traits_field(),
            adoptions_field(),
            derives_field(),
            stored_borrows_field(),
            builtin_derives_field(),
            derive_list_complete_field(),
            fields_field(),
            properties_field(),
            methods_field(),
        ],
    )
}

/// Public storage, inheritance and callables of a class.
fn shape_class() -> Description {
    model_description(
        b"lbexcl\0",
        "compiler.library.root-signature.class/3",
        &[
            name_field(),
            generics_field(),
            ModelField::new(b"\x8e\x7c\xe7\x6b\x88\xcc", "extends", "option<string>"),
            traits_field(),
            adoptions_field(),
            derives_field(),
            stored_borrows_field(),
            builtin_derives_field(),
            derive_list_complete_field(),
            fields_field(),
            properties_field(),
            methods_field(),
        ],
    )
}

/// Public trait requirements, inherited traits and method and property contracts.
fn shape_trait(properties: bool) -> Description {
    let mut fields = vec![
        name_field(),
        ModelField::new(b"\x2a\x12\xf5\x01\x68\xc9", "source_name", "option<string>"),
        generics_field(),
        ModelField::new(b"\x4b\x4a\x86\x41\x6d\x45", "supertraits", "list<record@520b906148ca>"),
        ModelField::new(b"\xb9\x01\x4e\xaa\xb6\x26", "requires", "list<record@6c6265787271>"),
        methods_field(),
    ];
    if properties {
        fields.insert(fields.len() - 1, properties_field());
    }
    model_description(b"lbextr\0", "compiler.library.root-signature.trait/1", &fields)
}

/// Public enum storage, backing type, variant aliases and methods.
fn shape_enum() -> Description {
    model_description(
        b"lbexen\0",
        "compiler.library.root-signature.enum/3",
        &[
            name_field(),
            generics_field(),
            traits_field(),
            adoptions_field(),
            ModelField::new(b"\x21\xf5\x02\x67\xa8\xad", "value_type", "option<enum@e7ec50d67734>"),
            ModelField::new(b"\x6f\x72\x64\x6b\x65\x79", "ordinal_type_identity", "option<string>"),
            ModelField::new(b"\xda\xd5\x69\xe1\x01\xad", "variants", "list<record@e6d8ddf01bb1>"),
            ModelField::new(
                b"\x39\xce\x61\x5d\xb6\x80",
                "variant_aliases",
                "list<record@1676180aeebd>",
            ),
            methods_field(),
            derives_field(),
            stored_borrows_field(),
            builtin_derives_field(),
            derive_list_complete_field(),
        ],
    )
}

/// Public newtype storage, constraints and callable methods.
fn shape_newtype() -> Description {
    model_description(
        b"lbexnt\0",
        "compiler.library.root-signature.newtype/4",
        &[
            name_field(),
            generics_field(),
            traits_field(),
            adoptions_field(),
            derives_field(),
            stored_borrows_field(),
            builtin_derives_field(),
            derive_list_complete_field(),
            ModelField::new(b"\x29\x09\xd5\xc5\x14\x27", "automatic_derives_listed", "boolean"),
            ModelField::new(b"\x46\xc9\x03\x9d\x0e\x71", "is_rusttype", "boolean"),
            ModelField::new(b"\x34\x2c\x8c\x61\xe6\x79", "underlying", "enum@20bf1c617420"),
            ModelField::new(b"\x98\x43\xd5\x51\x67\xfc", "checked_constructor", "option<string>"),
            ModelField::new(b"\xe2\x25\x06\x3b\x94\x4e", "constraints", "list<record@546b40d95499>"),
            ModelField::new(b"\x49\xb1\x73\x28\x06\x31", "implicit_coercion_enabled", "boolean"),
            methods_field(),
        ],
    )
}

/// A named constant or static's public type, with storage selected separately.
fn shape_value() -> Description {
    model_description(
        b"lbexva\0",
        "compiler.library.root-signature.value/1",
        &[name_field(), type_field()],
    )
}

/// The stable owner and checked migration facts of a made-private type.
fn shape_private() -> Description {
    model_description(
        b"lbexpv\0",
        "compiler.library.root-signature.private-type/1",
        &[
            name_field(),
            ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
            ModelField::new(b"\x66\x61\x63\x74\x73\x5f", "facts", "record@aeee71bb1d3f"),
        ],
    )
}

/// One required stored field of a conforming type.
fn shape_requirement() -> Description {
    model_description(
        b"lbexrq\0",
        "compiler.library.root-signature.requirement/1",
        &[name_field(), type_field()],
    )
}

/// An exported method's checked ownership, specialization, visibility, and applications.
fn shape_method() -> Description {
    model_description_with(
        b"lbexmt\0",
        "compiler.library.root-signature.method/1",
        &[
            name_field(),
            ModelField::new(b"\x01\xb8\x01\x6f\xdc\xe4", "ownership", "option<enum@b8dfa1e04174>"),
            ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@f1bb070a87e5>"),
            ModelField::new(b"\x7d\x2f\xb3\xda\x93\xa0", "visibility", "enum@5d5609e25e89"),
            ModelField::new(b"\x2a\x7e\x64\x03\x5b\x19", "alias_of", "option<string>"),
            generics_field(),
            ModelField::new(
                b"\xd7\x3a\xe8\xbf\xc3\x9e",
                "owner_type_param_bounds",
                "list<record@80549e0eb490>",
            ),
            ModelField::new(b"\x81\xba\xe8\x76\xb7\x05", "receiver", "option<enum@01e4c4811dd1>"),
            params_field(),
            return_field(),
            async_field(),
            ModelField::new(b"\x44\xaa\x6c\xc3\x56\x75", "has_body", "boolean"),
            ModelField::new(
                b"\x74\x5f\x56\x2a\xc4\x0d",
                "made_private",
                "option<record@aeee71bb1d3f>",
            ),
            ModelField::new(
                b"\xdd\x45\x5b\x3c\xb6\xfd",
                "read_decorators",
                "list<tuple<record@28cdd429f7ec,list<enum@20bf1c617420>,enum@20bf1c617420,list<option<u64>>>>",
            ),
        ],
        |field| {
            let absence = if field.identity == METHOD_READ_DECORATORS.to_be_bytes()[2..] {
                "empty"
            } else {
                "required"
            };
            description_field_with_absence(field, absence)
        },
    )
}
