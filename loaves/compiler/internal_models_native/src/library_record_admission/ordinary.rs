//! Immutable admission state derived from each current archive model's existing description.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use internal_models_bindings::Description;

use super::RecordAdmission;
use crate::library_declaration_rows::LibraryDeclarationKind;
use crate::library_fact_families::RecordFamily;

/// The exact closed selector indexes one small prepared dictionary for the compiler process's lifetime.
type Registry = BTreeMap<Arc<[u8]>, RecordAdmission>;
/// A root borrows its complete fixed description from the ordinary encoding owner.
type Model = (&'static [u8], &'static Description);

static MODELS: LazyLock<Result<Registry, String>> = LazyLock::new(prepare);

/// Select only a currently registered model; retired generic envelopes acquire no publication reader.
pub(crate) fn registered(root: &[u8]) -> Result<Option<&'static RecordAdmission>, String> {
    Ok(MODELS.as_ref().map_err(Clone::clone)?.get(root))
}

/// Prepare each family once from its owner's declarations, then register the independently addressed native indexes.
fn prepare() -> Result<Registry, String> {
    let mut registry = Registry::new();
    for family in RecordFamily::ALL {
        let (root, description) = model(family)?;
        insert(&mut registry, root, description)?;
    }
    let names = crate::incan_call!(internal_models_bindings::native_type_names_description());
    insert(&mut registry, crate::library_native_names::schema()?.1, &names)?;
    let paths = crate::incan_call!(internal_models_bindings::native_paths_description());
    insert(&mut registry, crate::library_native_paths::schema()?.1, &paths)?;
    Ok(registry)
}

/// Keep selector routing in the registered family domain; field identities and types come only from the owners.
fn model(family: RecordFamily) -> Result<Model, String> {
    match family {
        RecordFamily::Alias
        | RecordFamily::Partial
        | RecordFamily::Model
        | RecordFamily::Class
        | RecordFamily::Function
        | RecordFamily::Trait
        | RecordFamily::Enum
        | RecordFamily::TypeAlias
        | RecordFamily::Newtype
        | RecordFamily::Const
        | RecordFamily::Static
        | RecordFamily::MadePrivateType
        | RecordFamily::TraitImplementation => {
            let kind = LibraryDeclarationKind::from_name(family.as_str()).ok_or_else(|| missing_model(family))?;
            crate::library_declaration_rows::publication_model(kind)
        }
        RecordFamily::SoftKeyword | RecordFamily::EnumVariant | RecordFamily::DeclarationSource => {
            crate::library_name_facts::publication_model(family)?.ok_or_else(|| missing_model(family))
        }
        RecordFamily::ExecutableDescriptor | RecordFamily::ExecutableRangeSet => {
            crate::library_executable_facts::publication_model(family)?.ok_or_else(|| missing_model(family))
        }
        RecordFamily::PublicIdentities
        | RecordFamily::RuntimeBindings
        | RecordFamily::RuntimeBinding
        | RecordFamily::ExecutableRange => {
            crate::library_runtime_facts::publication_model(family)?.ok_or_else(|| missing_model(family))
        }
        RecordFamily::Metadata => crate::library_metadata::publication_model(),
        RecordFamily::Documentation => crate::library_documentation::publication_model(),
        RecordFamily::SourcePosition => crate::source_position_records::publication_model(),
        RecordFamily::Vocabulary => crate::library_vocabulary_facts::publication_model(),
        RecordFamily::ContractMetadata => crate::library_contract_record::publication_model(),
        RecordFamily::PublicNamespace => crate::library_namespace_facts::publication_model(),
        RecordFamily::TypeScope => crate::library_type_scope::publication_model(),
        RecordFamily::InstallRecord => crate::library_install_record::publication_model(),
    }
}

/// Name the specific family's absent declaration instead of blaming the selected record's unrelated schema.
fn missing_model(family: RecordFamily) -> String {
    format!(
        "compiler record family {} has no current publication model; register its declared model before publishing",
        family.as_str()
    )
}

/// Share one selector allocation with its map key and retain only prepared schema metadata, never producer bytes.
fn insert(registry: &mut Registry, root: &[u8], description: &Description) -> Result<(), String> {
    let admission = RecordAdmission::prepare(root, std::slice::from_ref(description))?;
    if registry.insert(Arc::clone(&admission.root), admission).is_some() {
        return Err(format!(
            "compiler publication root {} is registered twice; give each declared model its own selector",
            crate::hex_text::hexlify(root),
        ));
    }
    Ok(())
}
