use tree_sitter::{Node, Parser, Tree};

use crate::types::{ExportedSymbol, LanguageKind, SymbolKind};

/// Parse `source` using the Tree-Sitter grammar for `lang`.
pub(crate) fn parse_tree(lang: LanguageKind, source: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.tree_sitter_language()).ok()?;
    parser.parse(source, None)
}

/// Extract exported symbols from `source` based on the language inferred from `path`.
pub fn extract_exports(path: &str, source: &str) -> Vec<ExportedSymbol> {
    let Some(lang) = LanguageKind::from_path(path) else {
        return Vec::new();
    };
    let Some(tree) = parse_tree(lang, source) else {
        return Vec::new();
    };
    let root = tree.root_node();
    let src = source.as_bytes();
    let mut out = Vec::new();

    match lang {
        LanguageKind::Rust => extract_rust(root, src, &mut out),
        LanguageKind::TypeScript | LanguageKind::Tsx | LanguageKind::JavaScript => {
            extract_ts_js(root, src, &mut out);
        }
        LanguageKind::Python => extract_python(root, src, &mut out),
        LanguageKind::Go => extract_go(root, src, &mut out),
    }

    out
}

fn node_text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn line_of(node: Node<'_>) -> usize {
    node.start_position().row + 1
}

/// Collapse runs of ASCII/Unicode whitespace into single spaces and trim trailing delimiters.
pub(crate) fn normalize_signature(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches([';', ':', ','])
        .trim()
        .to_string()
}

fn slice_before_node(outer: Node<'_>, cut: Option<Node<'_>>, src: &[u8]) -> String {
    let start = outer.start_byte();
    let end = cut.map(|n| n.start_byte()).unwrap_or(outer.end_byte());
    let slice = src.get(start..end).unwrap_or(&[]);
    let text = std::str::from_utf8(slice).unwrap_or("");
    normalize_signature(text)
}

fn push_symbol(
    out: &mut Vec<ExportedSymbol>,
    name: &str,
    kind: SymbolKind,
    signature: String,
    line: usize,
) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    out.push(ExportedSymbol {
        name: name.to_string(),
        kind,
        signature,
        line,
    });
}

// ---------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------

fn is_rust_strictly_pub(node: Node<'_>, src: &[u8]) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            let text = node_text(child, src).trim();
            return text == "pub";
        }
    }
    false
}

fn extract_rust(root: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        extract_rust_item(child, src, false, out);
    }
}

fn extract_rust_item(node: Node<'_>, src: &[u8], in_impl: bool, out: &mut Vec<ExportedSymbol>) {
    match node.kind() {
        "function_item" | "function_signature_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let sig = slice_before_node(node, body, src);
            let kind = if in_impl {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            };
            push_symbol(out, node_text(name_node, src), kind, sig, line_of(node));
        }
        "struct_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let sig = slice_before_node(node, body, src);
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Struct,
                sig,
                line_of(node),
            );
        }
        "trait_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let sig = slice_before_node(node, body, src);
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Trait,
                sig,
                line_of(node),
            );
        }
        "enum_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let sig = slice_before_node(node, body, src);
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Enum,
                sig,
                line_of(node),
            );
        }
        "type_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let sig = normalize_signature(node_text(node, src));
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::TypeAlias,
                sig,
                line_of(node),
            );
        }
        "const_item" => {
            if !is_rust_strictly_pub(node, src) {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let value = node.child_by_field_name("value");
            let sig = if let Some(val) = value {
                let raw = slice_before_node(node, Some(val), src);
                raw.trim_end_matches('=').trim().to_string()
            } else {
                normalize_signature(node_text(node, src))
            };
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Const,
                sig,
                line_of(node),
            );
        }
        "impl_item" => {
            if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for child in body.children(&mut cursor) {
                    if matches!(child.kind(), "function_item" | "const_item") {
                        extract_rust_item(child, src, true, out);
                    }
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// TypeScript / TSX / JavaScript / JSX
// ---------------------------------------------------------------------------

fn extract_ts_js(root: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "export_statement" {
            extract_ts_js_export(child, src, out);
        }
    }
}

fn is_ts_js_private_member(node: Node<'_>, src: &[u8]) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "accessibility_modifier" {
            let text = node_text(child, src).trim();
            if text == "private" || text == "protected" {
                return true;
            }
        }
        if child.kind() == "private_property_identifier" {
            return true;
        }
    }
    false
}

