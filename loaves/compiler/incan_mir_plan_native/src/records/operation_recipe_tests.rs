use internal_models_native::namespace_operation_sites::{LexicalComponent, OperationInput, SiteOrdinal};

use crate::nominal::{NominalKind, NominalReference, binding_remap, capture_remap, preserving_remap};
use crate::{CalleeKind, SourceSpan, SpanFile};

use super::{
    BorrowedOperationFrame, Callee, ExternalFunction, FormatOperation, FrameOperationRecipes, FrameOperationTable,
    LexicalSite, OperandAccess, OperandSource, OperationAddress, OperationEffect, OperationFrameOrigin,
    OperationFrameSelector, OperationOperand, OperationRecipe, OperationRecipeReader, OperationResult, OperationRoute,
    PlanType, decode_operation_recipe_root, encode_operation_recipe_root, write_operation_recipe_roots,
};

/// Put one format operation and its typed target behind an original statement and operand address.
fn frame(pending: usize, target: CalleeKind, external: Option<usize>) -> FrameOperationRecipes {
    FrameOperationRecipes {
        selector: OperationFrameSelector {
            pending,
            source: 1,
            origin: OperationFrameOrigin::Callable(3),
        },
        table: FrameOperationTable {
            sites: vec![LexicalSite {
                parent: None,
                component: LexicalComponent::Statement(2),
            }]
            .into(),
            effects: vec![OperationEffect::Target {
                callee: Callee {
                    kind: target,
                    span: SourceSpan {
                        file: SpanFile::new("recipe.incn".into()),
                        line: 3,
                        column: 7,
                    },
                },
                external,
                declaration: Some(0),
            }],
            operations: vec![OperationRecipe {
                address: OperationAddress {
                    site: SiteOrdinal(0),
                    input: OperationInput::FormatPart(1),
                },
                route: OperationRoute::Format(FormatOperation::Native(0)),
                operands: vec![OperationOperand {
                    source: OperandSource::Local(0),
                    access: OperandAccess::Shared,
                    ty: None,
                }],
                result: OperationResult::Temporary(PlanType::String),
            }],
        },
    }
}

/// Borrow the original prepared tables as the transport writer does.
fn frame_views(frames: &[FrameOperationRecipes]) -> Vec<BorrowedOperationFrame<'_>> {
    frames
        .iter()
        .map(|frame| BorrowedOperationFrame {
            selector: frame.selector,
            table: &frame.table,
        })
        .collect()
}

/// Keep the exact bound alias and the selected frame order across independent typed roots.
#[test]
fn operation_recipe_codec_keeps_bound_alias_and_empty_roots() -> Result<(), String> {
    let alias = "incan_stdlib::decode_utf8";
    let first = frame(3, CalleeKind::External(alias.into()), Some(0));
    let second = frame(7, CalleeKind::FormatValue(PlanType::StringRef, true), None);
    let external = ExternalFunction {
        path: alias.into(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::FrozenBytes],
        return_type: PlanType::String,
        span: SourceSpan {
            file: SpanFile::new("recipe.incn".into()),
            line: 3,
            column: 7,
        },
    };
    let frames = [first, second];
    let externals = [external];
    let empty = encode_operation_recipe_root(&[], &mut preserving_remap(), &externals)?;
    assert!(decode_operation_recipe_root(empty, &mut preserving_remap(), &externals)?.is_empty());
    let encoded = encode_operation_recipe_root(&frame_views(&frames), &mut preserving_remap(), &externals)?;
    assert!(decode_operation_recipe_root(encoded, &mut preserving_remap(), &externals)? == frames);
    let authored = frame(3, CalleeKind::External(alias.into()), None);
    let mut reader = OperationRecipeReader::default();
    let declared = [0];
    write_operation_recipe_roots(
        frame_views(std::slice::from_ref(&authored)).into_iter(),
        &mut preserving_remap(),
        &externals,
        |path| if path == alias { &declared } else { &[] },
        |root| {
            reader.read(root, &mut preserving_remap(), &externals, |restored| {
                assert!(restored == frames[0]);
                Ok(())
            })
        },
    )?;
    reader.finish()?;
    Ok(())
}

/// Reuse native type placement and reject an absent effect or a misplaced external.
#[test]
fn operation_recipe_codec_binds_nominals_and_checks_effect_references() -> Result<(), String> {
    let original = PlanType::Model(7, "Original".into());
    let mut frames = [frame(2, CalleeKind::FormatValue(original, true), None)];
    let mut capture = capture_remap();
    let encoded = encode_operation_recipe_root(&frame_views(&frames), &mut capture, &[])?;
    assert_eq!(capture.references.len(), 1);
    let mut binding = binding_remap(vec![NominalReference {
        kind: NominalKind::Model,
        index: 9,
        name: "Rebound".into(),
    }]);
    let [restored]: [_; 1] = decode_operation_recipe_root(encoded, &mut binding, &[])?
        .try_into()
        .map_err(|_| "native operation codec changed the frame count")?;
    assert!(matches!(
        &restored.table.effects[..],
        [OperationEffect::Target { callee: Callee { kind: CalleeKind::FormatValue(PlanType::Model(9, name), true), .. }, external: None, declaration: Some(0) }]
            if name == "Rebound"
    ));

    frames[0].table.operations[0].route = OperationRoute::Format(FormatOperation::Native(4));
    let malformed = encode_operation_recipe_root(&frame_views(&frames), &mut preserving_remap(), &[])?;
    assert!(matches!(
        decode_operation_recipe_root(malformed, &mut preserving_remap(), &[]),
        Err(why) if why.contains("invalid route reference")
    ));
    Ok(())
}

