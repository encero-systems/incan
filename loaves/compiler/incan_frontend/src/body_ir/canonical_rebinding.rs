//! Refresh edit-unstable dependency call locators in retained whole-module Body IR.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

use super::{ContextModules, bir, seed_facts::DependencySeedIndex};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::stable_identity::StableDeclarationId;

type CallTargets<'a> = HashMap<&'a str, Vec<&'a CanonicalSymbolId>>;

/// Exact locator displacements chosen in an importing namespace's checked dependency context.
pub type CallRebindings = BTreeMap<CanonicalSymbolId, CanonicalSymbolId>;

/// The immutable Loaf portion of every authored module's call-target view, indexed at first use.
pub struct DependencyCallTargets<'a> {
    seed_index: DependencySeedIndex<'a>,
    callables: OnceLock<CallTargets<'a>>,
}

impl<'a> DependencyCallTargets<'a> {
    /// Borrow the fixed dependencies for one compilation and share their index among its workers.
    pub fn new(modules: &'a [bir::BodyIrModule]) -> Self {
        Self {
            seed_index: DependencySeedIndex::new(modules),
            callables: OnceLock::new(),
        }
    }

    /// The seed sees the same admitted modules as call rebinding and borrows the shared dependency fact indexes.
    pub fn seed_context<'module>(
        &'module self,
        authored: &'module [&'module bir::BodyIrModule],
    ) -> ContextModules<'module> {
        ContextModules::with_dependency_index(self.seed_index.modules(), self.seed_index.facts(), authored)
    }

    /// Rebind retained imported calls to their current locations. The known Loaves have a shared index.
    /// The authored portion is specific to a component and includes only the peers this body can see.
    /// Displaced locations may change only after exact and ambiguous matches have been ruled out.
    /// An authenticated input roster can establish that no imported call needs rewriting before opening any slot.
    pub fn refresh(
        &self,
        module: &mut bir::BodyIrModule,
        authored: &[&bir::BodyIrModule],
        selected: Option<&[CanonicalSymbolId]>,
    ) -> CallRebindings {
        if let Some(targets) = selected {
            let changed = self.select(authored, targets);
            if !changed.is_empty() {
                for (body, _) in module.executable_roles_mut() {
                    apply_body_call_rebindings(body, &changed, true);
                }
            }
            return changed;
        }
        let current = self.resolver(authored);
        let mut changed = CallRebindings::new();
        visit_dependency_targets(module, &mut |previous| {
            if let Some(selected) = current(previous) {
                let old = std::mem::replace(previous, selected.clone());
                changed.entry(old).or_insert_with(|| selected.clone());
            }
        });
        changed
    }

    /// Resolve the selected namespace's imported call locators from its declaration context alone.
    pub fn select(&self, authored: &[&bir::BodyIrModule], targets: &[CanonicalSymbolId]) -> CallRebindings {
        let current = self.resolver(authored);
        targets
            .iter()
            .filter_map(|previous| Some((previous.clone(), current(previous)?.clone())))
            .collect()
    }

    /// Share the fixed Loaf index while obtaining the authored component's declarations only when needed.
    fn resolver<'b>(
        &'b self,
        authored: &'b [&'b bir::BodyIrModule],
    ) -> impl Fn(&CanonicalSymbolId) -> Option<&'b CanonicalSymbolId> {
        let authored_targets = OnceCell::new();
        move |previous: &CanonicalSymbolId| {
            let fixed = self
                .callables
                .get_or_init(|| index_call_targets(self.seed_index.modules()));
            let local = authored_targets.get_or_init(|| index_call_targets(authored.iter().copied()));
            let name = previous.declaration_name.as_str();
            let fixed = fixed.get(name).map(Vec::as_slice).unwrap_or_default();
            let local = local.get(name).map(Vec::as_slice).unwrap_or_default();
            displaced_call_target(previous, fixed, local)
        }
    }
}

/// Apply resolved locators to a demanded body or to declaration-owned defaults alone.
pub fn apply_body_call_rebindings(body: &mut bir::Body, changed: &CallRebindings, executable: bool) {
    if changed.is_empty() {
        return;
    }
    let mut replace = |previous: &mut CanonicalSymbolId| {
        if let Some(target) = changed.get(previous) {
            *previous = target.clone();
        }
    };
    if executable {
        refresh_statements(&mut Arc::make_mut(&mut body.block).stmts, &mut replace);
    }
    visit_parameter_defaults(body, &mut replace);
}

/// Apply the same checked locators when an omitted argument opens its independently retained default.
pub fn apply_default_call_rebindings(default: &mut bir::DefaultComputation, changed: &CallRebindings) {
    if !changed.is_empty() {
        refresh_statements(&mut default.stmts, &mut |previous| {
            if let Some(target) = changed.get(previous) {
                *previous = target.clone();
            }
        });
    }
}

