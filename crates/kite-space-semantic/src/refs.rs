use std::collections::HashSet;

use tree_sitter::Node;

use crate::extract::parse_tree;
use crate::types::{LanguageKind, SymbolRef};

/// Find AST references to any name in `symbol_names` within `source`.
///
/// Walks Tree-Sitter identifier, property-identifier, field-identifier, and
/// type-identifier nodes while skipping comments and string literals.
pub fn find_symbol_references(path: &str, source: &str, symbol_names: &[&str]) -> Vec<SymbolRef> {
    if symbol_names.is_empty() {
        return Vec::new();
    }
    let Some(lang) = LanguageKind::from_path(path) else {
        return Vec::new();
    };
    let Some(tree) = parse_tree(lang, source) else {
        return Vec::new();
    };

    let targets: HashSet<&str> = symbol_names.iter().copied().collect();
    let src = source.as_bytes();
    let mut out = Vec::new();
    let mut stack: Vec<Node<'_>> = vec![tree.root_node()];

    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if is_ignored_node(kind) {
            continue;
        }
        if is_identifier_node(kind) {
            if let Ok(text) = node.utf8_text(src) {
                if targets.contains(text) {
                    out.push(SymbolRef {
                        file: path.to_string(),
                        symbol: text.to_string(),
                        line: node.start_position().row + 1,
                    });
                }
            }
            continue;
        }
        let child_count = node.child_count();
        for i in (0..child_count).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }

    out
}

fn is_ignored_node(kind: &str) -> bool {
    matches!(
        kind,
        "comment"
            | "line_comment"
            | "block_comment"
            | "doc_comment"
            | "string"
            | "string_literal"
            | "raw_string_literal"
            | "char_literal"
            | "interpreted_string_literal"
            | "rune_literal"
            | "string_fragment"
            | "string_content"
            | "escape_sequence"
            | "regex"
            | "regex_pattern"
    )
}

fn is_identifier_node(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "type_identifier" | "property_identifier" | "field_identifier"
    )
}
