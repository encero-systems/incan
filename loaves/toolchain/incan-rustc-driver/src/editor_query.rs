//! Move the compiler's semantic editor index into the shared private exchange model.

use incan_frontend::editor_loaves::{EditorLoaves, LoafMember, MemberKind};

/// Encode one complete current-form index without retaining a second semantic index or JSON projection.
pub(crate) fn encode(index: EditorLoaves) -> Result<Vec<u8>, String> {
    let index = internal_models::EditorLoaves {
        digest: index.digest,
        loaves: index
            .loaves
            .into_iter()
            .map(|loaf| internal_models::EditorLoaf {
                key: loaf.key,
                name: loaf.name,
                version: loaf.version,
                standard_roots: loaf.standard_roots,
                binding_root: loaf.binding_root,
                modules: loaf
                    .modules
                    .into_iter()
                    .map(|module| internal_models::EditorModule {
                        path: module.path,
                        members: module.members.into_iter().map(member).collect(),
                    })
                    .collect(),
                flat_exports: loaf.flat_exports.into_iter().map(member).collect(),
            })
            .collect(),
    };
    incan_semantics_core::incan_call!(internal_models::encode_editor_loaves(&index))
}

/// Preserve the public member-kind spellings while moving all owned member facts into the typed query model.
fn member(member: LoafMember) -> internal_models::EditorMember {
    let kind = match member.kind {
        MemberKind::Module => "module",
        MemberKind::Function => "function",
        MemberKind::Class => "class",
        MemberKind::Interface => "interface",
        MemberKind::Enum => "enum",
        MemberKind::TypeParameter => "type_parameter",
        MemberKind::Constant => "constant",
        MemberKind::Reference => "reference",
    };
    internal_models::EditorMember {
        name: member.name,
        kind: kind.into(),
        detail: member.detail,
        markdown: member.markdown,
    }
}
