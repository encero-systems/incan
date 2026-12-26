//! An owner a live loan holder reads in place stays where the holder points while the holder is in use.

use super::bir;

/// Where a whole read of a local sits: a generator's source or captures, or an element of a list or tuple display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    Generator,
    Display,
}

/// The ownership fact of the first whole read of the local named `name` at each site in `main`.
fn read_facts(source: &str, name: &str) -> Result<Vec<(Site, bir::OwnershipFact)>, Box<dyn std::error::Error>> {
    let module = super::lent_reads::settled(source)?;
    let body = super::lent_reads::body(&module, "main")?;
    let read = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some(name))
        .map(|local| local.id)
        .ok_or_else(|| format!("missing local {name}"))?;
    let mut facts = Vec::new();
    super::shared_reads::walk(&body.block.stmts, &mut |statement| {
        let bir::StatementKind::Assign { rvalue, .. } = &statement.kind else {
            return;
        };
        let (site, operands): (Site, Vec<&bir::Operand>) = match rvalue {
            bir::Rvalue::Generator {
                source,
                captured_operands,
                ..
            } => (
                Site::Generator,
                std::iter::once(source).chain(captured_operands).collect(),
            ),
            bir::Rvalue::Aggregate(_, elements) => (
                Site::Display,
                elements
                    .iter()
                    .filter_map(|element| match element {
                        bir::ArgumentElement::One(operand) => Some(operand),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => return,
        };
        facts.extend(operands.into_iter().find_map(|operand| match operand {
            bir::Operand::Place(place) if place.place.local_id() == Some(read) && place.place.projection.is_empty() => {
                Some((site, place.fact))
            }
            _ => None,
        }));
    });
    Ok(facts)
}

/// The fact of the first read of `name` at `site`.
fn fact_at(source: &str, name: &str, site: Site) -> Result<bir::OwnershipFact, Box<dyn std::error::Error>> {
    read_facts(source, name)?
        .into_iter()
        .find_map(|(at, fact)| (at == site).then_some(fact))
        .ok_or_else(|| format!("no {site:?} read of {name}:\n{source}").into())
}

/// A list put into another value while a generator over it is still used keeps its copy: moving it there would leave
/// the generator reading storage the new owner may change or free. After the generator's last use the list moves, and
/// building the generator at the list's last read moves the list into it.
#[test]
fn a_list_a_live_reader_reads_is_copied_not_moved() -> Result<(), Box<dyn std::error::Error>> {
    let header = "def main() -> None:\n    outer = [10, 20]\n    inner = [1, 2]\n";
    for generator in ["(y for y in inner)", "(x + y for x in outer for y in inner)"] {
        let live = format!(
            "{header}    g = {generator}\n    mut held = [inner]\n    held[0].append(3)\n    println(g.collect())\n"
        );
        assert_eq!(
            fact_at(&live, "inner", Site::Display)?,
            bir::OwnershipFact::Clone,
            "{live}"
        );
        let finished = format!(
            "{header}    g = {generator}\n    println(g.collect())\n    mut held = [inner]\n    held[0].append(3)\n"
        );
        assert_eq!(
            fact_at(&finished, "inner", Site::Display)?,
            bir::OwnershipFact::Move,
            "{finished}"
        );
    }
    let taken = format!("{header}    println(len(inner))\n    g = (y for y in inner)\n    println(g.collect())\n");
    assert_eq!(
        fact_at(&taken, "inner", Site::Generator)?,
        bir::OwnershipFact::Move,
        "{taken}"
    );
    let carried = format!(
        "{header}    g = (y for y in inner)\n    readers = [g]\n    mut held = [inner]\n    held[0].append(3)\n    println(len(readers))\n"
    );
    assert_eq!(
        fact_at(&carried, "inner", Site::Display)?,
        bir::OwnershipFact::Clone,
        "{carried}"
    );
    Ok(())
}

/// A model a live partial borrows keeps its copy when it is put into a list, so the partial goes on reading the
/// original; after the partial's last call the model moves into the list, with no copy.
#[test]
fn a_value_a_live_partial_borrows_is_copied_not_moved() -> Result<(), Box<dyn std::error::Error>> {
    let user = "\n\nmodel User:\n    names: list[str]\n\n    def label(self, width: int, pad: int) -> int:\n        println(self.names)\n        return len(self.names) + width + pad\n";
    let header =
        "def main() -> None:\n    user = User(names=[\"first\", \"second\"])\n    call = partial user.label(pad=0)\n";
    let live = format!(
        "{header}    mut held = [user]\n    held[0].names.append(\"third\")\n    println(call(width=1))\n    println(held[0].names){user}"
    );
    assert_eq!(
        fact_at(&live, "user", Site::Display)?,
        bir::OwnershipFact::Clone,
        "{live}"
    );
    let finished = format!(
        "{header}    println(call(width=1))\n    mut held = [user]\n    held[0].names.append(\"third\")\n    println(held[0].names){user}"
    );
    assert_eq!(
        fact_at(&finished, "user", Site::Display)?,
        bir::OwnershipFact::Move,
        "{finished}"
    );
    Ok(())
}

/// A closure that borrows a list keeps reading it: while the closure may still be called, the list put into another
/// value keeps its copy. A closure that captured its own copy of the list leaves the list free to move.
#[test]
fn a_list_a_live_closure_borrows_is_copied_not_moved() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    names = [\"a\", \"b\"]\n    count = () => len(names)\n    mut held = [names]\n    held[0].append(\"c\")\n    println(count())\n    println(len(held[0]))\n";
    let module = super::lent_reads::settled(source)?;
    let body = super::lent_reads::body(&module, "main")?;
    let names = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("names"))
        .map(|local| local.id)
        .ok_or("missing local names")?;
    let mut captured = Vec::new();
    super::shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { captured_operands, .. },
            ..
        } = &statement.kind
        {
            captured.extend(captured_operands.iter().filter_map(|operand| match operand {
                bir::Operand::Place(place) if place.place.local_id() == Some(names) => Some(place.fact),
                _ => None,
            }));
        }
    });
    let display = fact_at(source, "names", Site::Display)?;
    let borrowed = captured
        .iter()
        .any(|fact| matches!(fact, bir::OwnershipFact::Borrow | bir::OwnershipFact::MutBorrow));
    assert!(
        !borrowed || display == bir::OwnershipFact::Clone,
        "{captured:?} {display:?}\n{source}"
    );
    Ok(())
}
