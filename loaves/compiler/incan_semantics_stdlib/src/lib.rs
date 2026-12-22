//! Stdlib semantics pack for parser/typechecker/lowering dispatch.
//!
//! This crate provides [`StdlibSemanticsPack`], the default [`SurfaceSemanticsPack`] implementation that maps Incan's
//! language surface keywords and stdlib decorators to their pipeline behaviors.
//!
//! All compiler consumers share the complete pack. Source imports and provider catalogs determine which surface
//! constructs are available to a program; compiler build features do not change that contract.

use incan_lang::lang::decorators;
use incan_lang::lang::keywords::KeywordId;
use incan_lang::lang::stdlib;
use incan_lang::lang::surface::scoped_dsl;
use incan_semantics_core::{
    AssertShape, DecoratorFeature, SurfaceCallTarget, SurfaceExprLoweringAction, SurfaceExprPayloadKind,
    SurfaceExprTypeCheck, SurfaceFeatureKey, SurfaceModifierKind, SurfaceModifierTypeCheck, SurfaceSemanticsPack,
    SurfaceStmtLoweringAction, SurfaceStmtPayloadKind, SurfaceStmtTypeCheck, decorator_feature_from_id,
};

/// Stdlib semantics pack implementation.
#[derive(Debug, Default)]
pub struct StdlibSemanticsPack;

impl StdlibSemanticsPack {
    /// Construct the standard surface-semantics pack shared by compiler consumers.
    pub fn new() -> Self {
        Self
    }
}

impl SurfaceSemanticsPack for StdlibSemanticsPack {
    /// Classify the argument payload of the core assertion statement.
    fn statement_payload_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceStmtPayloadKind> {
        if keyword == KeywordId::Assert {
            return Some(SurfaceStmtPayloadKind::KeywordArgs);
        }
        None
    }

    /// Classify the operand payload of the language-owned await expression.
    fn expression_payload_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceExprPayloadKind> {
        if keyword == KeywordId::Await {
            return Some(SurfaceExprPayloadKind::PrefixUnary);
        }
        None
    }

    /// Classify the marker payload of the language-owned async declaration modifier.
    fn modifier_payload_for_soft_keyword(&self, keyword: KeywordId) -> Option<SurfaceModifierKind> {
        if keyword == KeywordId::Async {
            return Some(SurfaceModifierKind::PrefixMarker);
        }
        None
    }

    /// Classify known decorators and provider-owned standard decorator paths.
    fn decorator_feature_for_path(&self, resolved_path: &[String]) -> Option<DecoratorFeature> {
        if let Some(id) = decorators::from_segments(resolved_path) {
            return Some(decorator_feature_from_id(id));
        }
        // Provider catalogs validate whether the module and function exist. The semantics pack only classifies
        // the shape here so a newly published `std.*` provider decorator does not need a compiler registry entry.
        if resolved_path.len() >= 3 && resolved_path[0] == stdlib::STDLIB_ROOT {
            return Some(DecoratorFeature::StdlibDecoratorFunction);
        }
        None
    }

    /// Resolve an assertion's checked shape to its standard testing operation.
    fn assert_call_target(&self, shape: AssertShape) -> Option<SurfaceCallTarget> {
        let local_name = match shape {
            AssertShape::Condition => "assert",
            AssertShape::Eq => "assert_eq",
            AssertShape::Ne => "assert_ne",
            AssertShape::Not => "assert_false",
        };
        Some(SurfaceCallTarget {
            local_name,
            canonical_path: vec![
                stdlib::STDLIB_ROOT.to_string(),
                "testing".to_string(),
                local_name.to_string(),
            ],
        })
    }

    // ---- Typechecker dispatch ----

    /// Route assertion statements to their checker action.
    fn typecheck_surface_stmt_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceStmtTypeCheck> {
        if matches!(key, SurfaceFeatureKey::SoftKeyword(KeywordId::Assert)) {
            return Some(SurfaceStmtTypeCheck::AssertCheck);
        }
        None
    }

    /// Route stdlib-owned surface expressions to their typechecker actions.
    fn typecheck_surface_expr_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceExprTypeCheck> {
        if matches!(key, SurfaceFeatureKey::SoftKeyword(KeywordId::Await)) {
            return Some(SurfaceExprTypeCheck::AwaitCheck);
        }
        if key.is_scoped_dsl(scoped_dsl::STD_ASYNC_RACE_FOR) {
            return Some(SurfaceExprTypeCheck::RaceForCheck);
        }
        None
    }

    /// Route `async` declaration modifiers to async callable validation.
    fn typecheck_surface_modifier_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceModifierTypeCheck> {
        if matches!(key, SurfaceFeatureKey::SoftKeyword(KeywordId::Async)) {
            return Some(SurfaceModifierTypeCheck::AsyncCallable);
        }
        None
    }

    // ---- Lowering dispatch ----

    /// Route checked assertion statements to their lowering action.
    fn lower_surface_stmt_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceStmtLoweringAction> {
        if matches!(key, SurfaceFeatureKey::SoftKeyword(KeywordId::Assert)) {
            return Some(SurfaceStmtLoweringAction::AssertCall);
        }
        None
    }

    /// Route stdlib-owned surface expressions to their lowering actions.
    fn lower_surface_expr_action(&self, key: &SurfaceFeatureKey) -> Option<SurfaceExprLoweringAction> {
        if matches!(key, SurfaceFeatureKey::SoftKeyword(KeywordId::Await)) {
            return Some(SurfaceExprLoweringAction::Await);
        }
        if key.is_scoped_dsl(scoped_dsl::STD_ASYNC_RACE_FOR) {
            return Some(SurfaceExprLoweringAction::RaceFor);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use incan_lang::lang::surface::scoped_dsl::{STD_ASYNC_RACE_FOR, ScopedDslSurfaceId};
    use incan_semantics_core::{
        SurfaceExprLoweringAction, SurfaceExprTypeCheck, SurfaceFeatureKey, SurfaceSemanticsPack,
    };

    use super::StdlibSemanticsPack;

    /// The registry's race key reaches the race checks and lowering; another descriptor of the same dependency does
    /// not.
    #[test]
    fn the_registry_race_key_dispatches_the_race_expression() {
        let pack = StdlibSemanticsPack::new();
        let race = SurfaceFeatureKey::scoped_dsl(STD_ASYNC_RACE_FOR);
        assert_eq!(
            pack.typecheck_surface_expr_action(&race),
            Some(SurfaceExprTypeCheck::RaceForCheck)
        );
        assert_eq!(
            pack.lower_surface_expr_action(&race),
            Some(SurfaceExprLoweringAction::RaceFor)
        );
        let other = SurfaceFeatureKey::scoped_dsl(ScopedDslSurfaceId {
            descriptor_key: "race",
            ..STD_ASYNC_RACE_FOR
        });
        assert_eq!(pack.typecheck_surface_expr_action(&other), None);
        assert_eq!(pack.lower_surface_expr_action(&other), None);
    }
}
