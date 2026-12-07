/// A named value with private string storage.
pub struct Item(String);

impl Item {
    /// Borrow the stored name from this value.
    pub fn name(&self) -> &str {
        &self.0
    }
}

/// Build a value to exercise string inference on the consumer side.
pub fn item() -> Item {
    Item(String::from("node-éx"))
}
