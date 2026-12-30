//! Ported from internal_models/tests: constructor rows, checked types, checking bases and import closures, plan
//! entries, overload members, checker publication counts and manifest caches.

use crate::checked_types::{
    CheckedCallableParam, CheckedCallableParamKind, CheckedInputAccess, CheckedNumericType, CheckedPrimitiveType,
    CheckedRuntimeBuiltin, CheckedType, valid_checked_type,
};
use crate::checker_publication::{CheckerRecordCounts, decode_checker_counts, encode_checker_counts};
use crate::checker_record_models::CodecFault;
use crate::checker_records::{CHECKER_PROFILE, from_native_final_fields};
use crate::compiler_records::{CanonicalSymbolId, DeclarationKind, HirSourceSpan, SymbolNamespace, SymbolOrigin};
use crate::manifest_cache::{
    ManifestInventory, decode_manifest_cache, decode_manifest_inventory, encode_manifest_identity,
    encode_manifest_inventory, encode_manifest_inventory_cache,
};
use crate::namespace_order::{
    certified_namespace_order, checking_basis_key, encode_checking_basis, encode_import_closures, read_checking_basis,
    read_import_closures,
};
use crate::overload_members::{
    encode_method_lookups, encode_method_members, method_member_request, read_method_lookups, read_method_members,
};
use crate::record_scope::{ReadScope, RecordKey, RecordRead};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// Owned copies of string literals, for fixture rows.
fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// Name why one final record holding a single constructor row is refused, or return empty when it validates.
fn refused(family: &str, selector: &str, values: &[&str]) -> String {
    let root = format!("sha256:{}", "a".repeat(64));
    let mut row = strings(&[family, "node/Function/body/0/span", selector]);
    row.extend(strings(values));
    let rows = vec![
        strings(&["header", "function:main::value", &root, CHECKER_PROFILE]),
        row,
        strings(&["status", "", "refused", "false"]),
    ];
    match from_native_final_fields(&rows) {
        Ok(_) => String::new(),
        Err(CodecFault::Unsupported(name)) => name,
        Err(CodecFault::Malformed) => "malformed".into(),
        Err(other) => format!("other: {other:?}"),
    }
}

/// A final record's constructor field bindings and constructor-field requirements validate only with consistent counts
/// and indices, canonical integer spellings and a named owner.
#[test]
fn constructor_rows_refuse_a_malformed_binding() {
    assert_eq!(refused("constructor", "field-binding", &["2", "1", "0", "1", "1"]), "");
    assert_eq!(refused("constructor", "field-binding", &["2", "2", "1", "0", "0"]), "");
    assert_eq!(refused("requirement", "constructor-field", &["field", "owner"]), "");
    assert_eq!(
        refused("constructor", "field-binding", &["2", "1", "0", "0"]),
        "malformed"
    );
    assert_eq!(
        refused("constructor", "field-binding", &["2", "2", "0", "0", "0"]),
        "malformed"
    );
    assert_eq!(
        refused("constructor", "field-binding", &["3", "1", "0", "2", "2", "1"]),
        "malformed"
    );
    assert_eq!(
        refused("constructor", "field-binding", &["1", "1", "00", "0"]),
        "malformed"
    );
    assert_eq!(
        refused("constructor", "field-binding", &["1", "2", "0", "0"]),
        "malformed"
    );
    assert_eq!(refused("requirement", "constructor-field", &["field", ""]), "malformed");
    assert_eq!(refused("constructor", "arguments", &["0", "0", "0"]), "malformed");
}