fn extract_ts_js_export(export_node: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let is_default = {
        let mut cursor = export_node.walk();
        let found = export_node
            .children(&mut cursor)
            .any(|c| c.kind() == "default");
        found
    };

    let Some(decl) = export_node.child_by_field_name("declaration") else {
        return;
    };

    match decl.kind() {
        "function_declaration" | "generator_function_declaration" => {
            let name = decl
                .child_by_field_name("name")
                .map(|n| node_text(n, src))
                .unwrap_or(if is_default { "default" } else { "" });
            let body = decl.child_by_field_name("body");
            let sig = slice_before_node(export_node, body, src);
            push_symbol(out, name, SymbolKind::Function, sig, line_of(decl));
        }
        "class_declaration" | "abstract_class_declaration" => {
            let name = decl
                .child_by_field_name("name")
                .map(|n| node_text(n, src))
                .unwrap_or(if is_default { "default" } else { "" });
            let body = decl.child_by_field_name("body");
            let sig = slice_before_node(export_node, body, src);
            push_symbol(out, name, SymbolKind::Class, sig, line_of(decl));
            if let Some(class_body) = body {
                extract_ts_js_class_methods(class_body, src, out);
            }
        }
        "interface_declaration" => {
            let Some(name_node) = decl.child_by_field_name("name") else {
                return;
            };
            let body = decl.child_by_field_name("body");
            let sig = slice_before_node(export_node, body, src);
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Interface,
                sig,
                line_of(decl),
            );
        }
        "type_alias_declaration" => {
            let Some(name_node) = decl.child_by_field_name("name") else {
                return;
            };
            let sig = normalize_signature(node_text(export_node, src));
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::TypeAlias,
                sig,
                line_of(decl),
            );
        }
        "enum_declaration" => {
            let Some(name_node) = decl.child_by_field_name("name") else {
                return;
            };
            let body = decl.child_by_field_name("body");
            let sig = slice_before_node(export_node, body, src);
            push_symbol(
                out,
                node_text(name_node, src),
                SymbolKind::Enum,
                sig,
                line_of(decl),
            );
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut cursor = decl.walk();
            for child in decl.children(&mut cursor) {
                if child.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let value = child.child_by_field_name("value");
                if let Some(val) = value {
                    if matches!(
                        val.kind(),
                        "arrow_function" | "function_expression" | "function"
                    ) {
                        let body = val.child_by_field_name("body");
                        let sig = slice_before_node(export_node, body, src);
                        push_symbol(
                            out,
                            node_text(name_node, src),
                            SymbolKind::Function,
                            sig,
                            line_of(child),
                        );
                        continue;
                    }
                    let sig = slice_before_node(export_node, Some(val), src)
                        .trim_end_matches('=')
                        .trim()
                        .to_string();
                    push_symbol(
                        out,
                        node_text(name_node, src),
                        SymbolKind::Const,
                        sig,
                        line_of(child),
                    );
                } else {
                    let sig = normalize_signature(node_text(export_node, src));
                    push_symbol(
                        out,
                        node_text(name_node, src),
                        SymbolKind::Const,
                        sig,
                        line_of(child),
                    );
                }
            }
        }
        _ => {}
    }
}

