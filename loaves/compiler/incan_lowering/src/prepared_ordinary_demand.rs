//! Consume a prepared frame's authenticated inputs and publish its selected executable.

use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames, semantic_digest};
use crate::LoweringError;
use crate::function_frames::LoweredFrame;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::plan_product_inputs::{NativeExecutableInput, native_executable_input};
use crate::runtime_calls::runtime_selection;
use crate::type_parameters::Instance;
use incan_semantics_core::body_ir::Body;
use std::sync::Arc;

impl PreparedOrdinaryFrames {
    /// Fingerprint the selected checked authority without opening its executable or inspecting its output.
    ///
    /// The checker witness carries its source and dependency inputs. The executable identity independently binds
    /// those inputs to the frame supplied under the selected declaration scope.
    pub fn body_input(&self, position: usize) -> Result<Option<String>, String> {
        let selected = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        let Some(input) = self.unbound_body_input(selected)? else {
            return Ok(None);
        };
        let mut bindings = selected
            .runtime_inputs
            .iter()
            .filter_map(|input| self.runtime.binding(input));
        let Some(first) = bindings.next() else {
            return Ok(Some(input));
        };
        let selected = std::iter::once(first).chain(bindings).collect::<Vec<_>>();
        semantic_digest(&("incan.checked-runtime-binding/1", input, selected))
            .map(Some)
            .map_err(|why| why.to_string())
    }

    /// Identify the checked or generated owner independently of this unit's runtime redirect selections.
    fn unbound_body_input(&self, selected: &PendingFrame) -> Result<Option<String>, String> {
        let recipe = selected
            .declaration
            .as_ref()
            .ok_or("ordinary frame was already claimed")?;
        if let Some(digest) = recipe.generated_input(&self.context, &self.program)? {
            return Ok(Some(digest));
        }
        if let OrdinaryRecipe::Instance(instance) = recipe {
            return instance.input(self, selected.source);
        }
        if let OrdinaryRecipe::Lifted { owner, declaration } = recipe {
            let Some(input) = self.body_input(*owner)? else {
                return Ok(None);
            };
            return semantic_digest(&("incan.checked-native-helper/1", input, declaration.signature().name))
                .map(Some)
                .map_err(|why| why.to_string());
        }
        let OrdinaryRecipe::Checked(address, _) = recipe else {
            return Err("missing generated ordinary frame input".into());
        };
        let frame = self.frame(*address, selected.source)?;
        let role = address.role();
        let input = if self.inherits_dependency_template(frame.body) {
            NativeExecutableInput::Inherited(
                semantic_digest(frame.body).map_err(|why| format!("digest an inherited dependency method: {why}"))?,
            )
        } else {
            let owner = role.record_node(&frame.body.direct_call_id);
            let witness = self.checked_witnesses.get(owner.as_ref()).map(String::as_str);
            let Some(input) = native_executable_input(&self.program.recorded, frame.body, role, witness, frame.file)?
            else {
                return Ok(None);
            };
            input
        };
        // The digest drops the canonical identity's declaration span. The role stands in for the owner node, whose
        // spelling carries the declaration's byte range, so moving a declaration's bytes leaves its input unchanged.
        let body_input = (
            "incan.checked-native-body/3",
            &frame.body.canonical,
            role,
            input,
            incan_mir_plan_native::logical_span_path(frame.file),
            self.program.overflow_checks,
        );
        let digest = if frame.body.nominal_instantiation.is_empty() {
            semantic_digest(&body_input)
        } else {
            semantic_digest(&(
                "incan.checked-native-owner-instance/1",
                body_input,
                &frame.body.nominal_instantiation,
            ))
        }
        .map_err(|why| why.to_string())?;
        Ok(Some(digest))
    }

    /// Whether a frame closes a receiver template that the unit retained from a dependency for one of its classes.
    /// Only dependency templates are retained this way; the scan runs once per input request of a receiver frame.
    fn inherits_dependency_template(&self, body: &Body) -> bool {
        body.declaring_receiver_type().is_some()
            && body.canonical.as_ref().is_some_and(|identity| {
                self.context
                    .inherited_receiver_bodies
                    .iter()
                    .any(|template| template.canonical.as_ref() == Some(identity))
            })
    }

