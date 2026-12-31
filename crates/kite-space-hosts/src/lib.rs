//! Host-optimal delivery matrix, hooks, and transactional setup/rollback for KiteSpace.

pub mod export;
pub mod hooks;
pub mod matrix;
pub mod setup;

#[cfg(test)]
mod tests;

pub use export::{export_plugin, PluginExportReport};
pub use hooks::{
    handle_claude_worktree_create, handle_claude_worktree_remove, handle_post_tool_use,
    handle_subagent_start, WorktreeRemoveOutcome,
};
pub use matrix::{
    detect_host_matrix, format_matrix_table, DeliveryTier, HostKind, HostMatrixEntry,
    HostMatrixReport, SetupMode,
};
pub use setup::{
    run_rollback, run_setup, BackupFileEntry, BackupManifest, FileChange, RollbackReport,
    SetupActionKind, SetupReport, SetupRequest,
};