/// Record each positioned import locator a retained namespace could rebind. The executable adapter applies
/// relocations through the same slots when an actual displacement is selected.
pub fn retained_dependency_call_targets(module: &mut bir::BodyIrModule) -> BTreeSet<CanonicalSymbolId> {
    let mut captured = BTreeSet::new();
    visit_dependency_targets(module, &mut |previous| {
        if !captured.contains(previous) {
            captured.insert(previous.clone());
        }
    });
    captured
}

/// Visit exact imported call slots, including source parameter defaults of each published body.
fn visit_dependency_targets(module: &mut bir::BodyIrModule, visit: &mut impl FnMut(&mut CanonicalSymbolId)) {
    for (body, _) in module.executable_roles_mut() {
        refresh_statements(&mut Arc::make_mut(&mut body.block).stmts, visit);
        visit_parameter_defaults(body, visit);
    }
}

/// Visit imported calls in declaration-owned defaults, which callers can execute independently of the body.
fn visit_parameter_defaults(body: &mut bir::Body, visit: &mut impl FnMut(&mut CanonicalSymbolId)) {
    for parameter in &mut body.params {
        if let bir::CallableParamDefault::Source(default) = &mut parameter.default {
            refresh_statements(&mut default.stmts, visit);
        }
    }
}

/// Group borrowed canonical declarations by the spelling at the retained call target.
fn index_call_targets<'a>(modules: impl IntoIterator<Item = &'a bir::BodyIrModule>) -> CallTargets<'a> {
    let mut targets = CallTargets::new();
    for identity in modules.into_iter().flat_map(dependency_callable_identities) {
        targets.entry(&identity.declaration_name).or_default().push(identity);
    }
    targets
}

/// An exact match needs no rewrite. A displaced call can move only to one distinct matching stable declaration.
fn displaced_call_target<'a>(
    previous: &CanonicalSymbolId,
    fixed: &[&'a CanonicalSymbolId],
    authored: &[&'a CanonicalSymbolId],
) -> Option<&'a CanonicalSymbolId> {
    if (fixed.is_empty() && authored.is_empty()) || fixed.contains(&previous) || authored.contains(&previous) {
        return None;
    }
    let stable = StableDeclarationId::from_canonical(previous, None, None)?;
    let mut matching = fixed.iter().chain(authored).copied().filter(|candidate| {
        candidate.origin == previous.origin
            && StableDeclarationId::from_canonical(candidate, None, None).as_ref() == Some(&stable)
    });
    let first = matching.next()?;
    matching.all(|candidate| candidate == first).then_some(first)
}

/// Enumerate declarations a dependency module can supply to an imported call without using call-site spellings.
fn dependency_callable_identities(module: &bir::BodyIrModule) -> impl Iterator<Item = &CanonicalSymbolId> {
    module
        .bodies
        .iter()
        .filter_map(|body| body.canonical.as_ref())
        .chain(module.loaf_callables.iter().map(|callable| &callable.canonical))
}

