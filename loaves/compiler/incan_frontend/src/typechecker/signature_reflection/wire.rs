//! Project reflected checked facts under the compiler's signature reflection schema.

use std::collections::BTreeMap;

use incan_semantics_core::{decode_emitted_symbol, encode_emitted_symbol};
use internal_models_native::library_fact_archive::SignatureDocumentationRead;
use internal_models_native::namespace_rows::NamespaceAtom;
use internal_models_native::signature_reflection_records as record;

use crate::typechecker::dependency_interface::{CheckedCellProjection, NamespaceCell as Cell, to_atom, to_cell};

use super::{CheckedSignatureReflection, ReflectedDocumentation, ReflectedParameter, ReflectedReceiver, ReflectedType};

impl CheckedSignatureReflection {
    /// Encode checked types, parsed docs and the selected published edge in the compiler's typed field model.
    pub(crate) fn encode_record(&self) -> Result<Vec<u8>, String> {
        let parameters = self.parameters.iter().map(ReflectedParameter::project).collect();
        let published_read = match &self.published_read {
            None => Cell::None,
            Some(read) => {
                let revision = if read.revision == "absent" {
                    Cell::None
                } else {
                    let digest = hex::decode(&read.revision).map_err(|error| error.to_string())?;
                    if digest.len() != 32 || hex::encode(&digest) != read.revision {
                        return Err("invalid signature documentation read revision".into());
                    }
                    Cell::Some(Box::new(Cell::Binary(digest)))
                };
                Cell::Some(Box::new(Cell::Tuple(vec![
                    read.provider.project(),
                    read.anchor.project(),
                    revision,
                ])))
            }
        };
        let cell = Cell::Record(vec![
            field(b"params", Cell::List(parameters)),
            field(b"return", self.returns.project()),
            field(
                b"recvrs",
                self.receiver
                    .as_ref()
                    .map(ReflectedReceiver::project)
                    .map_or(Cell::None, |cell| Cell::Some(Box::new(cell))),
            ),
            field(b"typarm", self.type_parameters.project()),
            field(b"name__", self.name.project()),
            field(b"ident_", self.identity.project()),
            field(b"doc___", self.doc.project()),
            field(b"pread_", published_read),
            field(b"sread_", self.source_read.project()),
        ]);
        record::encode(&to_atom(cell))
    }

    /// Read a checked reflection from the selected Crumb model before rebinding it to a syntax node.
    pub(crate) fn decode_record(bytes: &[u8]) -> Result<Self, String> {
        let Cell::Record(fields) = to_cell(record::decode(bytes)?).map_err(String::from)? else {
            return Err("invalid checked signature reflection".into());
        };
        let mut fields = fields.into_iter().collect::<BTreeMap<_, _>>();
        let Cell::List(parameters) = take(&mut fields, b"params")? else {
            return Err("invalid reflected signature parameter list".into());
        };
        let parameters = parameters
            .into_iter()
            .map(ReflectedParameter::restore)
            .collect::<Result<Vec<_>, _>>()?;
        let receiver = match take(&mut fields, b"recvrs")? {
            Cell::None => None,
            Cell::Some(value) => Some(ReflectedReceiver::restore(*value)?),
            _ => return Err("invalid reflected signature receiver option".into()),
        };
        let published_read = match to_atom(take(&mut fields, b"pread_")?) {
            NamespaceAtom::Missing => None,
            NamespaceAtom::Present(values) => {
                let Ok([NamespaceAtom::TupleItems(items)]) = <[NamespaceAtom; 1]>::try_from(values) else {
                    return Err("invalid signature documentation read option".into());
                };
                let (provider, anchor, revision) = record::parse_read(items)?;
                Some(SignatureDocumentationRead {
                    provider,
                    anchor,
                    revision,
                })
            }
            _ => return Err("invalid signature documentation read field".into()),
        };
        Ok(Self {
            parameters,
            returns: ReflectedType::restore(take(&mut fields, b"return")?)?,
            receiver,
            type_parameters: CheckedCellProjection::restore(take(&mut fields, b"typarm")?)?,
            name: CheckedCellProjection::restore(take(&mut fields, b"name__")?)?,
            identity: CheckedCellProjection::restore(take(&mut fields, b"ident_")?)?,
            doc: ReflectedDocumentation::restore(take(&mut fields, b"doc___")?)?,
            published_read,
            source_read: CheckedCellProjection::restore(take(&mut fields, b"sread_")?)?,
        })
    }
}

impl ReflectedParameter {
    /// Preserve the source name, invocation kind, checked type and two independent flags.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![
            self.name.project(),
            self.kind.project(),
            self.ty.project(),
            self.required.project(),
            self.mutable.project(),
        ])
    }

    /// Restore the caller-visible parameter after the five fields have been admitted.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Tuple(fields) = value else {
            return Err("invalid reflected parameter".into());
        };
        let Ok([name, kind, ty, required, mutable]) = <[Cell; 5]>::try_from(fields) else {
            return Err("invalid reflected parameter fields".into());
        };
        Ok(Self {
            name: CheckedCellProjection::restore(name)?,
            kind: CheckedCellProjection::restore(kind)?,
            ty: ReflectedType::restore(ty)?,
            required: CheckedCellProjection::restore(required)?,
            mutable: CheckedCellProjection::restore(mutable)?,
        })
    }
}