    /// Identify the first generic application whose exact template and arguments were never declared.
    pub fn unadmitted_instance<'a>(&self, requests: &'a [Instance]) -> Option<&'a Instance> {
        requests
            .iter()
            .find(|request| !self.instances.contains(&self.context, &self.program, request))
    }

    /// Consume the selected frame and return its product and requests. The body lease ends before the caller
    /// converts or publishes the native product.
    pub fn lower(&mut self, position: usize, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        if let Some(function) = self.lifted.take(position) {
            return Ok(function);
        }
        let owner = self.executable_owner(position);
        let mut products = self.products.take();
        let product = match products.as_mut() {
            Some(products) => self.lower_keyed_owner(owner, demand, products),
            None => self.lower_owner(owner, demand),
        };
        self.products = products;
        let mut product = product?;
        self.bind_runtime_product(owner, &mut product)?;
        self.lifted.partition(owner, position, product).map_err(Into::into)
    }

    /// Identify the checked owner of a generated helper before opening their shared executable.
    pub fn executable_owner(&self, position: usize) -> usize {
        self.pending
            .get(position)
            .and_then(|frame| match &frame.declaration {
                Some(OrdinaryRecipe::Lifted { owner, .. }) => Some(*owner),
                _ => None,
            })
            .unwrap_or(position)
    }

    /// Apply only the facade declarations this owner was authorized to use before producing its executable.
    fn bind_runtime_product(&self, owner: usize, product: &mut LoweredFrame) -> Result<(), String> {
        if self.runtime.bindings.is_empty() {
            return Ok(());
        }
        let declared = &self.pending[owner].runtime_inputs;
        let mut redirected = false;
        for external in &product.1 {
            let selected = runtime_selection(external);
            if self.runtime.binding(&selected).is_some() {
                if !declared.contains(&selected) {
                    return Err(format!(
                        "checked body selected an undeclared runtime binding `{}`",
                        external.path
                    ));
                }
                redirected = true;
            }
        }
        if redirected {
            self.runtime.redirect_owned(&mut product.0)?;
            for helper in &mut product.3 {
                self.runtime.redirect_owned(helper)?;
            }
            product
                .1
                .retain(|external| self.runtime.binding(&runtime_selection(external)).is_none());
        }
        Ok(())
    }

    /// Lower the checked scope that owns the requested operation, keeping synthesized outputs with that scope.
    pub(super) fn lower_owner(
        &mut self,
        position: usize,
        demand: NamespaceBodyDemand,
    ) -> Result<LoweredFrame, LoweringError> {
        let PendingFrame {
            name,
            source,
            declaration,
            ..
        } = self
            .pending
            .get_mut(position)
            .ok_or("missing ordinary frame declaration")?;
        let declaration = declaration
            .take()
            .ok_or_else(|| format!("ordinary frame {name} was already claimed"))?;
        let source = *source;
        let (body, declaration) = match declaration {
            OrdinaryRecipe::Checked(address, declaration) => (address, declaration),
            OrdinaryRecipe::Instance(instance) => {
                return instance.lower(self, position, source);
            }
            OrdinaryRecipe::Open(_) => return Err("open function requires its placed product".into()),
            OrdinaryRecipe::Lifted { .. } => {
                return Err("lifted body requested without its selected checked owner".into());
            }
            OrdinaryRecipe::RuntimeAdapter(adapter) => {
                return Ok((adapter.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::CachedBinding(binding) => {
                let (frame, runtime) = binding.lower(&self.program);
                return Ok((frame, runtime, Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::Generated(root) => {
                return root
                    .lower(&self.program.constructors, &self.context, &self.intrinsics)
                    .map_err(Into::into);
            }
            OrdinaryRecipe::GeneratorConstructor(constructor) => {
                return Ok((constructor?.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::BoxedFuture(export) => {
                return Ok((export.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::AsyncRunner(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::ModuleInitializer(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::LiteralStatic(entry) => {
                let (initializer, runtime) =
                    entry.lower(&self.context, &self.program, &self.unions, &self.intrinsics)?;
                return Ok((initializer, runtime, Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::IntegerEntry(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::ScalarAccessor(entry) => {
                let (accessor, runtime) = entry.lower(&self.program)?;
                return Ok((accessor, runtime, Vec::new(), Vec::new()));
            }
        };
        let name = Arc::clone(name);
        let mut declaration = declaration;
        if let Ok(frame) = &mut declaration {
            self.borrow_operation_helpers(position, frame)?;
        }
        let frame = self.frame(body, source)?;
        let authored = frame.body.name.as_str();
        let file = frame.file;
        let mut product = frame
            .with_declaration(&self.intrinsics, declaration)
            .open(if matches!(body, FrameAddress::StaticInitializer(_)) {
                NamespaceBodyDemand::StaticInitializer
            } else {
                demand
            })?
            .lower()
            .map_err(|refusal| refusal.in_frame(authored, file))?;
        if !matches!(body, FrameAddress::Callable(_)) {
            product.0.name.clear();
            product.0.name.push_str(&name);
        }
        Ok(product)
    }
}
