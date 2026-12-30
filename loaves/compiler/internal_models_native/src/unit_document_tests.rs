use super::*;

/// A unit that sets every field, nested records included, so each selector is written and read.
fn every_field() -> UnitRecord {
    let capability = |name: &str| UnitCapabilityRecord {
        capability: name.to_owned(),
        version: ">=1".to_owned(),
    };
    UnitRecord {
        kind: "test".to_owned(),
        source: "/p/src/main.incn".to_owned(),
        program_entries: vec!["/p/src/tool.incn".to_owned()],
        test_batch: vec!["/p/tests/test_b.incn".to_owned()],
        project_library: Some("p".to_owned()),
        excluded_sources: vec!["/p/tests/test_a.incn".to_owned()],
        program_checks: true,
        project_root: "/p".to_owned(),
        source_root: "/p/src".to_owned(),
        package: "acme/p".to_owned(),
        native_crate: "__incan_lib_p".to_owned(),
        standalone_script: true,
        registry_id: Some("loaves.pub".to_owned()),
        version: "1.0.0".to_owned(),
        profile: "debug".to_owned(),
        checked_context: Some("context".to_owned()),
        checked_products: Some("/products".to_owned()),
        declared_features: vec!["fast".to_owned(), "slow".to_owned()],
        active_features: vec!["fast".to_owned()],
        loaves: vec![UnitLoafRecord {
            key: "db".to_owned(),
            name: "db".to_owned(),
            dir: "/p/target/db".to_owned(),
            standard: false,
            toolchain_provided: true,
            source_root: Some("/db/src".to_owned()),
            admitted_copy: true,
            native_crate: "__incan_lib_db".to_owned(),
        }],
        rust_crates: vec!["serde".to_owned()],
        contract_models: vec!["models.comic".to_owned()],
        c_headers: vec!["api.h".to_owned()],
        cloves: vec![UnitCloveRecord {
            name: "zlib".to_owned(),
            root: "/zlib".to_owned(),
            library: "z".to_owned(),
            public_headers: vec!["zlib.h".to_owned()],
            include: vec!["/zlib/include".to_owned()],
            cplusplus: true,
            compiler: "clang".to_owned(),
            configurations: vec![UnitCloveConfigurationRecord {
                name: "default".to_owned(),
                definitions: vec!["Z=1".to_owned()],
                archive: "/zlib/libz.a".to_owned(),
                identity: "sha256:00".to_owned(),
            }],
        }],
        c_abi_target: Some(UnitTargetRecord {
            target: "aarch64-linux-android".to_owned(),
            api_level: Some(34),
            deployment_target: Some("17.0".to_owned()),
            definitions: vec!["ANDROID".to_owned()],
            toolchain: Some(capability("ndk")),
            sdk: Some(capability("sdk")),
        }),
        vocab: Some("/vocab.crumb".to_owned()),
        vocab_entry: Some("src/vocab.incn".to_owned()),
        vocabulary: true,
        vocab_admissions: vec!["unit:1".to_owned()],
        vocab_policy: "locked-dependencies".to_owned(),
        vocab_desugarer: true,
        covered_by: vec![UnitCoverageRecord {
            loaf: "db".to_owned(),
            authority: "publisher:acme".to_owned(),
        }],
        not_prepared_loaves: vec!["words".to_owned()],
        rust_admission_refusals: vec![UnitRustRefusalRecord {
            krate: "native".to_owned(),
            reason: "stale".to_owned(),
            changed: vec!["sources".to_owned()],
            linked: vec!["native".to_owned()],
        }],
        trust_stop: "stop".to_owned(),
        externs: vec![UnitNativeCrateRecord {
            name: "runtime".to_owned(),
            path: "/runtime.rlib".to_owned(),
        }],
        search: vec!["/deps".to_owned()],
        search_index: Some("/index.crumb".to_owned()),
        rust_abi: vec!["/std.rustabi".to_owned()],
        graph_rust_demand: Some("/demand.crumb".to_owned()),
        toolchain_access: UnitAccessRecord {
            unstable_features: vec!["rustc_private".to_owned()],
            toolchain_components: vec!["rustc-dev".to_owned()],
            sysroot_dependencies: vec!["rustc_driver".to_owned()],
        },
    }
}

/// The record's bytes and its COMIC text both read back as the same record.
#[test]
fn unit_record_round_trips_through_bytes_and_comic_text() -> Result<(), String> {
    let fewest = UnitRecord {
        kind: "program".to_owned(),
        ..UnitRecord::default()
    };
    for unit in [every_field(), fewest] {
        let encoded = encode_unit_document(&unit)?;
        assert_eq!(decode_unit_document(&encoded)?, unit);
        let printed = unit_document_text(&encoded)?;
        assert!(
            printed.contains(&format!("{UNIT_RECORD_TEXT_PATH}.unit_descriptor << (")),
            "{printed}"
        );
        assert_eq!(read_unit_document_text(&printed)?, unit);
    }
    Ok(())
}

/// Text that is not the canonical print of this model is refused rather than read loosely.
#[test]
fn unit_text_of_another_shape_is_refused() -> Result<(), String> {
    let printed = unit_document_text(&encode_unit_document(&every_field())?)?;
    let altered = printed.replacen("standard: boolean", "standard: string", 1);
    assert_ne!(altered, printed);
    assert!(read_unit_document_text(&altered).is_err());
    Ok(())
}

/// A kind, a refusal reason or a changed input outside its closed set is refused when the record is written, and the
/// stored member is the enum alternative, which the text spells by name.
#[test]
fn closed_sets_are_stored_as_enum_alternatives() -> Result<(), String> {
    let printed = unit_document_text(&encode_unit_document(&every_field())?)?;
    assert!(
        printed.contains(&format!("{UNIT_RECORD_TEXT_PATH}.unit_kind = Enum {{")),
        "{printed}"
    );
    assert!(printed.contains("kind=test,"), "{printed}");
    assert!(!printed.contains("kind: string"), "{printed}");
    let mut unknown = every_field();
    unknown.kind = "script".to_owned();
    assert_eq!(
        encode_unit_document(&unknown).err().as_deref(),
        Some("unknown unit kind `script`")
    );
    let mut reason = every_field();
    reason.rust_admission_refusals[0].reason = "gone".to_owned();
    assert!(encode_unit_document(&reason).is_err());
    let mut changed = every_field();
    changed.rust_admission_refusals[0].changed = vec!["clock".to_owned()];
    assert!(encode_unit_document(&changed).is_err());
    Ok(())
}

/// The schema a toolchain manifest records is the record's model version.
#[test]
fn unit_schema_names_the_model_version() {
    assert_eq!(unit_schema(), UNIT_RECORD_PROFILE);
}
