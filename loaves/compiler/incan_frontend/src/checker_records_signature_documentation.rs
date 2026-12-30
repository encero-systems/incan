//! Documentation witnesses carried by selected checked namespaces.

use super::GraphBodyRecords;
use std::collections::BTreeSet;
use std::sync::Arc;

impl GraphBodyRecords {
    /// Bind the documentation read sets of namespaces the graph offered to this compilation.
    pub fn with_signature_documentation(
        mut self,
        reads: internal_models_native::signature_documentation_records::SignatureDocumentationPage,
    ) -> Self {
        self.signature_documentation = Arc::new(reads);
        self
    }

    /// Retain the read set only for a namespace this activation restored without checking its source.
    pub fn restored_signature_documentation(
        &self,
        source: &str,
    ) -> Option<&BTreeSet<internal_models_native::library_fact_archive::SignatureDocumentationRead>> {
        self.signature_documentation.published.get(source)
    }

    /// Source witnesses travel with fully retained namespaces as the published witnesses do.
    pub fn restored_source_signature_documentation(
        &self,
        source: &str,
    ) -> Option<&BTreeSet<internal_models_native::signature_documentation_records::SourceSignatureRead>> {
        self.signature_documentation.sources.get(source)
    }
}
