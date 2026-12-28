//! The contract model emit command.

use super::live_documents::file_path;
use super::{
    ContractModelCommandFormat, EMIT_CONTRACT_MODEL_COMMAND, EmitContractModelCommandArgs, Path, PathBuf, Url,
    engine_overlay, json,
};

/// Parse model-emit command arguments from either one object argument or positional `[uriOrPath, model, format?]`.
pub(super) fn parse_emit_contract_model_command_args(
    mut args: Vec<serde_json::Value>,
) -> std::result::Result<EmitContractModelCommandArgs, String> {
    if args.len() == 1 && args[0].is_object() {
        return serde_json::from_value(args.remove(0))
            .map_err(|error| format!("invalid {EMIT_CONTRACT_MODEL_COMMAND} arguments: {error}"));
    }
    if args.len() < 2 {
        return Err(format!(
            "{EMIT_CONTRACT_MODEL_COMMAND} expects either an object argument or positional [uriOrPath, model, format?]"
        ));
    }
    let uri = args[0]
        .as_str()
        .ok_or_else(|| "first positional argument must be a URI or path string".to_string())?
        .to_string();
    let model = args[1]
        .as_str()
        .ok_or_else(|| "second positional argument must be a model name or stable model id".to_string())?
        .to_string();
    let format = args.get(2).and_then(|value| value.as_str()).map(str::to_string);
    Ok(EmitContractModelCommandArgs {
        uri: Some(uri),
        path: None,
        model,
        format,
    })
}

/// Convert a file URI or raw client path into a local filesystem path. An address of another scheme names no file, and
/// a scheme of one letter is a Windows drive, so such a text is a path.
pub(super) fn path_from_lsp_uri_or_path(value: &str) -> std::result::Result<PathBuf, String> {
    match Url::parse(value) {
        Ok(uri) if uri.scheme().len() > 1 => {
            file_path(&uri).ok_or_else(|| format!("URI `{value}` does not name a local file"))
        }
        _ => Ok(PathBuf::from(value)),
    }
}

/// The command's response for one model the installed compiler selected through the overlay: `source` for `incan`,
/// the parsed `bundle` for `json`.
pub(super) fn emit_contract_model_command_payload(
    path: &Path,
    model: &str,
    format: ContractModelCommandFormat,
    overlay: &engine_overlay::OverlaySession,
) -> std::result::Result<serde_json::Value, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("failed to determine current directory: {error}"))?
            .join(path)
    };
    let answer = overlay.model(&absolute, model, format.as_str())?;
    model_payload(&answer, format)
}

/// The command's response from an `incan.overlay-model/1` answer.
pub(super) fn model_payload(
    answer: &serde_json::Value,
    format: ContractModelCommandFormat,
) -> std::result::Result<serde_json::Value, String> {
    let rendered = answer["rendered"].as_str().ok_or("the model answer has no rendering")?;
    let mut payload = json!({
        "format": format.as_str(),
        "model": answer["model"],
        "stableModelId": answer["stable_model_id"],
    });
    match format {
        ContractModelCommandFormat::Incan => payload["source"] = json!(rendered),
        ContractModelCommandFormat::Json => {
            payload["bundle"] = serde_json::from_str(rendered)
                .map_err(|error| format!("the model answer's bundle is malformed: {error}"))?;
        }
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::{
        ContractModelCommandFormat, EMIT_CONTRACT_MODEL_COMMAND, json, model_payload,
        parse_emit_contract_model_command_args, path_from_lsp_uri_or_path,
    };

    /// An object argument that is not a model-emit request is refused with the command it was meant for.
    #[test]
    fn a_malformed_object_argument_names_the_command() -> std::result::Result<(), String> {
        let refusal = parse_emit_contract_model_command_args(vec![json!({ "format": 3 })])
            .err()
            .ok_or("a malformed object argument was accepted")?;
        if !refusal.starts_with(&format!("invalid {EMIT_CONTRACT_MODEL_COMMAND} arguments: ")) {
            return Err(format!("the refusal does not name the command: {refusal}"));
        }
        Ok(())
    }

    /// A client may give the project as a file's address or as a path. A Windows path is not taken for an address whose
    /// scheme is the drive's letter.
    #[test]
    fn a_project_is_an_address_or_a_path() {
        #[cfg(windows)]
        let given = [
            ("file:///c%3A/my%20work", r"c:\my work"),
            (r"C:\my work", r"C:\my work"),
            ("C:/my work", "C:/my work"),
            (r"\\server\share\my work", r"\\server\share\my work"),
        ];
        #[cfg(not(windows))]
        let given = [("file:///my%20work", "/my work"), ("/my work", "/my work")];
        for (value, path) in given {
            assert_eq!(path_from_lsp_uri_or_path(value), Ok(path.into()));
        }
    }

    /// An overlay model answer becomes the command's response: model source for `incan`, the parsed bundle for `json`.
    #[test]
    fn a_model_answer_becomes_the_command_response() -> std::result::Result<(), String> {
        let answer = json!({"model": "Order", "stable_model_id": null, "rendered": "pub model Order:\n"});
        let source = model_payload(&answer, ContractModelCommandFormat::Incan)?;
        assert_eq!(
            source,
            json!({"format": "incan", "model": "Order", "stableModelId": null, "source": "pub model Order:\n"})
        );
        let bundle =
            json!({"model": "Order", "stable_model_id": "x.Order", "rendered": "{\"logical_type_name\": \"Order\"}\n"});
        let parsed = model_payload(&bundle, ContractModelCommandFormat::Json)?;
        assert_eq!(parsed["bundle"]["logical_type_name"], "Order");
        assert_eq!(parsed["stableModelId"], "x.Order");
        Ok(())
    }
}
