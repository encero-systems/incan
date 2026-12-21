//! Consume a prepared frame's authenticated inputs and publish its selected executable.

use super::{
    CheckedBodyRole, FrameProduct, FrameScope, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames, semantic_digest,
};
use crate::LoweringError;
use crate::frame::declared_callee;
use crate::function_frames::LoweredFrame;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::plan_product_inputs::{NativeExecutableInput, native_executable_input};
use crate::type_parameters::Instance;
use incan_mir_plan_native::Function;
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
        if let OrdinaryRecipe::Lifted { owner } = recipe {
            let Some(input) = self.body_input(*owner)? else {
                return Ok(None);
            };
            return semantic_digest(&("incan.checked-native-helper/1", input, selected.name.as_ref()))
                .map(Some)
                .map_err(|why| why.to_string());
        }
        let scope = self.scope();
        scope
            .frame_input(recipe, selected.source)?
            .map(|input| scope.frame_digest(recipe, selected.source, input))
            .transpose()
    }

    /// Identify the first generic application whose exact template and arguments were never declared.
    pub fn unadmitted_instance<'a>(&self, requests: &'a [Instance]) -> Option<&'a Instance> {
        requests
            .iter()
            .find(|request| !self.instances.contains(&self.context, &self.program, request))
    }

    /// Consume the selected frame and return its product and requests. A staged product comes from its one lowering
    /// at declaration; a frame declared from an earlier product lowers now, once for its whole group.
    pub fn lower(&mut self, position: usize, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        let selected = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        let owner = match &selected.declaration {
            None => return Err(format!("ordinary frame {} was already claimed", selected.name).into()),
            Some(OrdinaryRecipe::Checked(_) | OrdinaryRecipe::Instance(_)) => position,
            Some(OrdinaryRecipe::Lifted { owner }) => *owner,
            Some(_) => return self.lower_generated(position),
        };
        let mut requests = Vec::new();
        let mut product = match (self.late.remove(&position), &selected.product) {
            (Some(product), _) => product,
            (None, Some(extent)) => {
                let product = self.staged.read(extent)?;
                if position == owner {
                    self.publish_staged(position, &product)?;
                }
                product
            }
            (None, None) => {
                requests = self.produce(owner, demand)?;
                self.late
                    .remove(&position)
                    .ok_or("checked frame did not produce its declared function")?
            }
        };
        self.bind_runtime_product(owner, &mut product)?;
        self.pending[position].declaration = None;
        Ok((product.function, product.externals, requests, Vec::new()))
    }

    /// Lower a frame that an earlier product declared, and keep every function rustc can still ask for.
    fn produce(&mut self, owner: usize, demand: NamespaceBodyDemand) -> Result<Vec<Instance>, LoweringError> {
        let (function, externals, requests, helpers) = self.lower_owner(owner, demand)?;
        let declared = &self.pending[owner].helpers;
        if !helpers
            .iter()
            .map(|helper| helper.name.as_str())
            .eq(declared.iter().map(|&helper| self.pending[helper].name.as_ref()))
        {
            return Err(format!(
                "checked body of {} synthesizes other functions than it declared",
                self.pending[owner].name
            )
            .into());
        }
        let declares = |position: usize, product: &Function| {
            let header = self.pending[position].header.as_ref();
            header.is_none_or(|header| *header.declaration() == product.declaration())
        };
        if !declares(owner, &function) || !declared.iter().zip(&helpers).all(|(&at, helper)| declares(at, helper)) {
            return Err(format!(
                "checked body of {} lowers to other native declarations than it declared",
                self.pending[owner].name
            )
            .into());
        }
        let externals = std::iter::once(externals).chain(std::iter::repeat_with(Vec::new));
        let functions = std::iter::once((owner, function)).chain(declared.iter().copied().zip(helpers));
        for ((position, function), externals) in functions.zip(externals) {
            let slot = &self.pending[position];
            if slot.declaration.is_some() && slot.product.is_none() {
                self.late.insert(
                    position,
                    FrameProduct {
                        function,
                        externals,
                        requests: None,
                    },
                );
            }
        }
        Ok(requests)
    }

    /// Identify the checked owner of a generated helper before opening their shared executable.
    pub fn executable_owner(&self, position: usize) -> usize {
        self.pending
            .get(position)
            .and_then(|frame| match &frame.declaration {
                Some(OrdinaryRecipe::Lifted { owner }) => Some(*owner),
                _ => None,
            })
            .unwrap_or(position)
    }

    /// Apply only the facade declarations this owner was authorized to use before producing its executable.
    fn bind_runtime_product(&self, owner: usize, product: &mut FrameProduct) -> Result<(), String> {
        if self.runtime.bindings.is_empty() {
            return Ok(());
        }
        let declared = &self.pending[owner].runtime_inputs;
        if let Some(external) = product.externals.iter().find(|external| {
            let selected = declared_callee(external);
            self.runtime.binding(&selected).is_some() && !declared.contains(&selected)
        }) {
            return Err(format!(
                "checked body selected an undeclared runtime binding `{}`",
                external.path
            ));
        }
        self.runtime.redirect_owned(&mut product.function)?;
        product
            .externals
            .retain(|external| self.runtime.binding(&declared_callee(external)).is_none());
        Ok(())
    }

    /// Lower a frame that its declaration generates entirely, with no checked body behind it.
    fn lower_generated(&mut self, position: usize) -> Result<LoweredFrame, LoweringError> {
        let recipe = self.pending[position]
            .declaration
            .take()
            .ok_or("generated frame was already claimed")?;
        let (function, externals) = match recipe {
            OrdinaryRecipe::Checked(_) | OrdinaryRecipe::Instance(_) | OrdinaryRecipe::Lifted { .. } => {
                return Err("checked frame requires its lowered product".into());
            }
            OrdinaryRecipe::Open(_) => return Err("open function requires its placed product".into()),
            OrdinaryRecipe::Generated(root) => {
                return root
                    .lower(&self.program.constructors, &self.context, &self.intrinsics)
                    .map_err(Into::into);
            }
            OrdinaryRecipe::RuntimeAdapter(adapter) => (adapter.lower()?, Vec::new()),
            OrdinaryRecipe::CachedBinding(binding) => binding.lower(&self.program)?,
            OrdinaryRecipe::GeneratorConstructor(constructor) => (constructor.lower()?, Vec::new()),
            OrdinaryRecipe::BoxedFuture(export) => (export.lower(), Vec::new()),
            OrdinaryRecipe::AsyncRunner(entry) => (entry.lower()?, Vec::new()),
            OrdinaryRecipe::ModuleInitializer(entry) => (entry.lower()?, Vec::new()),
            OrdinaryRecipe::LiteralStatic(entry) => {
                entry.lower(&self.context, &self.program, &self.unions, &self.intrinsics)?
            }
            OrdinaryRecipe::ScalarAccessor(entry) => entry.lower(&self.program)?,
        };
        let mut product = FrameProduct {
            function,
            externals,
            requests: None,
        };
        self.bind_runtime_product(position, &mut product)?;
        Ok((product.function, product.externals, Vec::new(), Vec::new()))
    }

    /// Lower one checked frame through the same route its declaration takes.
    pub(super) fn lower_checked(
        &self,
        position: usize,
        demand: NamespaceBodyDemand,
    ) -> Result<LoweredFrame, LoweringError> {
        let selected = &self.pending[position];
        let recipe = selected
            .declaration
            .as_ref()
            .ok_or("ordinary frame was already claimed")?;
        let lines = self
            .lines
            .get(&selected.source)
            .ok_or("checked frame has no selected line index")?;
        self.scope()
            .lower(recipe, selected.source, Arc::clone(&lines.0), demand)
    }
}

