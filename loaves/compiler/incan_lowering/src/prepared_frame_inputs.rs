//! Identify the checked input each frame is lowered from, by which rustc and the library's metadata know the frame.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use incan_mir_plan_native::{logical_span_path, with_logical_span_paths, with_native_positions};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::native_positions::NativePositionMap;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::wire_digest::WireDigest;

use super::settling::FrameScope;
use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::plan_product_inputs::{NativeExecutableInput, native_executable_input};

/// How a library names its sources: by their paths under its root, and by the positions its native code keeps.
pub struct LibraryProjection<'a> {
    /// The project root that each source path is written relative to.
    pub root: &'a Path,
    /// The native positions of the sources whose documentation the native code leaves out.
    pub positions: &'a Arc<BTreeMap<String, NativePositionMap>>,
}

impl PreparedOrdinaryFrames {
    /// Name the checked input of every frame in native order. A frame has none when nothing identifies its executable.
    ///
    /// The checker's witness carries a frame's source and dependency inputs. The executable identity binds those inputs
    /// to the declaration the frame lowers under.
    pub fn body_inputs(&self) -> Result<Vec<Option<String>>, String> {
        let mut inputs: Vec<Option<String>> = Vec::with_capacity(self.pending.len());
        for frame in &self.pending {
            let input = match &frame.declaration {
                // The roster places a synthesized function after the frame that synthesizes it.
                OrdinaryRecipe::Lifted { owner } => inputs[*owner]
                    .as_ref()
                    .map(|input| semantic_digest(&("incan.checked-native-helper/1", input, frame.name.as_ref())))
                    .transpose()
                    .map_err(|why| why.to_string())?,
                recipe => self.unbound_input(recipe, frame.source)?,
            };
            inputs.push(input.map(|input| self.bind_input(frame, input)).transpose()?);
        }
        Ok(inputs)
    }

    /// Name every frame of a library at once, independently of where its sources lie.
    pub(super) fn library_input(&self, library: &LibraryProjection<'_>) -> Result<[u8; 32], String> {
        let inputs = with_native_positions(library.positions, || {
            with_logical_span_paths(library.root, || self.body_inputs())
        })?;
        if let Some((frame, _)) = self.pending.iter().zip(&inputs).find(|(_, input)| input.is_none()) {
            return Err(format!("no checked input identifies {}", frame.name));
        }
        postcard::to_io(&inputs, WireDigest::new(std::io::sink()))
            .map(|writer| writer.finish().1)
            .map_err(|why| why.to_string())
    }

    /// Identify a checked or generated frame independently of the runtime facades this unit selects.
    fn unbound_input(&self, recipe: &OrdinaryRecipe, source: usize) -> Result<Option<String>, String> {
        if let Some(digest) = recipe.generated_input(&self.context, &self.program)? {
            return Ok(Some(digest));
        }
        let scope = self.scope();
        scope
            .frame_input(recipe, source)?
            .map(|input| scope.frame_digest(recipe, source, input))
            .transpose()
    }

    /// Join what the frame's lowering read beside its own body: the content it took from other declarations, and the
    /// runtime facades that its calls are redirected to. A frame that read neither keeps its input.
    fn bind_input(&self, frame: &PendingFrame, input: String) -> Result<String, String> {
        let input = match &frame.taken {
            Some(taken) => {
                semantic_digest(&("incan.checked-native-taken/1", input, taken)).map_err(|why| why.to_string())?
            }
            None => input,
        };
        let selected = frame
            .runtime_inputs
            .iter()
            .filter_map(|callee| self.runtime.binding(callee))
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Ok(input);
        }
        semantic_digest(&("incan.checked-runtime-binding/1", input, selected)).map_err(|why| why.to_string())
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
                let callable = match address {
                    FrameAddress::Callable(position) => Some(*position),
                    _ => None,
                };
                self.executable_input(callable, address.body(self.context)?, address.role(), source)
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
            logical_span_path(&self.files[source]),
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

    /// Prove which executable a body reads and what its checker decided, without opening it. An ordinary callable also
    /// names its position, by which an inherited dependency method is known.
    pub(super) fn executable_input(
        self,
        callable: Option<usize>,
        body: &Body,
        role: CheckedBodyRole,
        source: usize,
    ) -> Result<Option<NativeExecutableInput<'a>>, String> {
        self.program.recorded.record_body(body)?;
        if let Some(meaning) = callable.and_then(|position| self.inherited.get(&position)) {
            return Ok(Some(NativeExecutableInput::Inherited(meaning)));
        }
        let owner = role.record_node(&body.direct_call_id);
        let witness = self.witnesses.get(owner.as_ref()).map(String::as_str);
        native_executable_input(&self.program.recorded, body, role, witness, &self.files[source])
    }
}

/// Digest each body that closes a dependency's receiver template for one of this unit's classes, unless an earlier
/// attempt did. Neither unit's sources hold such a body, so its checked meaning is its input.
pub(super) fn digest_inherited(context: &BodyIrModule, inherited: &mut BTreeMap<usize, String>) -> Result<(), String> {
    let templates: BTreeSet<_> = context
        .inherited_receiver_bodies
        .iter()
        .filter_map(|template| template.canonical.as_ref())
        .collect();
    if templates.is_empty() {
        return Ok(());
    }
    for (position, body) in context.bodies.iter().enumerate() {
        if inherited.contains_key(&position)
            || body.declaring_receiver_type().is_none()
            || !body
                .canonical
                .as_ref()
                .is_some_and(|identity| templates.contains(identity))
        {
            continue;
        }
        let meaning = semantic_digest(body).map_err(|why| format!("digest an inherited dependency method: {why}"))?;
        inherited.insert(position, meaning);
    }
    Ok(())
}
