//! Embedded Tree-Sitter semantic analyzer for KiteSpace.
//!
//! Extracts exported symbols and normalized signatures across Rust, TypeScript/TSX,
//! JavaScript/JSX, Python, and Go, diffs public API snapshots, locates AST-verified
//! symbol references (ignoring comments and strings), and detects cross-file conflicts.

mod diff;
mod extract;
mod refs;
mod types;

pub use diff::{
    analyze_files_deltas, detect_cross_file_conflicts, diff_exports, parse_compact_delta_symbol,
};
pub use extract::extract_exports;
pub use refs::find_symbol_references;
pub use types::{
    DeltaKind, ExportedSymbol, LanguageKind, PublicDelta, SymbolConflict, SymbolKind, SymbolRef,
};

#[cfg(test)]
mod tests;
