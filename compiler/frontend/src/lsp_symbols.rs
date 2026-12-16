use crate::ast as A;
use crate::lsp_nav::{decl_name_span, next_ident_ref, offset_to_position_indexed};
use diagnostics::{escape_json_into, LineIndex, Span};
use std::fmt::Write as _;

pub struct DocumentSymbol {
    pub name: String,
    pub kind: u32,
    pub detail: Option<String>,
    pub range: Span,
    pub selection: Span,
    pub children: Vec<DocumentSymbol>,
}

fn range_json_into(out: &mut String, index: &LineIndex, src: &str, span: Span) {
    let (sl, sc) = offset_to_position_indexed(index, src, span.start as usize);
    let (el, ec) = offset_to_position_indexed(index, src, span.end as usize);
    let _ = write!(
        out,
        "{{\"start\":{{\"line\":{sl},\"character\":{sc}}},\"end\":{{\"line\":{el},\"character\":{ec}}}}}"
    );
}

fn head_into(
    out: &mut String,
    index: &LineIndex,
    src: &str,
    name: &str,
    kind: u32,
    detail: Option<&str>,
    range: Span,
    selection: Span,
) {
    out.push_str("{\"name\":\"");
    escape_json_into(out, name);
    let _ = write!(out, "\",\"kind\":{kind}");
    match detail {
        Some(detail) => {
            out.push_str(",\"detail\":\"");
            escape_json_into(out, detail);
            out.push('"');
        }
        None => out.push_str(",\"detail\":null"),
    }
    out.push_str(",\"range\":");
    range_json_into(out, index, src, range);
    out.push_str(",\"selectionRange\":");
    range_json_into(out, index, src, selection);
    out.push_str(",\"children\":[");
}

fn leaf_into(
    out: &mut String,
    index: &LineIndex,
    src: &str,
    name: &str,
    kind: u32,
    range: Span,
    selection: Span,
) {
    head_into(out, index, src, name, kind, None, range, selection);
    out.push_str("]}");
}

fn member_children_into(
    out: &mut String,
    index: &LineIndex,
    src: &str,
    members: &[A::Spanned<A::ClassMember>],
    include_fields: bool,
) {
    let mut first = true;
    for member in members {
        let (name, kind) = match &member.node {
            A::ClassMember::Method(func) => (&*func.name, 6),
            A::ClassMember::Field(field) if include_fields => (&*field.name, 8),
            _ => continue,
        };
        if !first {
            out.push(',');
        }
        first = false;
        let selection =
            decl_name_span(src, member.span.start as usize, name).unwrap_or(member.span);
        leaf_into(out, index, src, name, kind, member.span, selection);
    }
}

fn next_field_span(src: &str, cursor: &mut usize, name: &str, end: usize) -> Option<Span> {
    while *cursor < end {
        match next_ident_ref(src, *cursor) {
            Some((word, span)) if (span.end as usize) <= end => {
                *cursor = span.end as usize;
                if word == name {
                    return Some(span);
                }
            }
            _ => break,
        }
    }
    None
}

fn selection_of(src: &str, decl: &A::Spanned<A::Decl>, name: &str) -> Span {
    decl_name_span(src, decl.span.start as usize, name).unwrap_or(decl.span)
}

