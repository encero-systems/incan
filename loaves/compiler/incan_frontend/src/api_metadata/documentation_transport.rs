//! Move checked docstring facts across the typed library-record boundary without a serialized document.

use internal_models_native::library_documentation::{LibraryDocstring, LibraryDocstringEntry, LibraryDocstringReturn};

use super::{ApiDocstring, ApiDocstringEntry, ApiDocstringReturn};

impl From<ApiDocstring> for LibraryDocstring {
    /// Move every checked section into its native record adapter, preserving order and optional empty text.
    fn from(value: ApiDocstring) -> Self {
        Self {
            summary: value.summary,
            params: value.params.into_iter().map(Into::into).collect(),
            returns: value.returns.map(Into::into),
            fields: value.fields.into_iter().map(Into::into).collect(),
            aliases: value.aliases.into_iter().map(Into::into).collect(),
            decorators: value.decorators.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<LibraryDocstring> for ApiDocstring {
    /// Restore the frontend's already admitted section facts directly, without parsing a text representation.
    fn from(value: LibraryDocstring) -> Self {
        Self {
            summary: value.summary,
            params: value.params.into_iter().map(Into::into).collect(),
            returns: value.returns.map(Into::into),
            fields: value.fields.into_iter().map(Into::into).collect(),
            aliases: value.aliases.into_iter().map(Into::into).collect(),
            decorators: value.decorators.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ApiDocstringEntry> for LibraryDocstringEntry {
    /// Transfer one entry's name and checked prose into the publication adapter.
    fn from(value: ApiDocstringEntry) -> Self {
        Self {
            name: value.name,
            description: value.description,
        }
    }
}

impl From<LibraryDocstringEntry> for ApiDocstringEntry {
    /// Transfer one admitted entry into the frontend's checked documentation vocabulary.
    fn from(value: LibraryDocstringEntry) -> Self {
        Self {
            name: value.name,
            description: value.description,
        }
    }
}

impl From<ApiDocstringReturn> for LibraryDocstringReturn {
    /// Transfer the optional authored return spelling independently of its checked prose.
    fn from(value: ApiDocstringReturn) -> Self {
        Self {
            ty: value.ty,
            description: value.description,
        }
    }
}

impl From<LibraryDocstringReturn> for ApiDocstringReturn {
    /// Restore the admitted return section without interpreting the authored type spelling.
    fn from(value: LibraryDocstringReturn) -> Self {
        Self {
            ty: value.ty,
            description: value.description,
        }
    }
}
