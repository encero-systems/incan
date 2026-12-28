//! One positioned Plan reuse model shared by the standalone exchange and the embedded attachment.

use super::{PlanModuleReference, PlanModuleReuse, PlanModuleReuseMember};
use crate::nominal::NominalKind;
use crate::positions::WirePositions;
use crate::records::layout::{read_source_span, wire_source_span};
use crate::records::plan_function::hex;
use crate::records::wire_layout_records::{read_enum_declaration, wire_enum_declaration};
use crate::records::wire_layout_type_records::{read_plan_type, wire_plan_type};
use crate::records::wire_nominal_identities::{read_nominal_kind, wire_nominal_kind};
use crate::wire::{Shape, ShapeBody, Wire, field, list, number, read_list, required, text, wire_fields};
use crate::{ExternalFunction, PlanType};

/// The standalone root and the shape used inside positioned module pages.
pub(crate) static REUSE: Shape = Shape {
    selector: b"plmrus\0",
    path: "incan.plan-module-reuse/1",
    body: ShapeBody::Record(&[
        field(b"ctx___", "context", "binary"),
        field(b"member", "members", "list<record@706c6d6d656d>"),
        field(b"extern", "externals", "list<record@706c6d657874>"),
        field(b"reqs__", "requests", "list<binary>"),
        field(b"carr__", "carriers", "list<record@22785bf6a0a6>"),
    ]),
};

/// One native function and the exact coordinates and nominal positions it contributed.
pub(crate) static MEMBER: Shape = Shape {
    selector: b"plmmem\0",
    path: "incan.plan-module-reuse/1/member",
    body: ShapeBody::Record(&[
        field(b"func__", "function", "string"),
        field(b"line__", "line", "i64"),
        field(b"helper", "helpers", "list<string>"),
        field(b"refs__", "references", "list<record@706c6d726566>"),
    ]),
};

/// One retained position under a closed nominal-table discriminator.
pub(crate) static REFERENCE: Shape = Shape {
    selector: b"plmref\0",
    path: "incan.plan-module-reuse/1/reference",
    body: ShapeBody::Record(&[
        field(b"kind__", "kind", "enum@abff2f478c2c"),
        field(b"index_", "index", "i64"),
        field(b"name__", "name", "string"),
    ]),
};

/// An external's positioned native signature, using the same checked native types as its Plan.
pub(crate) static EXTERNAL: Shape = Shape {
    selector: b"plmext\0",
    path: "incan.plan-module-reuse/1/external",
    body: ShapeBody::Record(&[
        field(b"path__", "path", "string"),
        field(b"types_", "type_arguments", "list<enum@bf18bf9e46ed>"),
        field(b"params", "parameters", "list<enum@bf18bf9e46ed>"),
        field(b"result", "return_type", "enum@bf18bf9e46ed"),
        field(b"span__", "span", "record@e9253e623e14"),
    ]),
};

/// Project the complete attachment without touching any of its independently stored function products.
pub(super) fn project(value: &PlanModuleReuse) -> Result<Wire, String> {
    let context = value
        .context
        .strip_prefix("sha256:")
        .ok_or("invalid Plan module context digest")?;
    let digest = context
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).map_err(|why| why.to_string())?;
            u8::from_str_radix(pair, 16).map_err(|why| why.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Wire::Record(vec![
        required(b"ctx___", Wire::Binary(digest)),
        required(b"member", list(&value.members, member)?),
        required(b"extern", list(&value.externals, external)?),
        required(
            b"reqs__",
            list(&value.requests, |request| Ok(Wire::Binary(request.clone())))?,
        ),
        required(b"carr__", list(&value.carriers, wire_enum_declaration)?),
    ]))
}