pub fn symbols_json(module: &A::Module, src: &str) -> String {
    let index = LineIndex::new(src);
    let mut out = String::from("[");
    let mut first = true;
    for decl in module.decls.iter() {
        match &decl.node {
            A::Decl::Fn(func) => {
                if !first {
                    out.push(',');
                }
                first = false;
                let detail = if func.is_test {
                    Some("test")
                } else if func.is_bench {
                    Some("bench")
                } else {
                    None
                };
                head_into(
                    &mut out,
                    &index,
                    src,
                    &func.name,
                    12,
                    detail,
                    decl.span,
                    selection_of(src, decl, &func.name),
                );
                out.push_str("]}");
            }
            A::Decl::Class { name, members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 5, None, decl.span, selection_of(src, decl, name));
                member_children_into(&mut out, &index, src, members, true);
                out.push_str("]}");
            }
            A::Decl::Struct { name, members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 23, None, decl.span, selection_of(src, decl, name));
                member_children_into(&mut out, &index, src, members, true);
                out.push_str("]}");
            }
            A::Decl::Record { name, fields, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 23, None, decl.span, selection_of(src, decl, name));
                let mut cursor = (decl.span.start as usize).min(src.len());
                let mut child_first = true;
                for field in fields {
                    if let Some(span) =
                        next_field_span(src, &mut cursor, &field.name, decl.span.end as usize)
                    {
                        if !child_first {
                            out.push(',');
                        }
                        child_first = false;
                        leaf_into(&mut out, &index, src, &field.name, 8, span, span);
                    }
                }
                out.push_str("]}");
            }
            A::Decl::Trait { name, members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 11, None, decl.span, selection_of(src, decl, name));
                member_children_into(&mut out, &index, src, members, false);
                out.push_str("]}");
            }
            A::Decl::Interface { name, members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 11, None, decl.span, selection_of(src, decl, name));
                member_children_into(&mut out, &index, src, members, false);
                out.push_str("]}");
            }
            A::Decl::Extension { members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, "extension", 11, None, decl.span, decl.span);
                member_children_into(&mut out, &index, src, members, false);
                out.push_str("]}");
            }
            A::Decl::Enum { name, members, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                head_into(&mut out, &index, src, name, 10, None, decl.span, selection_of(src, decl, name));
                let mut cursor = (decl.span.start as usize).min(src.len());
                let mut child_first = true;
                for member in members {
                    if let Some(span) =
                        next_field_span(src, &mut cursor, &member.name, decl.span.end as usize)
                    {
                        if !child_first {
                            out.push(',');
                        }
                        child_first = false;
                        leaf_into(&mut out, &index, src, &member.name, 22, span, span);
                    }
                }
                out.push_str("]}");
            }
            A::Decl::Const { name, .. } => {
                if !first {
                    out.push(',');
                }
                first = false;
                leaf_into(&mut out, &index, src, name, 14, decl.span, selection_of(src, decl, name));
            }
            A::Decl::Import(..)
            | A::Decl::ExportFrom(..)
            | A::Decl::ExportList(..)
            | A::Decl::ExportDefault(..)
            | A::Decl::Stmt { .. } => {}
        }
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbols(src: &str) -> serde_json::Value {
        let module = crate::parser::Parser::parse_module(src).unwrap();
        serde_json::from_str(&symbols_json(&module, src)).unwrap()
    }

    fn names(list: &[serde_json::Value]) -> Vec<&str> {
        list.iter().map(|s| s["name"].as_str().unwrap()).collect()
    }

    #[test]
    fn streams_all_decl_kinds_with_children() {
        let src = "fn plain(): Int { return 0; }\ntest fn checked(): Void {}\nbench \"timed\" {}\nclass Widget {\n    let size: Int;\n    fn grow(): Void {}\n}\nstruct Point {\n    let x: Float;\n    fn norm(): Float { return this.x; }\n}\nrecord Pair(a: Int, b: Int)\ntrait Shape {\n    fn area(): Int {}\n}\ninterface Drawable {\n    fn draw(): Int;\n}\nenum Color {\n    Red,\n    Blue,\n}\nconst LIMIT: Int = 3;\n";
        let out = symbols(src);
        let list = out.as_array().unwrap();
        assert_eq!(
            names(list),
            ["plain", "checked", "__rnx_bench_timed", "Widget", "Point", "Pair", "Shape", "Drawable", "Color", "LIMIT"]
        );
        assert_eq!(list[1]["detail"], "test");
        assert_eq!(list[2]["detail"], "bench");
        assert_eq!(list[0]["detail"], serde_json::Value::Null);
        assert_eq!(names(list[3]["children"].as_array().unwrap()), ["size", "grow"]);
        assert_eq!(list[3]["children"][0]["kind"], 8);
        assert_eq!(list[3]["children"][1]["kind"], 6);
        assert_eq!(names(list[4]["children"].as_array().unwrap()), ["x", "norm"]);
        assert_eq!(names(list[5]["children"].as_array().unwrap()), ["a", "b"]);
        assert_eq!(list[5]["children"][0]["kind"], 8);
        assert_eq!(names(list[6]["children"].as_array().unwrap()), ["area"]);
        assert_eq!(names(list[7]["children"].as_array().unwrap()), ["draw"]);
        assert_eq!(names(list[8]["children"].as_array().unwrap()), ["Red", "Blue"]);
        assert_eq!(list[9]["kind"], 14);
        assert_eq!(list[9]["children"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn empty_module_is_an_empty_array() {
        assert_eq!(symbols(""), serde_json::json!([]));
    }
}
