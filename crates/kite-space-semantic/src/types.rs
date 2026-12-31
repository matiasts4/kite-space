use serde::{Deserialize, Serialize};

/// Supported programming languages for Tree-Sitter semantic analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LanguageKind {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
}

impl LanguageKind {
    /// Detect the language from a file path extension.
    pub fn from_path(path: &str) -> Option<Self> {
        let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let (_, ext) = file_name.rsplit_once('.')?;
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    pub(crate) fn tree_sitter_language(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
}

/// Kind of exported symbol extracted from source code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Trait,
    Enum,
    Class,
    Interface,
    TypeAlias,
    Const,
}

/// An exported symbol and its normalized public signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub signature: String,
    pub line: usize,
}

/// Type of change between a base and head snapshot of an exported symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeltaKind {
    Added,
    Removed,
    SignatureChanged,
}

/// A semantic change to an exported symbol in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicDelta {
    pub file: String,
    pub symbol: String,
    pub kind: SymbolKind,
    pub change: DeltaKind,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl PublicDelta {
    /// Format the delta as a compact single-line string suitable for persistence or LLM context.
    pub fn to_compact_string(&self) -> String {
        let prefix = match self.change {
            DeltaKind::Added => "added",
            DeltaKind::Removed => "removed",
            DeltaKind::SignatureChanged => "changed",
        };
        let sig = match self.change {
            DeltaKind::Added | DeltaKind::SignatureChanged => {
                self.after.as_deref().unwrap_or(&self.symbol)
            }
            DeltaKind::Removed => self.before.as_deref().unwrap_or(&self.symbol),
        };
        format!("{prefix}: {} :: {sig}", self.file)
    }
}

/// A reference to a symbol found in an AST identifier, property, or type-identifier node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolRef {
    pub file: String,
    pub symbol: String,
    pub line: usize,
}

/// A cross-file semantic conflict where a peer broke a symbol that the local file references.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolConflict {
    pub peer_tx_id: String,
    pub peer_file: String,
    pub self_file: String,
    pub symbol: String,
    pub reason: String,
    pub line: usize,
}

impl SymbolConflict {
    /// Format the conflict as a compact single-line summary.
    pub fn to_compact_string(&self) -> String {
        format!(
            "conflict: {}:{} references `{}` from {} (tx {}): {}",
            self.self_file, self.line, self.symbol, self.peer_file, self.peer_tx_id, self.reason
        )
    }
}
