//! Collect and close native input facts from an authored checked executable.

use incan_mir_plan_native::{Callee, EnumDeclaration, SourceSpan};
use internal_models_native::namespace_nominal_records::{CollectionCallKind, FrameStorageFacts};
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::nominal_frames::{
    DeclaredFrameInput, FrameNativeUse, StatementSelection, checked_native_use, closure_frames, native_call,
    visit_declared_inputs,
};

use super::{FrameDependencies, FrameSelection, NativeCallInput, declare_fixed_runtime};

impl FrameSelection<'_> {
    /// Visit one authored frame and preserve the first refused native input.
    pub(super) fn declare_authored_native_inputs(
        &self,
        storage: &FrameStorageFacts,
        generator: bool,
        intrinsics: &[EnumDeclaration],
        location: impl Fn(usize) -> SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let mut selected = Ok(());
        let mut callables = closure_frames::Projection::for_body(self.body);
        let mut scopes = std::collections::BTreeMap::new();
        let parent = self.role.checked_role().record_owner(&self.body.direct_call_id);
        let mut helper_site = |position, statement: &incan_semantics_core::body_ir::Statement, branches: &[_]| {
            use incan_semantics_core::body_ir::{Rvalue, StatementKind};
            let previous = callables.closures.len();
            let named_return_source = if !generator {
                callables.observe(
                    self.body,
                    statement,
                    position,
                    branches,
                    |identity| {
                        self.program
                            .body_indices
                            .unique(identity)
                            .and_then(|index| self.module.bodies.get(index))
                    },
                    &self.module.loaf_callables,
                )
            } else {
                None
            };
            let scoped_evaluator = if let Some(site) = callables.closures.get(previous)
                && closure_frames::has_scoped_evaluator(self.body, site)
                && let StatementKind::Assign {
                    rvalue: Rvalue::Closure { body, .. },
                    ..
                } = &statement.kind
                && let Some(scope) = crate::nominal_frames::project_lifted_scope(
                    self,
                    &body.stmts,
                    &body.result,
                    crate::nominal_frames::evaluator_owner(&parent, site),
                    site.start,
                ) {
                scopes.insert(previous, scope);
                true
            } else {
                false
            };
            StatementSelection {
                scoped_evaluator,
                named_return_source,
            }
        };
        visit_declared_inputs(
            |identity| {
                self.program
                    .body_indices
                    .unique(identity)
                    .and_then(|index| self.module.bodies.get(index))
            },
            (self.body, &self.body.block.stmts),
            Some(generator),
            storage,
            Some(&self.program.statics),
            |input, start, site| {
                if selected.is_err() {
                    return;
                }
                selected = self.declare_statement_input(
                    input,
                    start,
                    intrinsics,
                    storage,
                    &location,
                    native_owner,
                    dependencies,
                    site.map(|site| site.lexical_address()),
                );
            },
            Some(&mut helper_site),
        );
        selected?;
        dependencies.authored_callables = callables;
        dependencies.authored_evaluators = scopes;
        Ok(())
    }

    /// Resolve a checked statement input against its originating frame and current storage facts.
    fn declare_statement_input(
        &self,
        input: DeclaredFrameInput<'_>,
        start: usize,
        intrinsics: &[EnumDeclaration],
        storage: &FrameStorageFacts,
        location: &impl Fn(usize) -> SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
        lexical: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
    ) -> Result<(), String> {
        match input {
            DeclaredFrameInput::Runtime(path) => {
                declare_fixed_runtime(path, &location(start), &mut dependencies.externals);
                Ok(())
            }
            DeclaredFrameInput::PositionedRuntime(path, position) => {
                let address = dependencies.operations.fact_address(
                    None,
                    lexical.map(|(branches, statement)| (branches, statement, position)),
                );
                super::scalar_format::declare_positioned_facade(path, address, &location(start), dependencies)
            }
            DeclaredFrameInput::JsonWriter(path, local) => {
                let address = dependencies.operations.fact_address(
                    None,
                    lexical.map(|(branches, statement)| (branches, statement, OperationInput::Primary)),
                );
                match address {
                    Some(address) => {
                        self.declare_json_writer(path, local, address, intrinsics, &location(start), dependencies)
                    }
                    None => {
                        self.declare_runtime_use(path, local, intrinsics, &location(start), &mut dependencies.externals)
                    }
                }
            }
            DeclaredFrameInput::TypedRuntime(path, local) => self.declare_runtime_use(
                path,
                Some(local),
                intrinsics,
                &location(start),
                &mut dependencies.externals,
            ),
            DeclaredFrameInput::Collection(call) => self.declare_collection_input(
                (&call, None, lexical),
                None,
                &storage.pairs,
                intrinsics,
                native_owner,
                location,
                dependencies,
            ),
            DeclaredFrameInput::IndexedValue(call, input) => self.declare_collection_input(
                (&call, None, lexical),
                Some(input),
                &storage.pairs,
                intrinsics,
                native_owner,
                location,
                dependencies,
            ),
            DeclaredFrameInput::Race(call, arms) => {
                let CollectionCallKind::Race(race) = &call.kind else {
                    return Err("authored race lost its checked selection".into());
                };
                self.declare_race_input(
                    (race, None, Some(arms)),
                    call.local,
                    intrinsics,
                    native_owner,
                    (start, &location(start), location),
                    dependencies,
                )
            }
            DeclaredFrameInput::Clone(call) => self.retain_native_use(
                FrameNativeUse::Clone(&call),
                intrinsics,
                location(call.start),
                native_owner,
                dependencies,
            ),
            DeclaredFrameInput::Format(input, format) => self.declare_interpolation(
                &format,
                None,
                lexical.map(|lexical| (lexical, input)),
                intrinsics,
                location(format.start),
                dependencies,
            ),
            DeclaredFrameInput::FormatText(part) => {
                if let Some(lexical) = lexical {
                    dependencies.operations.format_text(lexical, part);
                }
                Ok(())
            }
            DeclaredFrameInput::OwnedClone(clone) => self.retain_native_use(
                FrameNativeUse::OwnedClone(&clone),
                intrinsics,
                location(clone.start),
                native_owner,
                dependencies,
            ),
            DeclaredFrameInput::SelectedCall(call) => self.declare_native_call(
                NativeCallInput::Authored(call),
                lexical,
                intrinsics,
                location(start),
                native_owner,
                None,
                dependencies,
            ),
            DeclaredFrameInput::StaticAccess(access, input) => {
                let address = dependencies.operations.fact_address(
                    None,
                    lexical.zip(input).map(|((branch, site), input)| (branch, site, input)),
                );
                self.declare_static_snapshot(
                    &access,
                    address,
                    native_owner,
                    intrinsics,
                    &location(start),
                    dependencies,
                )
            }
            DeclaredFrameInput::StaticWrite(write) => {
                self.declare_static_write(&write, native_owner, intrinsics, &location(start), dependencies)
            }
            DeclaredFrameInput::StaticCollectionRead(read, input) => {
                let address = dependencies.operations.fact_address(
                    None,
                    lexical.zip(input).map(|((branch, site), input)| (branch, site, input)),
                );
                self.declare_static_collection_read(
                    (&read, None, address),
                    native_owner,
                    intrinsics,
                    &location(start),
                    dependencies,
                )
            }
            DeclaredFrameInput::StaticMethod(call) => self.retain_native_use(
                FrameNativeUse::StaticMethod(
                    &call,
                    dependencies.operations.fact_address(
                        None,
                        lexical.map(|(branches, statement)| (branches, statement, OperationInput::Primary)),
                    ),
                ),
                intrinsics,
                location(call.start),
                native_owner,
                dependencies,
            ),
            DeclaredFrameInput::RustItem(path) => {
                if !dependencies.rust_items.iter().any(|item| item == path) {
                    dependencies.rust_items.push(path.to_owned());
                }
                Ok(())
            }
            DeclaredFrameInput::Call(callee, arguments, destination) => {
                let span = location(start);
                let shape = crate::nominal_frames::member_read(callee, arguments).map_or(Ok(false), |member| {
                    self.declare_member_input(&member, intrinsics, span.clone(), dependencies)
                });
                match shape {
                    Ok(true) => Ok(()),
                    Err(reason) => Err(reason),
                    Ok(false) => {
                        if let Some(effect) = checked_native_use(callee, arguments) {
                            if let FrameNativeUse::Foreign(target) = effect {
                                self.declare_foreign_operation(
                                    target,
                                    None,
                                    lexical,
                                    intrinsics,
                                    span,
                                    native_owner,
                                    dependencies,
                                )
                            } else {
                                self.retain_native_use(effect, intrinsics, span, native_owner, dependencies)
                            }
                        } else if let Some(call) = native_call(self.body, callee, arguments, destination, start) {
                            self.declare_native_call(
                                NativeCallInput::Authored(call),
                                lexical,
                                intrinsics,
                                span,
                                native_owner,
                                None,
                                dependencies,
                            )
                        } else {
                            Ok(())
                        }
                    }
                }
            }
        }
    }

    /// Close the verified foreign operation once and share its exact descriptor with declaration preflight.
    pub(super) fn declare_foreign_operation(
        &self,
        target: &incan_semantics_core::body_ir::CheckedForeignCall,
        position: Option<usize>,
        lexical: Option<(
            &[internal_models_native::namespace_nominal_records::ClosureBranch],
            usize,
        )>,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let kind = self
            .native_use(
                intrinsics,
                FrameNativeUse::Foreign(target),
                &span,
                dependencies,
                native_owner,
            )?
            .ok_or("checked foreign operation has no declared native target")?;
        let callee = Callee { kind, span };
        dependencies
            .operations
            .foreign_call(position, lexical, dependencies.calls.len(), callee.clone())?;
        dependencies.calls.push(callee);
        Ok(())
    }

    /// Close the formatter selected by declaration preparation and retain it at an issued interpolation input.
    pub(super) fn declare_interpolation(
        &self,
        format: &internal_models_native::namespace_nominal_records::FrameFormatFacts,
        position: Option<usize>,
        lexical: Option<(
            (
                &[internal_models_native::namespace_nominal_records::ClosureBranch],
                usize,
            ),
            OperationInput,
        )>,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        let selected = crate::frame_format_uses::declare_format_use(
            self,
            format,
            intrinsics,
            &span,
            &mut dependencies.externals,
            &mut dependencies.calls,
        )?;
        let (callee, direct) = selected.map_or((None, None), |formatter| {
            (
                Some(Callee {
                    kind: formatter.kind,
                    span,
                }),
                formatter.access.map(|access| (format.local, access)),
            )
        });
        dependencies.operations.format_value(
            position,
            lexical,
            format.style,
            callee.clone().map(|callee| (dependencies.calls.len(), callee)),
            direct,
        );
        dependencies.calls.extend(callee);
        Ok(())
    }

    /// Retain the checked effect with its native signature and source location.
    pub(super) fn retain_native_use(
        &self,
        effect: FrameNativeUse<'_>,
        intrinsics: &[EnumDeclaration],
        span: SourceSpan,
        native_owner: &str,
        dependencies: &mut FrameDependencies,
    ) -> Result<(), String> {
        if let Some(kind) = self.native_use(intrinsics, effect, &span, dependencies, native_owner)? {
            dependencies.calls.push(Callee { kind, span });
        }
        Ok(())
    }
}