/// All 22 checked type alternatives validate, and type variables, shared and mutable references, and a type's parameter
/// or result placement stay distinct.
#[test]
fn checked_types_retain_every_alternative() {
    let trait_identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(strings(&["contracts"])),
        declaration_name: "Readable".into(),
        kind: DeclarationKind::Trait,
        scope_discriminant: None,
        declaration_span: HirSourceSpan {
            file: "src/main.incn".into(),
            start: 4,
            end: 12,
            expansion: None,
        },
    };
    let parameter = |ty: CheckedType| CheckedCallableParam {
        name: Some("value".into()),
        ty,
        kind: CheckedCallableParamKind::Normal,
        has_default: true,
        is_partial_preset: true,
        is_mut: true,
        native_owned: true,
        input_access: CheckedInputAccess::Exclusive,
    };
    let var = || CheckedType::TypeVar("T".into());
    let types = vec![
        CheckedType::Never,
        CheckedType::Primitive(CheckedPrimitiveType::Numeric(CheckedNumericType::I64)),
        CheckedType::Named("Invoice".into()),
        CheckedType::Generic("Result".into(), vec![var(), var()]),
        CheckedType::Decimal(38, 4),
        CheckedType::Function(vec![parameter(var())], vec![var()]),
        CheckedType::TypeToken(vec![CheckedType::Named("Invoice".into())]),
        CheckedType::Tuple(vec![CheckedType::Primitive(CheckedPrimitiveType::Bool)]),
        var(),
        CheckedType::SelfType,
        CheckedType::Ref(vec![var()]),
        CheckedType::RefMut(vec![var()]),
        CheckedType::RustInteropPath("std::path::PathBuf".into()),
        CheckedType::NativeBuiltin(CheckedRuntimeBuiltin::ValidationError),
        CheckedType::Unsupported("opaque".into()),
        CheckedType::Infer,
        CheckedType::Unknown,
        CheckedType::NativeArray(vec![CheckedType::Primitive(CheckedPrimitiveType::Bytes)], u64::MAX),
        CheckedType::NativeTraitObject("std::fmt::Debug".into(), true, false),
        CheckedType::NativePointer(true, vec![CheckedType::NativeCChar]),
        CheckedType::NativeCChar,
        CheckedType::Trait(trait_identity),
    ];
    assert_eq!(types.len(), 22);
    assert!(types.iter().all(valid_checked_type));
    assert_ne!(var(), CheckedType::Named("T".into()));
    assert_ne!(CheckedType::Ref(vec![var()]), CheckedType::RefMut(vec![var()]));
    let owner_then_method = CheckedType::Function(vec![parameter(var())], vec![CheckedType::Ref(vec![var()])]);
    let method_then_owner = CheckedType::Function(vec![parameter(CheckedType::Ref(vec![var()]))], vec![var()]);
    assert_ne!(owner_then_method, method_then_owner);
}

/// A `stable` project record key for `owner` in the given family.
fn checked_key(family: &str) -> RecordKey {
    RecordKey {
        family: family.into(),
        identity_profile: "stable".into(),
        origin: "project".into(),
        identity: "owner".into(),
        facet: "checked".into(),
        context: "first".into(),
    }
}

/// A checking basis reads back only under its own output key, refuses raw bytes, and encodes only a full SHA-256 root.
#[test]
fn checking_basis_requires_the_matching_output_and_digest() -> Result<(), String> {
    let (local, settled) = (checked_key("local"), checked_key("final"));
    let root: String = Sha256::digest(b"completed receipt")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert!(checking_basis_key(&local)?.starts_with("incan.compiler.checking-basis/2\t"));
    let encoded = encode_checking_basis(&local, &root)?;
    assert!(encoded.starts_with(b"CRMB") && read_checking_basis(&local, &encoded)? == root);
    assert!(read_checking_basis(&settled, &encoded).is_err());
    assert!(read_checking_basis(&local, root.as_bytes()).is_err());
    assert!(encode_checking_basis(&local, &root[..12]).is_err());
    Ok(())
}

