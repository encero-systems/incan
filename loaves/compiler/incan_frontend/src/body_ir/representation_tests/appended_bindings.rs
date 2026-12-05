//! An append that moves a binding the body gives up records no clone in the native plan (#3894).

use super::borrowed_plans::lowered;

/// A reduced `Iterator.collect` over a model item, and a function that appends a model it uses again.
const SOURCE: &str = r#"model Item:
    count: int

trait Source[T]:
    def __next__(mut self) -> Option[T]: ...

    def drain(mut self) -> list[T]:
        mut items: list[T] = []
        while true:
            match self.__next__():
                Some(item) => items.append(item)
                None => return items

model Countdown with Source[Item]:
    left: int

    def __next__(mut self) -> Option[Item]:
        if self.left == 0:
            return None
        self.left = self.left - 1
        return Some(Item(count=self.left))

def collected() -> list[Item]:
    mut source = Countdown(left=2)
    return source.drain()

def kept(item: Item) -> list[Item]:
    mut items: list[Item] = []
    items.append(item)
    items.append(item)
    return items
"#;

/// The clones the planned functions whose names contain `part` record, and how many functions there are.
fn planned_clones(plan: &incan_lowering::Plan, part: &str) -> (usize, usize) {
    let functions = plan
        .functions
        .iter()
        .filter(|function| function.name.contains(part))
        .map(|function| format!("{:?}", function.blocks))
        .collect::<Vec<_>>();
    let clones = functions.iter().map(|blocks| blocks.matches("Clone").count()).sum();
    (functions.len(), clones)
}

/// The reduced `collect` appends each payload `__next__` returns without a clone, while appending a model the body
/// uses again records one.
#[test]
fn an_appended_payload_is_moved_without_a_clone() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SOURCE)?;
    // A trait default lowers under a frame name that spells each byte of its source name.
    let drain = format!(
        "5_{}",
        "drain"
            .bytes()
            .map(|byte| byte.to_string())
            .collect::<Vec<_>>()
            .join("_")
    );
    let (drains, drain_clones) = planned_clones(&plan, &drain);
    let names = plan
        .functions
        .iter()
        .map(|function| function.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!((drains, drain_clones), (1, 0), "{names:?}");
    let (kept, kept_clones) = planned_clones(&plan, "kept");
    assert_eq!(kept, 1, "{names:?}");
    assert!(kept_clones > 0, "the second append of a model it uses again copies it");
    Ok(())
}
