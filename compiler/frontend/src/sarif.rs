use diagnostics::escape_json_into;
use std::fmt::Write as _;

pub struct SarifResult {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub rule: &'static str,
    pub message: String,
}

fn rule_description(rule: &str) -> &'static str {
    match rule {
        "L001" => "unused variable",
        "L002" => "unused parameter",
        "L003" => "unreachable code",
        "L004" => "missing doc comment",
        "L005" => "empty block",
        _ => "lint finding",
    }
}

fn rules_json() -> String {
    let mut out = String::from("[");
    for (i, rule) in ["L001", "L002", "L003", "L004", "L005"].iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"id\":\"{rule}\",\"name\":\"rasmalai-{rule}\",\"shortDescription\":{{\"text\":\"rasmalai/{rule}\"}},\"fullDescription\":{{\"text\":\"{}\"}},\"defaultConfiguration\":{{\"level\":\"warning\"}}}}",
            rule_description(rule)
        ));
    }
    out.push(']');
    out
}

pub fn sarif_report(results: &[SarifResult]) -> String {
    let mut out = String::from("{\"$schema\":\"https://json.schemastore.org/sarif-2.1.0.json\",\"version\":\"2.1.0\",\"runs\":[{\"tool\":{\"driver\":{\"name\":\"rnx lint\",\"informationUri\":\"https://rasmalai.dev\",\"rules\":");
    out.reserve(
        results
            .iter()
            .map(|result| result.file.len() + result.message.len() + result.rule.len() + 160)
            .sum(),
    );
    out.push_str(&rules_json());
    out.push_str("}},\"results\":[");
    for (i, result) in results.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"ruleId\":\"");
        out.push_str(result.rule);
        out.push_str("\",\"level\":\"warning\",\"message\":{\"text\":\"");
        escape_json_into(&mut out, &result.message);
        out.push_str("\"},\"locations\":[{\"physicalLocation\":{\"artifactLocation\":{\"uri\":\"");
        escape_json_into(&mut out, &result.file);
        let _ = write!(
            out,
            "\"}},\"region\":{{\"startLine\":{},\"startColumn\":{}}}}}}}]}}",
            result.line, result.col,
        );
    }
    out.push_str("]}]}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sarif_report_escapes_message_and_file() {
        let results = [SarifResult {
            file: "we\"ird\npath.rnx".to_string(),
            line: 3,
            col: 7,
            rule: "L001",
            message: "unused \"x\"\n\\done\t".to_string(),
        }];
        let report = sarif_report(&results);
        let expected_result = "{\"ruleId\":\"L001\",\"level\":\"warning\",\"message\":{\"text\":\"unused \\\"x\\\"\\n\\\\done\\t\"},\"locations\":[{\"physicalLocation\":{\"artifactLocation\":{\"uri\":\"we\\\"ird\\npath.rnx\"},\"region\":{\"startLine\":3,\"startColumn\":7}}}]}";
        assert!(
            report.contains(expected_result),
            "missing escaped result in {report}"
        );
    }
}
