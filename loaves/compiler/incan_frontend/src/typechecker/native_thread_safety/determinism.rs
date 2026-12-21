//! The native observations of a structural proof do not depend on hash-table iteration.

use super::{ResolvedType, TypeChecker, TypeInfo};
use crate::symbols::SymbolKind;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use internal_models_native::{CheckedFamily, encode_record, from_checker_fields};

/// Encode the native observations of the same proof across independently allocated nominal lookup tables.
#[test]
fn structural_proof_records_are_identical_across_nominal_maps() -> Result<(), Box<dyn std::error::Error>> {
    let template = crate::typechecker::body_check::records::fixture_record(
        "def answer() -> int:\n    return 1\n",
        "answer",
        false,
    )?;
    for (source, observes_probe) in [
        ("model Subject:\n    stop: int\n    probe: int\n", false),
        ("model Subject:\n    probe: int\n    stop: int\n", true),
        ("class Subject:\n    stop: int\n    probe: int\n", false),
        ("class Subject:\n    probe: int\n    stop: int\n", true),
        ("enum Subject:\n    Stop(int)\n    Probe(int)\n", false),
        ("enum Subject:\n    Probe(int)\n    Stop(int)\n", true),
    ] {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut baseline = None;
        for _ in 0..64 {
            let mut checker = TypeChecker::new();
            checker
                .check_test_program(&program)
                .map_err(|errors| format!("{errors:?}"))?;
            let id = checker.symbols.lookup("Subject").ok_or("missing nominal")?;
            let symbol = checker.symbols.get_mut(id).ok_or("missing nominal symbol")?;
            let SymbolKind::Type(info) = &mut symbol.kind else {
                return Err("not a nominal".into());
            };
            let stop = ResolvedType::Generic(
                collections::as_str(CollectionTypeId::Generator).into(),
                vec![ResolvedType::Int],
            );
            let probe = ResolvedType::RustPath("demo::Probe".into());
            match info {
                TypeInfo::Model(info) => {
                    info.fields.get_mut("stop").ok_or("missing stop")?.ty = stop;
                    info.fields.get_mut("probe").ok_or("missing probe")?.ty = probe;
                }
                TypeInfo::Class(info) => {
                    info.fields.get_mut("stop").ok_or("missing stop")?.ty = stop;
                    info.fields.get_mut("probe").ok_or("missing probe")?.ty = probe;
                }
                TypeInfo::Enum(info) => {
                    *info.variant_fields.get_mut("Stop").ok_or("missing stop")? = vec![stop];
                    *info.variant_fields.get_mut("Probe").ok_or("missing probe")? = vec![probe];
                }
                _ => return Err("unexpected nominal kind".into()),
            }
            checker.native_queries.rust_record_reads.take();
            for marker in ["Send", "Sync"] {
                assert_eq!(
                    checker.native_thread_safety(&ResolvedType::Named("Subject".into()), marker),
                    Some(false)
                );
            }
            let mut fields = template.clone();
            checker
                .native_queries
                .rust_record_reads
                .borrow()
                .project(&mut fields.rows);
            let probe_read = fields.rows.iter().any(|row| {
                row.first().is_some_and(|tag| tag == "native-read")
                    && row.get(2).is_some_and(|path| path == "demo::Probe")
            });
            assert_eq!(probe_read, observes_probe);
            fields.rows[1..].sort();
            let record = from_checker_fields(&fields, CheckedFamily::Final).map_err(|error| format!("{error:?}"))?;
            let encoded = encode_record(&record).map_err(|error| format!("{error:?}"))?;
            match &baseline {
                Some(previous) => assert!(&encoded == previous, "proof observations changed: {source}"),
                None => baseline = Some(encoded),
            }
        }
    }
    forwarded_proof_records(&template)?;
    Ok(())
}

/// Compare proof bytes with independently collected forwarded adoptions in both insertion orders.
fn forwarded_proof_records(template: &internal_models_native::CheckerFields) -> Result<(), Box<dyn std::error::Error>> {
    let source = "type First = newtype int\ntype Other = newtype int\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut baseline = None;
    for index in 0..64 {
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let names = if index % 2 == 0 {
            ["First", "Other"]
        } else {
            ["Other", "First"]
        };
        for name in names {
            let id = checker.symbols.lookup(name).ok_or("missing rusttype")?;
            let symbol = checker.symbols.get_mut(id).ok_or("missing rusttype symbol")?;
            let SymbolKind::Type(TypeInfo::Newtype(info)) = &mut symbol.kind else {
                return Err("not a newtype".into());
            };
            info.is_rusttype = true;
            info.underlying = ResolvedType::RustPath(format!("demo::{name}"));
            checker
                .type_info
                .rust
                .rusttype_forwarded_trait_adoptions
                .insert((name.into(), "Send".into()));
        }
        checker.native_queries.rust_record_reads.take();
        assert_eq!(
            checker.native_thread_safety(&ResolvedType::RustPath("demo::First".into()), "Send"),
            Some(true)
        );
        let mut fields = template.clone();
        checker
            .native_queries
            .rust_record_reads
            .borrow()
            .project(&mut fields.rows);
        fields.rows[1..].sort();
        let record = from_checker_fields(&fields, CheckedFamily::Final).map_err(|error| format!("{error:?}"))?;
        let encoded = encode_record(&record).map_err(|error| format!("{error:?}"))?;
        match &baseline {
            Some(previous) => assert!(&encoded == previous, "forwarded proof observations changed"),
            None => baseline = Some(encoded),
        }
    }
    Ok(())
}