/// Import closures alone rank modules and certify which sources a module covers, and a closure naming an absent
/// supplier or a repeated module is refused.
#[test]
fn compiler_import_closures_certify_modules_without_namespace_bodies() -> Result<(), String> {
    let rows = vec![strings(&["helpers.incn"]), strings(&["main.incn", "helpers.incn"])];
    let imports: HashMap<String, Vec<String>> = read_import_closures(&encode_import_closures(&rows)?)?;
    let order = certified_namespace_order("app", &imports)?;
    assert_eq!((order["helpers.incn"].rank, order["main.incn"].rank), (0, 1));
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<HashSet<String>>();
    assert!(order["main.incn"].covers(&set(&["helpers.incn", "main.incn"]))?);
    assert!(!order["main.incn"].covers(&set(&["unrelated.incn"]))?);
    assert!(!order["helpers.incn"].covers(&set(&["main.incn", "helpers.incn"]))?);
    assert!(read_import_closures(&encode_import_closures(&[strings(&["main.incn", "absent.incn"])])?).is_err());
    assert!(
        read_import_closures(&encode_import_closures(&[
            strings(&["main.incn"]),
            strings(&["main.incn"])
        ])?)
        .is_err()
    );
    Ok(())
}

/// A method lookup's candidates round-trip, a member page reads only under its own receiver key, and unordered
/// candidates or an incomplete lookup are refused.
#[test]
fn only_a_complete_scoped_lookup_can_authenticate_overload_members() -> Result<(), String> {
    let rows = vec![strings(&[
        "reader",
        "main",
        "Describable",
        "describe",
        "signature:int",
        "signature:str",
    ])];
    let lookups = read_method_lookups(&encode_method_lookups(&rows)?)?;
    let candidates = lookups.groups["reader"][0].candidates.clone();
    assert_eq!(candidates, strings(&["signature:int", "signature:str"]));
    let member_key = |origin: &str| RecordKey {
        family: "overload-members".into(),
        identity_profile: "stable".into(),
        origin: origin.into(),
        identity: "main".into(),
        facet: "Describable.describe".into(),
        context: "instance".into(),
    };
    let scope = ReadScope {
        snapshot: "snapshot".into(),
        profile: "checking".into(),
    };
    let page = encode_method_members(&member_key("app"), &candidates)?;
    let RecordRead::Members(read) = read_method_members(&scope, &method_member_request(&member_key("app")), &page)
    else {
        return Err("missing lookup receipt".into());
    };
    assert!(read.value == b"signature:int\nsignature:str" && read.continuation == "end");
    let foreign = read_method_members(&scope, &method_member_request(&member_key("other-app")), &page);
    assert!(matches!(foreign, RecordRead::Failed(_)));
    assert!(encode_method_members(&member_key("app"), &strings(&["signature:str", "signature:int"])).is_err());
    assert!(read_method_lookups(&encode_method_lookups(&[strings(&["reader", "main"])])?).is_err());
    Ok(())
}