impl ReflectedReceiver {
    /// Persist the exact source and access of the checked receiver in one pair.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![self.source.project(), self.access.project()])
    }

    /// Restore the pair before constructing a reflected receiver.
    fn restore(value: Cell) -> Result<Self, String> {
        let (source, access) = <(String, String)>::restore(value)?;
        Ok(Self { source, access })
    }
}

impl ReflectedType {
    /// Reuse the checked Incan type model for values still open over a caller's binders.
    fn project(&self) -> Cell {
        match self {
            Self::Display(name) => variant(b"disply", name.project()),
            Self::Specialized(ty) => variant(b"specal", ty.project()),
        }
    }

    /// Restore the display or specialization alternative without interpreting the display spelling as a type.
    fn restore(value: Cell) -> Result<Self, String> {
        let (tag, value) = payload(value)?;
        if tag == identity(b"disply") {
            return String::restore(value).map(Self::Display);
        }
        if tag == identity(b"specal") {
            return incan_semantics_core::IncanType::restore(value).map(Self::Specialized);
        }
        Err("invalid reflected type alternative".into())
    }
}

impl ReflectedDocumentation {
    /// Bind local prose by its checked stable identity and preserve parsed public sections as typed fields.
    fn project(&self) -> Cell {
        match self {
            Self::None => Cell::Variant(identity(b"absent"), Vec::new()),
            Self::Source(owner) => variant(b"source", Cell::Text(encode_emitted_symbol(owner))),
            Self::Published(doc) => variant(b"publsh", doc.project()),
        }
    }

    /// Restore either local documentation ownership or the already observed published section values.
    fn restore(value: Cell) -> Result<Self, String> {
        if matches!(&value, Cell::Variant(tag, fields) if *tag == identity(b"absent") && fields.is_empty()) {
            return Ok(Self::None);
        }
        let (tag, value) = payload(value)?;
        if tag == identity(b"source") {
            let spelling = String::restore(value)?;
            return decode_emitted_symbol(&spelling)
                .map_err(|error| error.to_string())?
                .map(Self::Source)
                .ok_or("invalid reflected documentation source identity".into());
        }
        if tag == identity(b"publsh") {
            return crate::api_metadata::ApiDocstring::restore(value).map(Self::Published);
        }
        Err("invalid reflected documentation alternative".into())
    }
}

/// Bind the Crumb member's six bytes to the checked cell projection's numeric selector.
fn identity(bytes: &[u8; 6]) -> u64 {
    bytes.iter().fold(0, |identity, byte| identity << 8 | u64::from(*byte))
}

/// Match a logical cell to its declared field.
fn field(key: &[u8; 6], value: Cell) -> (u64, Cell) {
    (identity(key), value)
}

/// Select one required field from the admitted reflection record.
fn take(fields: &mut BTreeMap<u64, Cell>, key: &[u8; 6]) -> Result<Cell, String> {
    fields
        .remove(&identity(key))
        .ok_or_else(|| "missing checked signature reflection field".into())
}

/// Project a reflection alternative with one domain value.
fn variant(tag: &[u8; 6], value: Cell) -> Cell {
    Cell::Variant(identity(tag), vec![field(b"value_", value)])
}

/// Restore the one payload of a reflected type or documentation alternative.
fn payload(value: Cell) -> Result<(u64, Cell), String> {
    let Cell::Variant(tag, fields) = value else {
        return Err("invalid checked signature reflection alternative".into());
    };
    match <[(u64, Cell); 1]>::try_from(fields) {
        Ok([(key, value)]) if key == identity(b"value_") => Ok((tag, value)),
        _ => Err("invalid checked signature reflection payload".into()),
    }
}

#[cfg(test)]
mod tests {
    use incan_lang::lang::surface::constructors::{self, ConstructorId};
    use incan_semantics_core::stable_identity::{StableDeclarationId, StableDeclarationLocation};
    use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

    use super::{
        CheckedSignatureReflection, ReflectedDocumentation, ReflectedParameter, ReflectedReceiver, ReflectedType,
    };

    /// Reopen an erased callable's specialization and its local doc owner using the typed record.
    #[test]
    fn typed_signature_reflection_reopens_specialized_types_and_local_docs() -> Result<(), String> {
        let callable = CheckedSignatureReflection {
            parameters: vec![ReflectedParameter {
                name: Some("item".into()),
                kind: "positional_only".into(),
                ty: ReflectedType::Specialized(IncanType::TypeVar("T".into())),
                required: true,
                mutable: false,
            }],
            returns: ReflectedType::Display(constructors::as_str(ConstructorId::None).into()),
            receiver: Some(ReflectedReceiver {
                source: "bound".into(),
                access: "read".into(),
            }),
            type_parameters: vec!["T".into()],
            name: Some("collect".into()),
            identity: None,
            doc: ReflectedDocumentation::Source(StableDeclarationId {
                declaration_name: "collect".into(),
                namespace: SymbolNamespace::OrdinaryLexical,
                origin: SymbolOrigin::Module(vec!["example".into()]),
                kind: SemanticSourceTargetKind::Function,
                location: StableDeclarationLocation::ModuleLevel,
                signature: None,
            }),
            published_read: None,
            source_read: None,
        };
        let bytes = callable.encode_record()?;
        assert_eq!(CheckedSignatureReflection::decode_record(&bytes)?, callable);
        Ok(())
    }
}
