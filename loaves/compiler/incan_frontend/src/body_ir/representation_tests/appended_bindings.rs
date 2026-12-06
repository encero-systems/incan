//! An append that moves a binding the body gives up records no clone in the native plan (#3894).

use super::borrowed_plans::lowered;
use incan_mir_plan_native::{Callee, CalleeKind, TerminatorKind};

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

/// Count functions matching `part` and the model clone calls in their planned blocks.
fn planned_clones(plan: &incan_lowering::Plan, part: &str) -> (usize, usize) {
    let mut functions = 0;
    let mut clones = 0;
    for function in plan.functions.iter().filter(|function| function.name.contains(part)) {
        functions += 1;
        clones += function
            .blocks
            .iter()
            .filter(|block| {
                matches!(
                    &block.terminator.kind,
                    TerminatorKind::Call(
                        Callee {
                            kind: CalleeKind::CloneModel(..),
                            ..
                        },
                        ..
                    )
                )
            })
            .count();
    }
    (functions, clones)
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
    assert!(kept_clones > 0, "appending a model the body uses again copies it");
    Ok(())
}