/// Restore the same positioned attachment from either admitted envelope.
pub(super) fn restore(value: &Wire) -> Result<PlanModuleReuse, String> {
    let fields = wire_fields(value, 5)?;
    let positions = WirePositions::preserve();
    let Wire::Binary(digest) = &fields[1].value else {
        return Err("invalid Plan module context digest".into());
    };
    if digest.len() != 32 {
        return Err("invalid Plan module context digest".into());
    }
    let reuse = PlanModuleReuse {
        context: format!("sha256:{}", hex(digest)),
        members: read_list(&fields[3].value, |value| read_member(value, &positions))?,
        externals: read_list(&fields[2].value, |value| read_external(value, &positions))?,
        requests: read_list(&fields[4].value, |request| match request {
            Wire::Binary(bytes) => Ok(bytes.clone()),
            _ => Err("invalid checked Plan module request".into()),
        })?,
        carriers: read_list(&fields[0].value, |value| read_enum_declaration(value, &positions))?,
    };
    reuse.validate()?;
    Ok(reuse)
}

/// Encode a native member and its positioned requirements in execution order.
fn member(value: &PlanModuleReuseMember) -> Result<Wire, String> {
    Ok(Wire::Record(vec![
        required(b"func__", Wire::Text(value.function.clone())),
        required(b"line__", Wire::integer(value.line)),
        required(b"helper", list(&value.helpers, |name| Ok(Wire::Text(name.clone())))?),
        required(b"refs__", list(&value.references, reference)?),
    ]))
}

/// Recover a member and its associated helpers, preserving authored order.
fn read_member(value: &Wire, positions: &WirePositions) -> Result<PlanModuleReuseMember, String> {
    let fields = wire_fields(value, 4)?;
    Ok(PlanModuleReuseMember {
        function: text(&fields[0].value)?,
        line: number(&fields[2].value)?,
        helpers: read_list(&fields[1].value, text)?,
        references: read_list(&fields[3].value, |value| read_reference(value, positions))?,
    })
}

/// Write a nominal position under the registered Plan table alternative.
fn reference(value: &PlanModuleReference) -> Result<Wire, String> {
    let kind = match value.kind.as_str() {
        "model" => NominalKind::Model,
        "enum" => NominalKind::Enum,
        "static" => NominalKind::Static,
        _ => return Err("invalid Plan module nominal position".into()),
    };
    Ok(Wire::Record(vec![
        required(b"kind__", wire_nominal_kind(&kind)?),
        required(b"index_", Wire::integer(value.index)),
        required(b"name__", Wire::Text(value.name.clone())),
    ]))
}

/// Recover the exact positioned nominal reference selected by the member.
fn read_reference(value: &Wire, positions: &WirePositions) -> Result<PlanModuleReference, String> {
    let fields = wire_fields(value, 3)?;
    Ok(PlanModuleReference {
        kind: read_nominal_kind(&fields[1].value, positions)?.value().to_owned(),
        index: number(&fields[0].value)?,
        name: text(&fields[2].value)?,
    })
}

/// Use the declared Plan type codec for each part of the exact native signature.
fn external(value: &ExternalFunction) -> Result<Wire, String> {
    Ok(Wire::Record(vec![
        required(b"path__", Wire::Text(value.path.clone())),
        required(b"types_", list(&value.type_arguments, wire_plan_type)?),
        required(b"params", list(&value.parameters, wire_plan_type)?),
        required(b"result", wire_plan_type(&value.return_type)?),
        required(b"span__", wire_source_span(&value.span)?),
    ]))
}

/// Rejoin each part and keep the original position, including the shared source file handle.
fn read_external(value: &Wire, positions: &WirePositions) -> Result<ExternalFunction, String> {
    let fields = wire_fields(value, 5)?;
    let types =
        |value: &Wire| -> Result<Vec<PlanType>, String> { read_list(value, |ty| read_plan_type(ty, positions)) };
    Ok(ExternalFunction {
        loan_contract: Default::default(),
        path: text(&fields[1].value)?,
        type_arguments: types(&fields[4].value)?,
        parameters: types(&fields[0].value)?,
        return_type: read_plan_type(&fields[2].value, positions)?,
        span: read_source_span(&fields[3].value, positions)?,
    })
}