/// Rewrite named calls in every nested executable block, including closure, generator and match-owned statements.
fn refresh_statements(statements: &mut [bir::Statement], rebind: &mut impl FnMut(&mut CanonicalSymbolId)) {
    for statement in statements {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
            ..
        } = &mut statement.kind
            && target.direct_call_id.is_none()
            && target.builtin.is_none()
            && let Some(previous) = &mut target.canonical
        {
            rebind(previous);
        }
        match &mut statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    refresh_statements(&mut arm.guard_stmts, rebind);
                    refresh_statements(&mut arm.body_stmts, rebind);
                }
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body, .. },
                ..
            } => refresh_statements(&mut body.stmts, rebind),
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Generator { body, .. },
                ..
            } => refresh_statements(&mut body.stmts, rebind),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                refresh_statements(&mut then_block.stmts, rebind);
                if let Some(block) = else_block {
                    refresh_statements(&mut block.stmts, rebind);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                refresh_statements(&mut body.stmts, rebind);
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    refresh_statements(&mut arm.body.stmts, rebind);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DependencyCallTargets, bir, displaced_call_target, retained_dependency_call_targets};
    use incan_semantics_core::{
        CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };

    /// Every retained executable role follows the selected dependency after a signature-preserving body edit.
    #[test]
    fn retained_import_call_rebinds_after_dependency_body_edit() -> Result<(), String> {
        let previous = identity("dependency", "parse_version", 10, 80);
        let current = identity("dependency", "parse_version", 10, 96);
        let mut dependency = bir::BodyIrModule::declarations_only("dependency.incn".to_owned());
        dependency.bodies.push(body(current.clone(), None));
        let mut importer = bir::BodyIrModule::declarations_only("main.incn".to_owned());
        let visible = body(identity("main", "main", 0, 40), Some(previous.clone()));
        importer.decorated_bindings.push(bir::DecoratedBinding {
            original_body: visible.clone(),
            initializer: Some(Box::new(visible.clone())),
            initialization: bir::DecoratedInitialization::PerInstantiation,
        });
        importer.bodies.push(visible);
        let cell = identity("main", "stored", 42, 59);
        importer.static_declarations.push(bir::StaticDeclaration {
            canonical: cell.clone(),
            ty: IncanType::Primitive(IncanPrimitiveType::Unit),
            initial: bir::StaticInitializer::Computed(Box::new(body(cell, Some(previous.clone())))),
        });

        let mut original = bir::BodyIrModule::declarations_only("dependency.incn".to_owned());
        original.bodies.push(body(previous, None));
        let settled = crate::body_ir::SettledCallInputs::from_modules(&[original])?;
        let called_by: std::collections::BTreeSet<_> = settled
            .reads(&mut importer)
            .into_iter()
            .map(|read| read.reader)
            .collect();
        let expected: std::collections::BTreeSet<_> = importer
            .executable_roles()
            .map(|(body, role)| role.record_owner(&body.direct_call_id).into_owned())
            .collect();
        assert_eq!(expected.len(), 4);
        assert_eq!(called_by, expected);

        let loaded = [dependency];
        let targets = DependencyCallTargets::new(&loaded);
        let selected: Vec<_> = retained_dependency_call_targets(&mut importer).into_iter().collect();
        assert_eq!(selected.len(), 1);
        let moved = targets.refresh(&mut importer, &[], Some(&selected));
        assert_eq!(moved.get(&selected[0]), Some(&current));
        let selected: Vec<_> = retained_dependency_call_targets(&mut importer).into_iter().collect();
        assert!(targets.refresh(&mut importer, &[], Some(&selected)).is_empty());

        for (frame, role) in importer.executable_roles() {
            let Some(bir::StatementKind::Call {
                callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
                ..
            }) = frame.block.stmts.first().map(|statement| &statement.kind)
            else {
                return Err("retained importer call changed shape".to_owned());
            };
            assert_eq!(target.canonical.as_ref(), Some(&current), "{role:?}");
        }
        Ok(())
    }

    /// The shared Loaf index and authored peer index contribute equally to exact matches and ambiguity.
    #[test]
    fn exact_foreign_duplicate_and_ambiguous_candidates_keep_their_authority() {
        let old = identity("first", "read", 1, 10);
        let new = identity("first", "read", 2, 11);
        let other = identity("first", "read", 3, 12);
        let foreign = identity("second", "read", 1, 10);
        assert_eq!(displaced_call_target(&old, &[], &[&foreign]), None);
        assert_eq!(displaced_call_target(&old, &[&new], &[&old]), None);
        assert_eq!(displaced_call_target(&old, &[&new], &[&other]), None);
        assert_eq!(displaced_call_target(&old, &[&foreign, &new], &[&new]), Some(&new));
    }

    /// Build one module-level function identity whose span can change independently of its stable identity.
    fn identity(module: &str, name: &str, start: usize, end: usize) -> CanonicalSymbolId {
        CanonicalSymbolId::module_declaration(
            vec![module.to_owned()],
            name,
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(start, end),
        )
    }

    /// Build the minimal complete body needed to represent a dependency declaration or one imported call.
    fn body(canonical: CanonicalSymbolId, call: Option<CanonicalSymbolId>) -> bir::Body {
        let span = canonical.declaration_span;
        let statements = call
            .map(|target| {
                vec![bir::Statement {
                    kind: bir::StatementKind::Call {
                        destination: None,
                        callee: bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                            name: target.declaration_name.clone(),
                            direct_call_id: None,
                            builtin: None,
                            type_args: Vec::new(),
                            binding: bir::ArgumentBinding::resolved_positional(0),
                            canonical: Some(target),
                            receiver_type: None,
                            trait_arguments: None,
                        })),
                        args: Vec::new(),
                        may_panic: false,
                    },
                    span,
                }]
            })
            .unwrap_or_default();
        bir::Body {
            nominal_instantiation: Vec::new(),
            trait_default_instantiation: None,
            type_parameters: Vec::new(),
            decl_id: CompilerNodeId::declaration_span("fixture", span.start, span.end),
            direct_call_id: CompilerNodeId::declaration_span("fixture", span.start, span.end),
            canonical: Some(canonical.clone()),
            implements: Vec::new(),
            name: canonical.declaration_name,
            span,
            return_type: IncanType::Primitive(IncanPrimitiveType::Unit),
            callable_representation: None,
            checked_input_profile: None,
            explicit_input_bindings: Vec::new(),
            returned_view: None,
            named_type_identities: Default::default(),
            locals: Vec::new(),
            params: Vec::new(),
            param_locals: Vec::new(),
            scopes: vec![bir::ScopeInfo {
                id: bir::ScopeId(0),
                parent: None,
                span,
            }],
            block: bir::Block {
                scope: bir::ScopeId(0),
                stmts: statements,
            }
            .into(),
            runtime_requirements: Vec::new(),
            panic_facts: Vec::new(),
            is_async: false,
            retired_rust_facade_wire: None,
            native_attributes: Vec::new(),
        }
    }
}
