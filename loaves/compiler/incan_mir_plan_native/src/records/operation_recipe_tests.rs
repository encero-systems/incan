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
                effects: vec![0],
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

    frames[0].table.operations[0].effects[0] = 4;
    let malformed = encode_operation_recipe_root(&frame_views(&frames), &mut preserving_remap(), &[])?;
    assert!(matches!(
        decode_operation_recipe_root(malformed, &mut preserving_remap(), &[]),
        Err(why) if why.contains("absent effect")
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
            effects: vec![0],
        })
        .collect();
    let mut roots = Vec::new();
    let expected = [large];
    write_operation_recipe_roots(
        frame_views(&expected).into_iter(),
        &mut preserving_remap(),
        &[],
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
    let mut second = frame(4, CalleeKind::FormatValue(PlanType::StringRef, true), None);
    second.table.operations = first.table.operations.split_off(12_000);
    let expected = [first, second];
    let mut reader = OperationRecipeReader::default();
    let mut expected_frames = expected.iter();
    write_operation_recipe_roots(
        frame_views(&expected).into_iter(),
        &mut preserving_remap(),
        &[],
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
