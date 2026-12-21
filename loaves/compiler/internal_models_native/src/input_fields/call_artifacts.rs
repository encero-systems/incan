//! Grammar of the call-artifact rows whose values have structure of their own.

use super::{Checked, Reader};
use crate::CodecFault::Malformed;
use crate::call_artifact_codecs::CallArtifactCodec;
use crate::checker_field_grammar::parameters_end;

/// Return where one call-artifact row's values stop under the grammar of the codec that wrote them.
pub(crate) fn call_artifact_end(codec: CallArtifactCodec, values: &[String]) -> Checked<usize> {
    let mut r = Reader {
        tokens: values,
        pos: 0,
        strict: true,
        max_node: 0,
        tuple_slots: false,
    };
    match codec {
        CallArtifactCodec::SpanType => r.value_type()?,
        CallArtifactCodec::Method => {
            r.handle()?;
            r.method_dispatch()?;
        }
        CallArtifactCodec::ReexportCall => {
            r.handle()?;
            r.pos = parameters_end(values, r.pos, 0)?;
        }
        CallArtifactCodec::ConstructorBinding => {
            r.handle()?;
            r.constructor_binding()?;
        }
        CallArtifactCodec::IsInstanceTarget => {
            r.handle()?;
            if r.present()? {
                r.handle()?;
            }
            r.value_type()?;
        }
        CallArtifactCodec::FixedUnpack => r.fixed_unpack()?,
        CallArtifactCodec::GeneratedMembers => r.generated_members()?,
        CallArtifactCodec::ErrorDisplays => r.error_displays()?,
        plain if plain.admits_plain_values(values) => return Ok(values.len()),
        _ => return Err(Malformed),
    }
    Ok(r.pos)
}

impl Reader<'_> {
    /// Read one trait dispatch with its module path, type arguments and implementation-bound associated types.
    fn method_dispatch(&mut self) -> Checked<()> {
        self.tag(&["trait"])?;
        self.handle()?;
        if self.present()? {
            for _ in 0..self.count()? {
                self.handle()?;
            }
        }
        for _ in 0..self.count()? {
            self.value_type()?;
        }
        for _ in 0..self.count()? {
            self.handle()?;
            for _ in 0..self.count()? {
                self.handle()?;
                for _ in 0..self.count()? {
                    self.value_type()?;
                }
                for _ in 0..self.count()? {
                    self.handle()?;
                    self.value_type()?;
                }
                self.tag(&["standard", "rust-capability", "source-callable"])?;
            }
        }
        self.flag()
    }

    /// Read a field binding: its argument slots and its strictly ascending defaulted slots fill every field once.
    fn constructor_binding(&mut self) -> Checked<()> {
        let fields = self.number()?;
        if fields > self.tokens.len() {
            return Err(Malformed);
        }
        let mut filled = vec![false; fields];
        for defaulted in [false, true] {
            let mut previous = None;
            for _ in 0..self.count()? {
                let slot = self.number()?;
                if defaulted && previous.is_some_and(|earlier| earlier >= slot) {
                    return Err(Malformed);
                }
                previous = Some(slot);
                match filled.get_mut(slot) {
                    Some(free) if !*free => *free = true,
                    _ => return Err(Malformed),
                }
            }
        }
        if filled.contains(&false) {
            return Err(Malformed);
        }
        Ok(())
    }

    /// Read what a fixed unpack binds: a checked type at each position, or each keyword's name.
    fn fixed_unpack(&mut self) -> Checked<()> {
        let positional = self.tag(&["positional", "keyword"])? == "positional";
        for _ in 0..self.count()? {
            if positional {
                self.value_type()?;
            } else {
                self.handle()?;
            }
        }
        Ok(())
    }

    /// Read the generated members a body names, in strictly ascending identity: each one's identity, owner, kind and
    /// spelling. A body that names none writes no row.
    fn generated_members(&mut self) -> Checked<()> {
        let count = self.count()?;
        if count == 0 {
            return Err(Malformed);
        }
        let mut previous = "";
        for _ in 0..count {
            previous = self.ascending(previous)?;
            self.handle()?;
            self.tag(&["field", "method", "property", "variant"])?;
            self.handle()?;
        }
        Ok(())
    }

    /// Read each error type's `message()` display, in strictly ascending type name: its optional method identity and
    /// trait dispatch, whether the receiver is the trait's own, and the adopters that display themselves. A body that
    /// displays none writes no row.
    fn error_displays(&mut self) -> Checked<()> {
        let count = self.count()?;
        if count == 0 {
            return Err(Malformed);
        }
        let mut previous = "";
        for _ in 0..count {
            previous = self.ascending(previous)?;
            if self.present()? {
                self.handle()?;
            }
            if self.present()? {
                self.method_dispatch()?;
            }
            self.flag()?;
            let mut adopter = "";
            for _ in 0..self.count()? {
                adopter = self.ascending(adopter)?;
            }
        }
        Ok(())
    }
}

impl<'a> Reader<'a> {
    /// Read one nonempty token that sorts strictly after `previous`, and return it.
    fn ascending(&mut self, previous: &str) -> Checked<&'a str> {
        let token = self.take()?;
        if token <= previous {
            return Err(Malformed);
        }
        Ok(token)
    }
}