impl<'a> FrameScope<'a> {
    /// Lend the declaration a checked frame or closed instance lowers under.
    pub(super) fn frame_body<'r>(self, recipe: &'r OrdinaryRecipe) -> Result<&'r Body, String>
    where
        'a: 'r,
    {
        match recipe {
            OrdinaryRecipe::Checked(address) => address.body(self.context),
            OrdinaryRecipe::Instance(instance) => Ok(instance.declaration()),
            _ => Err("generated frame has no checked declaration".into()),
        }
    }

    /// Prove which executable a checked frame or closed instance lowers, without opening it.
    pub(super) fn frame_input(
        self,
        recipe: &OrdinaryRecipe,
        source: usize,
    ) -> Result<Option<NativeExecutableInput<'a>>, String> {
        match recipe {
            OrdinaryRecipe::Checked(address) => {
                self.executable_input(address.body(self.context)?, address.role(), source)
            }
            OrdinaryRecipe::Instance(instance) => instance.executable(self, source),
            _ => Err("missing generated ordinary frame input".into()),
        }
    }

    /// Bind a frame's executable to the declaration and unit options it lowers under.
    pub(super) fn frame_digest(
        self,
        recipe: &OrdinaryRecipe,
        source: usize,
        input: NativeExecutableInput<'_>,
    ) -> Result<String, String> {
        let address = match recipe {
            OrdinaryRecipe::Checked(address) => address,
            OrdinaryRecipe::Instance(instance) => return instance.digest(self, source, input),
            _ => return Err("missing generated ordinary frame input".into()),
        };
        let body = address.body(self.context)?;
        // The digest drops the canonical identity's declaration span. The role stands in for the owner node, whose
        // spelling carries the declaration's byte range, so moving a declaration's bytes leaves its input unchanged.
        let body_input = (
            "incan.checked-native-body/3",
            &body.canonical,
            address.role(),
            input,
            incan_mir_plan_native::logical_span_path(&self.files[source]),
            self.program.overflow_checks,
        );
        if body.nominal_instantiation.is_empty() {
            semantic_digest(&body_input)
        } else {
            semantic_digest(&(
                "incan.checked-native-owner-instance/1",
                body_input,
                &body.nominal_instantiation,
            ))
        }
        .map_err(|why| why.to_string())
    }

    /// Prove which executable a frame reads and what its checker decided, without opening it.
    pub(super) fn executable_input(
        self,
        body: &Body,
        role: CheckedBodyRole,
        source: usize,
    ) -> Result<Option<NativeExecutableInput<'a>>, String> {
        if self.inherits_dependency_template(body) {
            return semantic_digest(body)
                .map(|digest| Some(NativeExecutableInput::Inherited(digest)))
                .map_err(|why| format!("digest an inherited dependency method: {why}"));
        }
        let owner = role.record_node(&body.direct_call_id);
        let witness = self.witnesses.get(owner.as_ref()).map(String::as_str);
        native_executable_input(&self.program.recorded, body, role, witness, &self.files[source])
    }

    /// Whether a frame closes a receiver template that the unit retained from a dependency for one of its classes.
    /// Only dependency templates are retained this way; the scan runs once per input request of a receiver frame.
    fn inherits_dependency_template(self, body: &Body) -> bool {
        body.declaring_receiver_type().is_some()
            && body.canonical.as_ref().is_some_and(|identity| {
                self.context
                    .inherited_receiver_bodies
                    .iter()
                    .any(|template| template.canonical.as_ref() == Some(identity))
            })
    }
}
