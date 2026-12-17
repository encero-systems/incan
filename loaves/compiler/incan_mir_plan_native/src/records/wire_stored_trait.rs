//! Typed checked declaration identity for an owned trait carrier in a native specialization request.

use super::schema_layout_type_records::STORED_TRAIT;
use super::wire_layout_type_records::{read_checked_type, wire_checked_type};
use crate::positions::WirePositions;
use crate::record_types::{
    CanonicalSymbolId, CheckedType, DeclarationKind, HirSourceSpan, PackageIdentity, SymbolNamespace, SymbolOrigin,
};
use crate::wire::{Wire, WireField, list, number, optional, read_list, read_optional, required, text};

pub(super) const MODULE: &[u8] = b"\x12\x09\x70\xd8\x12\x83";
pub(super) const EXPANSION: &[u8] = b"\x16\x7f\x44\x8f\x11\xf3";
pub(super) const END: &[u8] = b"\x36\x1e\x48\xd0\x30\x8f";
pub(super) const FILE: &[u8] = b"\x3b\x9c\x35\x8f\x36\xf0";
pub(super) const NAME: &[u8] = b"\x82\xa3\x53\x7f\xf0\xdb";
pub(super) const PACKAGE_NAME: &[u8] = b"\xa7\x45\xd0\x59\xb3\x52";
pub(super) const ARGUMENTS: &[u8] = b"\xb1\x92\x01\x7d\xa4\x7f";
pub(super) const START: &[u8] = b"\xcc\xed\x28\xc6\xdc\x3f";
pub(super) const PACKAGE_VERSION: &[u8] = b"\xf0\x05\x9f\x9f\x80\x2c";

/// Encode a checked trait identity without a type-display string or an extra nested serialization.
pub(super) fn write(identity: &CanonicalSymbolId, arguments: &[CheckedType]) -> Result<Wire, String> {
    if identity.kind != DeclarationKind::Trait
        || identity.namespace != SymbolNamespace::OrdinaryLexical
        || identity.scope_discriminant.is_some()
    {
        return Err("stored trait type names a non-trait declaration".into());
    }
    let (module, package_name, package_version) = match &identity.origin {
        SymbolOrigin::Module(module) => (module, Wire::NoneValue, Wire::NoneValue),
        SymbolOrigin::Package(package, module) => (
            module,
            Wire::Some(vec![Wire::Text(package.name.clone())]),
            Wire::Some(vec![Wire::Text(package.version.clone())]),
        ),
        _ => return Err("stored trait type names a foreign declaration".into()),
    };
    let span = &identity.declaration_span;
    Ok(Wire::Enum(
        STORED_TRAIT.to_vec(),
        vec![
            required(MODULE, list(module, |part| Ok(Wire::Text(part.clone())))?),
            required(
                EXPANSION,
                optional(&span.expansion, |values| {
                    list(values, |value| Ok(Wire::Signed((*value).into())))
                })?,
            ),
            required(END, Wire::Signed(span.end.into())),
            required(FILE, Wire::Text(span.file.clone())),
            required(NAME, Wire::Text(identity.declaration_name.clone())),
            required(PACKAGE_NAME, package_name),
            required(ARGUMENTS, list(arguments, wire_checked_type)?),
            required(START, Wire::Signed(span.start.into())),
            required(PACKAGE_VERSION, package_version),
        ],
    ))
}

/// Restore the checked identity, requiring either both package facts or neither.
pub(super) fn read(fields: &[WireField], positions: &WirePositions) -> Result<CheckedType, String> {
    let [
        module,
        expansion,
        end,
        file,
        name,
        package_name,
        arguments,
        start,
        package_version,
    ] = fields
    else {
        return Err("stored trait type has an invalid declaration record".into());
    };
    let module = read_list(&module.value, text)?;
    let package_name = read_optional(&package_name.value, |item| text(&item[0]))?;
    let package_version = read_optional(&package_version.value, |item| text(&item[0]))?;
    let origin = match (package_name, package_version) {
        (None, None) => SymbolOrigin::Module(module),
        (Some(name), Some(version)) => SymbolOrigin::Package(PackageIdentity { name, version }, module),
        _ => return Err("stored trait type has an incomplete package identity".into()),
    };
    let identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin,
        declaration_name: text(&name.value)?,
        kind: DeclarationKind::Trait,
        scope_discriminant: None,
        declaration_span: HirSourceSpan {
            file: text(&file.value)?,
            start: number(&start.value)?,
            end: number(&end.value)?,
            expansion: read_optional(&expansion.value, |item| read_list(&item[0], number))?,
        },
    };
    Ok(CheckedType::StoredTrait(
        identity,
        read_list(&arguments.value, |item| read_checked_type(item, positions))?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::layout::{decode_instance_request, encode_instance_request};

    /// Check the revision through the full request codec, including a package identity and nested checked argument.
    #[test]
    fn stored_trait_request_retains_its_package_and_arguments() -> Result<(), String> {
        let declaration = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package(
                PackageIdentity {
                    name: "catalog".into(),
                    version: "0.1.0".into(),
                },
                vec!["entries".into()],
            ),
            declaration_name: "Entry".into(),
            kind: DeclarationKind::Trait,
            scope_discriminant: None,
            declaration_span: HirSourceSpan {
                file: "entries.incn".into(),
                start: 5,
                end: 15,
                expansion: None,
            },
        };
        let arguments = vec![CheckedType::StoredTrait(declaration, vec![CheckedType::Never])];
        let encoded = encode_instance_request("accept", &arguments, &[], false)?;
        assert_eq!(
            decode_instance_request(&encoded)?,
            ("accept".into(), arguments, Vec::new(), false)
        );
        Ok(())
    }
}
