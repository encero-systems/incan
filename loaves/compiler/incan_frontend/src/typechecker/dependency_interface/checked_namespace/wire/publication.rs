//! Publication capsule projections, using the checked namespace field authority.
use super::{Cell, Project, read_fields};
#[path = "publication_0.rs"]
mod part_0;
#[path = "publication_1.rs"]
mod part_1;
#[path = "publication_2.rs"]
mod part_2;
#[path = "publication_inputs.rs"]
mod publication_inputs;

impl<T: Project> Project for std::sync::Arc<[T]> {
    /// A module's immutable export list has one payload shared by publication and its namespace owner.
    fn project(&self) -> Cell {
        T::project_list(self)
    }
    /// Allocate the checked export list once after admission of its typed fields.
    fn restore(value: Cell) -> Result<Self, String> {
        T::restore_list(value).map(std::sync::Arc::from)
    }
}

impl Project for super::super::NamespacePublication {
    /// Keep publication facts in one nested typed Crumb, under the enclosing namespace's validity.
    fn project(&self) -> Cell {
        Cell::Binary(self.encoded.clone())
    }
    /// Admit the capsule's own typed dictionary before exposing any of its checked values.
    fn restore(value: Cell) -> Result<Self, String> {
        let bytes = Vec::<u8>::restore(value)?;
        let value = crate::library_publication::ModulePublication::from_bytes(&bytes)?;
        Ok(Self {
            value: std::sync::Arc::new(value),
            encoded: bytes,
        })
    }
}

model! { incan_semantics_core::executable_representation::PreparedNativeMeaning {
    body: 0x230d8358dc8e,
    scope: 0x5f161c914988,
    documentation: 0xcaf9f906b16a,
} }

impl crate::library_publication::ModulePublication {
    /// Encode checked publication facts with their one compiler-owned typed dictionary.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        internal_models_native::namespace_publication::encode(super::to_atom(self.project()))
    }
    /// Decode and validate the same typed contribution before any package projection consumes it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let root = internal_models_native::namespace_publication::decode(bytes)?;
        let mut value = Self::restore(super::to_cell(root)?)?;
        let exports = std::sync::Arc::get_mut(&mut value.exports)
            .ok_or("publication exports escaped before their declaring origins were bound")?;
        for export in exports {
            export.identity.type_origins = std::sync::Arc::clone(&value.export_origins);
        }
        value.validate()?;
        Ok(value)
    }
}

impl Project for super::super::NamespacePublicationSource {
    /// Keep raw declaration facts inside the namespace's ordinary package-path projection and single encoding.
    fn project(&self) -> Cell {
        self.value.project()
    }

    /// Restore the typed fields and bind their shared origin table while the namespace's path resolver is active.
    fn restore(value: Cell) -> Result<Self, String> {
        let mut value = crate::library_publication::NamespacePublicationInputs::restore(value)?;
        let exports = std::sync::Arc::get_mut(&mut value.exports)
            .ok_or("publication inputs escaped before export origins were bound")?;
        for export in exports {
            export.identity.type_origins = std::sync::Arc::clone(&value.export_origins);
        }
        Ok(Self {
            value: std::sync::Arc::new(value),
        })
    }
}