fn extract_ts_js_class_methods(class_body: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let mut cursor = class_body.walk();
    for member in class_body.children(&mut cursor) {
        if member.kind() != "method_definition" && member.kind() != "abstract_method_signature" {
            continue;
        }
        if is_ts_js_private_member(member, src) {
            continue;
        }
        let Some(name_node) = member.child_by_field_name("name") else {
            continue;
        };
        let name = node_text(name_node, src);
        if name.starts_with('#') || name == "constructor" {
            continue;
        }
        let body = member.child_by_field_name("body");
        let sig = slice_before_node(member, body, src);
        push_symbol(out, name, SymbolKind::Method, sig, line_of(member));
    }
}

// ---------------------------------------------------------------------------
// Python
// ---------------------------------------------------------------------------

fn extract_python(root: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        let target = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition")
        } else {
            Some(child)
        };
        let Some(node) = target else {
            continue;
        };
        match node.kind() {
            "function_definition" => {
                let Some(name_node) = node.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name_node, src);
                if name.starts_with('_') {
                    continue;
                }
                let body = node.child_by_field_name("body");
                let sig = slice_before_node(node, body, src);
                push_symbol(out, name, SymbolKind::Function, sig, line_of(node));
            }
            "class_definition" => {
                let Some(name_node) = node.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name_node, src);
                if name.starts_with('_') {
                    continue;
                }
                let body = node.child_by_field_name("body");
                let sig = slice_before_node(node, body, src);
                push_symbol(out, name, SymbolKind::Class, sig, line_of(node));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Go
// ---------------------------------------------------------------------------

fn is_go_exported(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

fn extract_go(root: Node<'_>, src: &[u8], out: &mut Vec<ExportedSymbol>) {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "function_declaration" => {
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name_node, src);
                if !is_go_exported(name) {
                    continue;
                }
                let body = child.child_by_field_name("body");
                let sig = slice_before_node(child, body, src);
                push_symbol(out, name, SymbolKind::Function, sig, line_of(child));
            }
            "method_declaration" => {
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let name = node_text(name_node, src);
                if !is_go_exported(name) {
                    continue;
                }
                let body = child.child_by_field_name("body");
                let sig = slice_before_node(child, body, src);
                push_symbol(out, name, SymbolKind::Method, sig, line_of(child));
            }
            "type_declaration" => {
                let mut inner = child.walk();
                for spec in child.children(&mut inner) {
                    if spec.kind() != "type_spec" && spec.kind() != "type_alias" {
                        continue;
                    }
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let name = node_text(name_node, src);
                    if !is_go_exported(name) {
                        continue;
                    }
                    let type_node = spec.child_by_field_name("type");
                    let (kind, sig) = match type_node.map(|n| n.kind()) {
                        Some("struct_type") => (
                            SymbolKind::Struct,
                            normalize_signature(&format!("type {name} struct")),
                        ),
                        Some("interface_type") => (
                            SymbolKind::Interface,
                            normalize_signature(&format!("type {name} interface")),
                        ),
                        _ => (
                            SymbolKind::TypeAlias,
                            normalize_signature(&format!("type {}", node_text(spec, src))),
                        ),
                    };
                    push_symbol(out, name, kind, sig, line_of(spec));
                }
            }
            "const_declaration" | "var_declaration" => {
                let kw = if child.kind() == "const_declaration" {
                    "const"
                } else {
                    "var"
                };
                let mut inner = child.walk();
                for spec in child.children(&mut inner) {
                    if spec.kind() != "const_spec" && spec.kind() != "var_spec" {
                        continue;
                    }
                    let mut spec_cursor = spec.walk();
                    for name_node in spec.children_by_field_name("name", &mut spec_cursor) {
                        let name = node_text(name_node, src);
                        if !is_go_exported(name) {
                            continue;
                        }
                        let ty = spec
                            .child_by_field_name("type")
                            .map(|t| format!(" {}", node_text(t, src)))
                            .unwrap_or_default();
                        let sig = normalize_signature(&format!("{kw} {name}{ty}"));
                        push_symbol(out, name, SymbolKind::Const, sig, line_of(spec));
                    }
                }
            }
            _ => {}
        }
    }
}