/// Checker publication counts round-trip byte for byte, while a repeated restored owner, a reusable count above the
/// total, or the version 1 JSON report is refused.
#[test]
fn checker_publication_round_trip() -> Result<(), String> {
    let counted = CheckerRecordCounts {
        all_declarations: 3,
        reusable_declarations: 2,
        summary: "2/3 reusable declarations".into(),
        artifact_refusals: HashMap::from([("a".to_owned(), 2), ("z".to_owned(), 1)]),
        restored: strings(&["main"]),
        restored_body_ir: strings(&["other"]),
    };
    let encoded = encode_checker_counts(&counted)?;
    assert!(encoded.starts_with(b"CRMB"));
    let restored = decode_checker_counts(&encoded)?;
    assert_eq!(restored, counted);
    let repeated = CheckerRecordCounts {
        all_declarations: 2,
        reusable_declarations: 2,
        restored_body_ir: strings(&["main", "main"]),
        ..CheckerRecordCounts::default()
    };
    assert!(encode_checker_counts(&repeated).is_err());
    assert_eq!(encode_checker_counts(&restored)?, encoded);
    assert!(decode_checker_counts(br#"{"schema":"incan.checker-reuse/1"}"#).is_err());
    let excessive = CheckerRecordCounts {
        all_declarations: 1,
        reusable_declarations: 2,
        ..CheckerRecordCounts::default()
    };
    assert!(encode_checker_counts(&excessive).is_err());
    Ok(())
}

/// Retired opaque facts are absent even when their old generic envelope has an intact checksum.
#[test]
fn manifest_caches_require_declared_inventory() -> Result<(), String> {
    use crate::crumb_rows::{ModelField, encode_rows_within, model_description, operation_budget, required_value};
    use internal_models_bindings::{RowRecord, Value};

    let guard = Sha256::digest(b"observed source and compiler").to_vec();
    let digest = Sha256::digest(b"public manifest").to_vec();
    let key = b"lfmfct\x00";
    let payload = b"retired opaque facts";
    let mut checksum = Sha256::new();
    checksum.update(key);
    checksum.update(&guard);
    checksum.update(&digest);
    checksum.update(Sha256::digest(payload));
    let description = model_description(
        key,
        "incan.loaf-manifest-cache/facts/2",
        &[
            ModelField::new(b"check_", "checksum", "binary"),
            ModelField::new(b"guard_", "observed_generation", "binary"),
            ModelField::new(b"public", "manifest_digest", "binary"),
            ModelField::new(b"value_", "admitted_value", "binary"),
        ],
    );
    let earlier = encode_rows_within(
        &description,
        vec![RowRecord {
            key: key.to_vec(),
            value: Value::Record(vec![
                required_value(b"check_", Value::Binary(checksum.finalize().to_vec())),
                required_value(b"guard_", Value::Binary(guard.clone())),
                required_value(b"public", Value::Binary(digest)),
                required_value(b"value_", Value::Binary(payload.to_vec())),
            ]),
        }],
        8192,
        &mut operation_budget(8192 * 16)?,
    )?;
    assert!(decode_manifest_cache("facts", &guard, &earlier).is_err());
    Ok(())
}

/// Verify byte-stable inventory recovery and reject mismatched or changed retained evidence.
#[test]
fn retained_manifest_evidence() -> Result<(), String> {
    let guard = Sha256::digest(b"observed source and compiler").to_vec();
    let other = Sha256::digest(b"changed source or compiler").to_vec();
    let digest = Sha256::digest(b"public manifest").to_vec();
    let identity = encode_manifest_identity(&guard, &digest)?;
    assert!(identity.starts_with(b"CRMB"));
    assert_eq!(decode_manifest_cache("identity", &guard, &identity)?.digest, digest);
    assert!(decode_manifest_cache("identity", &other, &identity).is_err());
    assert!(decode_manifest_cache("facts", &guard, &identity).is_err());
    assert!(decode_manifest_cache("identity", &guard, b"{\"version\":1}").is_err());
    let row = ManifestInventory {
        name: "example".into(),
        version: "1.2.3".into(),
        features: strings(&["a", "b"]),
        vocabulary: true,
        operations: false,
        native_unions: true,
        rust_paths: strings(&["native::A", "native::B"]),
        declares_abi_cache: true,
        has_abi_cache: false,
        abi_digest: Some("sha256:abc".into()),
        install_digest: Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into()),
    };
    let summary = encode_manifest_inventory(&row)?;
    let envelope = encode_manifest_inventory_cache(&guard, &digest, &row)?;
    let recovered = decode_manifest_cache("inventory", &guard, &envelope)?;
    let decoded = decode_manifest_inventory(&recovered.payload)?;
    assert!(recovered.digest == digest && encode_manifest_inventory(&decoded)? == summary);
    assert_eq!(decoded, row);
    assert!(encode_manifest_inventory_cache(&other[..31], &digest, &row).is_err());
    assert!(encode_manifest_inventory_cache(&guard, &digest[..31], &row).is_err());
    let index = envelope
        .windows(summary.len())
        .position(|window| window == summary)
        .ok_or("inventory not stored")?;
    let mut damaged = envelope;
    damaged[index + summary.len() - 1] ^= 1;
    assert!(decode_manifest_cache("inventory", &guard, &damaged).is_err());
    Ok(())
}

/// Each structured call-artifact row validates whole; a row cut short or extended is refused.
#[test]
fn structured_call_artifacts_admit_only_complete_rows() {
    let dispatch = ["trait", "Describe", "some", "1", "helpers", "1", "str", "0", "false"];
    let display = [
        &["1", "Failure", "some", "method:main::message", "some"],
        &dispatch[..],
        &["true", "1", "Failure"],
    ];
    let rows: [(&str, &[&str]); 9] = [
        ("resolved_method_calls", &[&["describe"], &dispatch[..]].concat()),
        (
            "body_ir_reexport_calls",
            &[
                "function:lib::run",
                "1",
                "named",
                "value",
                "normal",
                "false",
                "false",
                "false",
                "int",
            ],
        ),
        (
            "body_ir_native_constructor_bindings",
            &["class:lib::Point", "3", "2", "2", "0", "1", "1"],
        ),
        (
            "body_ir_module_constructor_bindings",
            &["class:lib::Point", "2", "0", "2", "0", "1"],
        ),
        (
            "isinstance_targets",
            &[
                "node/Function/body/0/target",
                "some",
                "class:main::Item",
                "named",
                "Item",
            ],
        ),
        ("fixed_unpack_plans", &["positional", "2", "int", "str"]),
        ("fixed_unpack_plans", &["keyword", "2", "left", "right"]),
        (
            "compiler_generated_member_identities",
            &[
                "2",
                "method:main::A::__fields__",
                "class:main::A",
                "method",
                "__fields__",
                "method:main::B::__fields__",
                "class:main::B",
                "method",
                "__fields__",
            ],
        ),
        ("error_message_display_types", &display.concat()),
    ];
    for (selector, values) in rows {
        assert_eq!(refused("artifact-call", selector, values), "", "{selector}: {values:?}");
        for end in 0..values.len() {
            let cut = refused("artifact-call", selector, &values[..end]);
            assert_eq!(cut, "malformed", "{selector}: {:?}", &values[..end]);
        }
        let extended = [values, &["extra"]].concat();
        assert_eq!(
            refused("artifact-call", selector, &extended),
            "malformed",
            "{selector}: {extended:?}"
        );
    }
    assert_eq!(
        refused("artifact-call", "resolved_collection_constructors", &["Set"]),
        ""
    );
}

/// A structured call-artifact row keeps its order and its coverage: nothing repeats, and no field is left unbound.
#[test]
fn structured_call_artifacts_refuse_repeated_and_missing_entries() {
    let member = ["method:main::A::__fields__", "class:main::A", "method", "__fields__"];
    let rows: [(&str, &[&str]); 8] = [
        ("compiler_generated_member_identities", &["0"]),
        (
            "compiler_generated_member_identities",
            &[&["2"], &member[..], &member[..]].concat(),
        ),
        (
            "compiler_generated_member_identities",
            &["1", "function:main::a", "class:main::A", "function", "a"],
        ),
        (
            "error_message_display_types",
            &["1", "Failure", "none", "none", "true", "2", "Late", "Early"],
        ),
        (
            "body_ir_native_constructor_bindings",
            &["class:lib::Point", "2", "1", "0", "1", "0"],
        ),
        (
            "body_ir_native_constructor_bindings",
            &["class:lib::Point", "2", "1", "0", "0"],
        ),
        (
            "body_ir_native_constructor_bindings",
            &["class:lib::Point", "2", "0", "2", "1", "0"],
        ),
        ("resolved_collection_constructors", &["Basket"]),
    ];
    for (selector, values) in rows {
        assert_eq!(
            refused("artifact-call", selector, values),
            "malformed",
            "{selector}: {values:?}"
        );
    }
}
