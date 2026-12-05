/// A native enum whose payloads cannot be duplicated through Clone.
pub enum Attribute {
    /// One owned string.
    Text(String),
    /// A list of owned attributes.
    List(Vec<Attribute>),
}

/// Render a list of text attributes.
pub fn describe(value: Attribute) -> String {
    match value {
        Attribute::Text(text) => text,
        Attribute::List(values) => values.into_iter().map(describe).collect::<Vec<_>>().join(","),
    }
}
