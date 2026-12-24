//! A key handed through a generic model's lookup to generic search helpers is read there, never copied, and so are
//! the stored keys it is compared with.

const SOURCE: &str = r#"
def lower_bound[T with (Clone, Ord)](values: list[T], target: T, low: int = 0) -> int:
    mut first = 0
    if low > 0:
        first = low
    mut last = len(values)
    while first < last:
        middle = (first + last) // 2
        if values[middle] < target:
            first = middle + 1
        else:
            last = middle
    return first

def holds_at[T with (Clone, Ord)](values: list[T], index: int, target: T) -> bool:
    if index < 0 or index >= len(values):
        return false
    return values[index] == target

model Sorted[K with (Clone, Ord), V with Clone]:
    keys: list[K] = []
    values: list[V] = []

    def index_of(self, key: K) -> int:
        index = lower_bound(self.keys, key)
        if holds_at(self.keys, index, key):
            return index
        return -1

    def get(self, key: K) -> Option[V]:
        index = self.index_of(key)
        if index < 0:
            return None
        return Some(self.values[index])

@derive(Eq, Ord)
model Label:
    name: str

def lookups(table: Sorted[Label, int], probe: Label) -> int:
    mut found = 0
    for _ in range(3):
        match table.get(probe):
            Some(stored) => found += stored
            None => pass
    return found
"#;

/// A sorted lookup's key and the stored keys it is compared with are read in place in every instance: no frame of
/// the lookup copies a key, so a lookup costs no copy however many comparisons its search makes.
#[test]
fn a_lookup_compares_its_keys_without_copying_them() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    let mut searched = 0;
    for function in &plan.functions {
        if !["lower_bound", "holds_at", "__incan_body_receiver"]
            .iter()
            .any(|prefix| function.name.starts_with(prefix))
        {
            continue;
        }
        searched += 1;
        let blocks = format!("{:?}", function.blocks);
        assert!(!blocks.contains("CloneModel"), "{}: {blocks}", function.name);
    }
    assert_eq!(searched, 4);
    Ok(())
}
