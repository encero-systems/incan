//! A stored property retains its producer's checked contract, including an imported trait requirement.

use super::{program, refusals_against, seal};
use crate::typechecker::TypeChecker;
use crate::typechecker::dependency_interface::checked_namespace::wire::{to_atom, to_cell};
use crate::typechecker::dependency_interface::{CheckedNamespaceInterface, NamespaceCell, NamespaceCrumb};
use std::sync::Arc;

/// The actual native typed codec, so a cell-only projection cannot hide a missing schema field.
struct Crumb;
impl NamespaceCrumb for Crumb {
    /// Encode the typed property records under the namespace's dictionary.
    fn write(&self, root: NamespaceCell) -> Result<Vec<u8>, String> {
        internal_models_native::encode_namespace_interface(&to_atom(root))
    }
    /// Decode every typed field before the frontend admits its contract.
    fn read(&self, bytes: &[u8]) -> Result<NamespaceCell, String> {
        to_cell(internal_models_native::decode_namespace_interface(bytes)?).map_err(String::from)
    }
}

/// Exercise accepted field narrowing, live-source conflicts, malformed records and abstract trait requirements.
pub(super) fn check() -> Result<(), String> {
    let source = program(concat!(
        "pub trait Text:\n    property text -> Borrowed[str] from self\n\n",
        "pub model Label with Text:\n    pub label: str\n    pub other: int\n",
        "    pub property text -> Borrowed[str] from self.label:\n        return self.label\n",
        "    property private_text -> Borrowed[str] from self.label:\n        return self.label\n\n",
        "pub class Base:\n    pub label: str\n",
        "    pub property text -> Borrowed[str] from self.label:\n        return self.label\n\n",
        "pub class Child extends Base:\n    pub other: int\n",
    ))?;
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("viewlib".into()));
    checker.set_current_module_path(Some(vec!["parts".into()]));
    checker.check_test_program(&source).map_err(|why| format!("{why:?}"))?;
    let sealed = seal("parts", &source, &mut checker)?;
    let encoded = sealed.retained.to_bytes(&Crumb).map_err(|why| why.to_string())?;
    let retained = CheckedNamespaceInterface::from_bytes(&encoded, &Crumb).map_err(|why| why.to_string())?;
    let restored = retained.installable()?;
    assert_eq!(restored.input_contracts, sealed.fresh.input_contracts);
    assert_eq!(
        restored.input_contracts.len(),
        3,
        "trait, model and base getter contracts"
    );
    let mut obsolete = retained.clone();
    obsolete.schema = CheckedNamespaceInterface::SCHEMA - 1;
    assert!(
        obsolete.installable().is_err(),
        "older schemas are absent, never adapted"
    );
    let mut incomplete = retained.clone();
    let property = incomplete
        .api
        .declarations
        .iter_mut()
        .find_map(|declaration| {
            let crate::api_metadata::ApiDeclaration::Model(owner) = declaration else {
                return None;
            };
            owner.properties.first_mut()
        })
        .ok_or("missing model property")?;
    property.ownership = None;
    assert!(
        incomplete.installable().is_err(),
        "an explicit result cannot lose its checked contract"
    );
    for (mutation, refused) in [
        ("", false),
        ("    value.other = 9\n", false),
        ("    value.label = \"changed\"\n", true),
    ] {
        for (owner, arguments) in [
            ("Label", "label=\"hello\", other=0"),
            ("Child", "label=\"hello\", other=0"),
        ] {
            let consumer = program(&format!(
                "from parts import {owner}\ndef main() -> None:\n    mut value = {owner}({arguments})\n    view = value.text\n{mutation}    println(view)\n"
            ))?;
            for interface in [&sealed.fresh, &restored] {
                let errors = refusals_against(
                    &consumer,
                    &["parts"],
                    std::slice::from_ref(&source),
                    Some(vec![Arc::clone(interface)]),
                );
                assert_eq!(
                    errors.iter().any(|error| error.stable_code() == Some("INCAN-T0126")),
                    refused,
                    "{owner}: {errors:?}"
                );
                if !refused {
                    assert!(errors.is_empty(), "{errors:?}");
                }
            }
        }
    }
    // An importing declaration adopts the checked trait; omitting its getter or changing its mode is refused.
    for (body, accepted) in [
        (
            "    pub property text -> Borrowed[str] from self.label:\n        return self.label\n",
            true,
        ),
        ("", false),
        (
            "    pub property text -> Owned[str]:\n        return \"owned\"\n",
            false,
        ),
    ] {
        let consumer = program(&format!(
            "from parts import Text\npub model Local with Text:\n    pub label: str\n{body}"
        ))?;
        let errors = refusals_against(
            &consumer,
            &["parts"],
            std::slice::from_ref(&source),
            Some(vec![Arc::clone(&restored)]),
        );
        assert_eq!(errors.is_empty(), accepted, "trait adoption: {errors:?}");
    }
    Ok(())
}