/// A large checked frame continues the same owner without restating its directory or losing prior effect references.
#[test]
fn operation_recipe_codec_continues_large_frames_in_bounded_roots() -> Result<(), String> {
    let mut large = frame(3, CalleeKind::FormatValue(PlanType::StringRef, true), None);
    large.table.operations = (0..24_000)
        .map(|part| OperationRecipe {
            address: OperationAddress {
                site: SiteOrdinal(0),
                input: OperationInput::FormatPart(part),
            },
            route: OperationRoute::Format(FormatOperation::Native(0)),
            operands: Vec::new(),
            result: OperationResult::None,
        })
        .collect();
    let mut roots = Vec::new();
    let expected = [large];
    write_operation_recipe_roots(
        frame_views(&expected).into_iter(),
        &mut preserving_remap(),
        &[],
        |_| &[],
        |root| {
            roots.push(root);
            Ok(())
        },
    )?;
    assert!(roots.len() > 1);

    let mut incomplete = OperationRecipeReader::default();
    let first = roots.first().ok_or("missing first operation root")?;
    incomplete.read(first.clone(), &mut preserving_remap(), &[], |_| {
        Err("partial frame reached its consumer".into())
    })?;
    assert!(incomplete.finish().is_err());

    let mut misplaced = OperationRecipeReader::default();
    let last = roots.last().ok_or("missing final operation root")?;
    assert!(
        misplaced
            .read(last.clone(), &mut preserving_remap(), &[], |_| Ok(()))
            .is_err()
    );

    let mut reader = OperationRecipeReader::default();
    let mut restored = Vec::new();
    for root in roots {
        reader.read(root, &mut preserving_remap(), &[], |frame| {
            restored.push(frame);
            Ok(())
        })?;
    }
    reader.finish()?;
    assert!(restored == expected);

    let [mut first]: [FrameOperationRecipes; 1] = restored
        .try_into()
        .map_err(|_| "large recipe did not restore one frame")?;
    first.table.sites = vec![
        first.table.sites[0],
        LexicalSite {
            parent: None,
            component: LexicalComponent::Statement(4),
        },
    ]
    .into();
    for operation in &mut first.table.operations[12_000..] {
        operation.address.site = SiteOrdinal(1);
    }
    verify_lexical_continuation(&first)?;

    let mut second = frame(4, CalleeKind::FormatValue(PlanType::StringRef, true), None);
    second.table.sites = std::sync::Arc::clone(&first.table.sites);
    second.table.operations = first.table.operations.split_off(12_000);
    let expected = [first, second];
    let mut reader = OperationRecipeReader::default();
    let mut expected_frames = expected.iter();
    write_operation_recipe_roots(
        frame_views(&expected).into_iter(),
        &mut preserving_remap(),
        &[],
        |_| &[],
        |root| {
            let expected = expected_frames.next().ok_or("unexpected additional recipe root")?;
            let mut owners = 0;
            reader.read(root, &mut preserving_remap(), &[], |restored| {
                assert!(restored == *expected);
                owners += 1;
                Ok(())
            })?;
            assert_eq!(owners, 1, "each fitting owner must be complete within one root");
            Ok(())
        },
    )?;
    assert!(expected_frames.next().is_none());
    reader.finish()?;
    Ok(())
}

/// Keep two individually fitting sites intact when their shared owner needs more than one root.
fn verify_lexical_continuation(frame: &FrameOperationRecipes) -> Result<(), String> {
    use crate::positions::WirePositions;
    use crate::records::schema_operation_recipe::ROOT;
    use crate::records::wire_operation_recipe::RecipePlacement;
    use crate::records::wire_schema::OPERATION_RECIPE_SCHEMA;
    use crate::wire::{read_list, read_owned_wire, wire_fields};

    let mut groups = Vec::new();
    let mut remap = preserving_remap();
    let mut placement = RecipePlacement {
        remap: &mut remap,
        externals: &[],
        positions: WirePositions::preserve(),
    };
    write_operation_recipe_roots(
        frame_views(std::slice::from_ref(frame)).into_iter(),
        &mut preserving_remap(),
        &[],
        |_| &[],
        |bytes| {
            let root = read_owned_wire(bytes, ROOT, &OPERATION_RECIPE_SCHEMA)?;
            let [frames] = wire_fields(&root, 1)? else {
                return Err("invalid test recipe root".into());
            };
            for part in read_list(&frames.value, |row| placement.read_part(row))? {
                let expected = SiteOrdinal(groups.len());
                assert_eq!(part.selector, frame.selector);
                assert_eq!(part.operations.len(), 12_000);
                assert!(
                    part.operations
                        .iter()
                        .all(|operation| operation.address.site == expected),
                    "a fitting lexical site was split across roots"
                );
                groups.push((part.sites.len(), part.effects.len(), part.last));
            }
            Ok(())
        },
    )?;
    assert_eq!(groups, [(2, 1, false), (0, 0, true)]);
    Ok(())
}
