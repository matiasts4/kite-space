use crate::*;

#[test]
fn language_kind_from_path_covers_all_supported_extensions() {
    assert_eq!(LanguageKind::from_path("src/lib.rs"), Some(LanguageKind::Rust));
    assert_eq!(
        LanguageKind::from_path("src\\mod.RS"),
        Some(LanguageKind::Rust)
    );
    assert_eq!(
        LanguageKind::from_path("src/index.ts"),
        Some(LanguageKind::TypeScript)
    );
    assert_eq!(
        LanguageKind::from_path("src/app.tsx"),
        Some(LanguageKind::Tsx)
    );
    assert_eq!(
        LanguageKind::from_path("src/util.js"),
        Some(LanguageKind::JavaScript)
    );
    assert_eq!(
        LanguageKind::from_path("src/view.jsx"),
        Some(LanguageKind::JavaScript)
    );
    assert_eq!(
        LanguageKind::from_path("src/mod.mjs"),
        Some(LanguageKind::JavaScript)
    );
    assert_eq!(
        LanguageKind::from_path("src/mod.cjs"),
        Some(LanguageKind::JavaScript)
    );
    assert_eq!(
        LanguageKind::from_path("pkg/auth.py"),
        Some(LanguageKind::Python)
    );
    assert_eq!(
        LanguageKind::from_path("internal/server.go"),
        Some(LanguageKind::Go)
    );
    assert_eq!(LanguageKind::from_path("README.md"), None);
    assert_eq!(LanguageKind::from_path("Makefile"), None);
}

#[test]
fn extract_rust_exports_and_ignore_non_pub() {
    let src = r#"
pub fn verify(
    token: &str,
    strict: bool,
) -> bool {
    !token.is_empty() && strict
}

pub(crate) fn internal_helper() {}
fn private_helper() {}

pub struct AuthConfig {
    pub timeout_ms: u64,
}

pub trait Authenticator {
    fn check(&self) -> bool;
}

pub enum AuthError {
    Expired,
    Invalid,
}

pub type TokenId = String;

pub const MAX_RETRIES: usize = 3;

impl AuthConfig {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }

    fn helper(&self) {}
}
"#;
    let exports = extract_exports("src/auth.rs", src);
    let names: Vec<(&str, SymbolKind)> = exports
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();

    assert_eq!(
        names,
        vec![
            ("verify", SymbolKind::Function),
            ("AuthConfig", SymbolKind::Struct),
            ("Authenticator", SymbolKind::Trait),
            ("AuthError", SymbolKind::Enum),
            ("TokenId", SymbolKind::TypeAlias),
            ("MAX_RETRIES", SymbolKind::Const),
            ("new", SymbolKind::Method),
        ]
    );
    assert_eq!(
        exports[0].signature,
        "pub fn verify( token: &str, strict: bool, ) -> bool"
    );
    assert_eq!(exports[5].signature, "pub const MAX_RETRIES: usize");
    assert_eq!(
        exports[6].signature,
        "pub fn new(timeout_ms: u64) -> Self"
    );
}

#[test]
fn extract_typescript_and_tsx_exports() {
    let ts_src = r#"
export async function fetchUser(id: string): Promise<User> {
    return { id };
}

export const formatName = (first: string, last: string): string => {
    return `${first} ${last}`;
};

export const API_VERSION: number = 2;

export interface User {
    id: string;
}

export type UserId = string;

export class UserService {
    public load(id: string): User {
        return { id };
    }
    private secret(): void {}
    #hidden(): void {}
}

export default function defaultHandler(req: Request): void {}
"#;
    let exports = extract_exports("src/users.ts", ts_src);
    let names: Vec<(&str, SymbolKind)> = exports
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();

    assert_eq!(
        names,
        vec![
            ("fetchUser", SymbolKind::Function),
            ("formatName", SymbolKind::Function),
            ("API_VERSION", SymbolKind::Const),
            ("User", SymbolKind::Interface),
            ("UserId", SymbolKind::TypeAlias),
            ("UserService", SymbolKind::Class),
            ("load", SymbolKind::Method),
            ("defaultHandler", SymbolKind::Function),
        ]
    );
    assert_eq!(
        exports[1].signature,
        "export const formatName = (first: string, last: string): string =>"
    );

    let tsx_src = r#"
export function Badge({ label }: { label: string }) {
    return <span>{label}</span>;
}
"#;
    let tsx_exports = extract_exports("src/Badge.tsx", tsx_src);
    assert_eq!(tsx_exports.len(), 1);
    assert_eq!(tsx_exports[0].name, "Badge");
    assert_eq!(tsx_exports[0].kind, SymbolKind::Function);
}

#[test]
fn extract_javascript_exports() {
    let js_src = r#"
export function add(a, b) {
    return a + b;
}

export const multiply = (a, b) => a * b;

export class Calc {
    reset() {}
    #clear() {}
}

export const PI = 3.14159;
"#;
    for path in ["a.js", "a.jsx", "a.mjs", "a.cjs"] {
        let exports = extract_exports(path, js_src);
        let names: Vec<&str> = exports.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["add", "multiply", "Calc", "reset", "PI"]);
    }
}

#[test]
fn extract_python_exports_ignore_private() {
    let py_src = r#"
def verify(token: str, strict: bool = False) -> bool:
    return bool(token)

def _internal_helper(x: int) -> int:
    return x

@staticmethod
def decorate_me(name: str) -> str:
    return name

class AuthManager:
    def check(self):
        pass

class _PrivateStore:
    pass
"#;
    let exports = extract_exports("pkg/auth.py", py_src);
    let names: Vec<(&str, SymbolKind)> = exports
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();

    assert_eq!(
        names,
        vec![
            ("verify", SymbolKind::Function),
            ("decorate_me", SymbolKind::Function),
            ("AuthManager", SymbolKind::Class),
        ]
    );
    assert_eq!(
        exports[0].signature,
        "def verify(token: str, strict: bool = False) -> bool"
    );
}

#[test]
fn extract_go_exports_only_uppercase() {
    let go_src = r#"
package auth

func Verify(token string, strict bool) bool {
    return len(token) > 0
}

func helper() {}

func (s *Server) Start(addr string) error {
    return nil
}

func (s *Server) stop() {}

type Server struct {
    Addr string
}

type Runner interface {
    Run() error
}

type Token = string

const DefaultPort int = 8080
var MaxClients = 100
"#;
    let exports = extract_exports("internal/server.go", go_src);
    let names: Vec<(&str, SymbolKind)> = exports
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();

    assert_eq!(
        names,
        vec![
            ("Verify", SymbolKind::Function),
            ("Start", SymbolKind::Method),
            ("Server", SymbolKind::Struct),
            ("Runner", SymbolKind::Interface),
            ("Token", SymbolKind::TypeAlias),
            ("DefaultPort", SymbolKind::Const),
            ("MaxClients", SymbolKind::Const),
        ]
    );
    assert_eq!(
        exports[0].signature,
        "func Verify(token string, strict bool) bool"
    );
    assert_eq!(
        exports[1].signature,
        "func (s *Server) Start(addr string) error"
    );
}

#[test]
fn diff_exports_detects_added_removed_and_changed_only() {
    let base = r#"
pub fn verify(token: &str) -> bool {
    !token.is_empty()
}

pub fn legacy_login() -> bool {
    true
}

pub fn stable(x: i32) -> i32 {
    x + 1
}
"#;
    let head = r#"
pub fn verify(token: &str, strict: bool) -> bool {
    !token.is_empty() && strict
}

pub fn stable(x: i32) -> i32 {
    // Body-only edit must not trigger a delta.
    let y = x;
    y + 1
}

pub fn refresh(token: &str) -> String {
    token.to_string()
}
"#;
    let deltas = diff_exports("src/auth.rs", Some(base), Some(head));
    assert_eq!(deltas.len(), 3);

    let legacy = deltas.iter().find(|d| d.symbol == "legacy_login").unwrap();
    assert_eq!(legacy.change, DeltaKind::Removed);
    assert_eq!(
        legacy.to_compact_string(),
        "removed: src/auth.rs :: pub fn legacy_login() -> bool"
    );

    let verify = deltas.iter().find(|d| d.symbol == "verify").unwrap();
    assert_eq!(verify.change, DeltaKind::SignatureChanged);
    assert_eq!(
        verify.to_compact_string(),
        "changed: src/auth.rs :: pub fn verify(token: &str, strict: bool) -> bool"
    );

    let refresh = deltas.iter().find(|d| d.symbol == "refresh").unwrap();
    assert_eq!(refresh.change, DeltaKind::Added);
    assert_eq!(
        refresh.to_compact_string(),
        "added: src/auth.rs :: pub fn refresh(token: &str) -> String"
    );
}

#[test]
fn parse_compact_delta_symbol_round_trips() {
    let cases = [
        (
            "changed: src/auth.rs :: fn verify(token: &str, strict: bool) -> bool",
            DeltaKind::SignatureChanged,
            "src/auth.rs",
            "verify",
        ),
        (
            "removed: src/auth.rs :: fn legacy_login()",
            DeltaKind::Removed,
            "src/auth.rs",
            "legacy_login",
        ),
        (
            "added: src/users.ts :: export const formatName = (first: string) =>",
            DeltaKind::Added,
            "src/users.ts",
            "formatName",
        ),
        (
            "changed: internal/server.go :: func (s *Server) Start(addr string) error",
            DeltaKind::SignatureChanged,
            "internal/server.go",
            "Start",
        ),
        (
            "changed: pkg/auth.py :: def verify(token: str) -> bool",
            DeltaKind::SignatureChanged,
            "pkg/auth.py",
            "verify",
        ),
    ];

    for (input, expected_kind, expected_file, expected_sym) in cases {
        let parsed = parse_compact_delta_symbol(input);
        assert_eq!(
            parsed,
            Some((
                expected_kind,
                expected_file.to_string(),
                expected_sym.to_string()
            )),
            "failed to parse: {input}"
        );
    }

    assert_eq!(parse_compact_delta_symbol("invalid string"), None);
}

#[test]
fn cross_file_conflict_detected_and_comments_or_strings_ignored() {
    let peer_base = "pub fn verify(token: &str) -> bool { true }";
    let peer_head = "pub fn verify(token: &str, strict: bool) -> bool { strict }";
    let peer_deltas = analyze_files_deltas(&[(
        "src/auth.rs".to_string(),
        Some(peer_base.to_string()),
        Some(peer_head.to_string()),
    )]);

    let self_files = vec![
        // Real call in another file -> MUST trigger conflict
        (
            "src/handler.rs".to_string(),
            "pub fn handle(tok: &str) -> bool {\n    auth::verify(tok)\n}\n".to_string(),
        ),
        // Same-file reference -> MUST be excluded
        (
            "src/auth.rs".to_string(),
            "pub fn verify(token: &str) -> bool { true }\nfn call() { verify(\"x\"); }\n"
                .to_string(),
        ),
        // Mentioned only in comments and string literals -> MUST NOT trigger conflict
        (
            "src/docs.rs".to_string(),
            r#"
// We should remember to call verify(token) here.
/* verify is documented in this block comment */
pub fn describe() -> &'static str {
    "call verify(token) to validate"
}
"#
            .to_string(),
        ),
    ];

    let conflicts = detect_cross_file_conflicts(
        &[("tx-peer-1".to_string(), peer_deltas)],
        &self_files,
    );
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].peer_tx_id, "tx-peer-1");
    assert_eq!(conflicts[0].peer_file, "src/auth.rs");
    assert_eq!(conflicts[0].self_file, "src/handler.rs");
    assert_eq!(conflicts[0].symbol, "verify");
    assert_eq!(conflicts[0].line, 2);
    assert!(conflicts[0].to_compact_string().contains("verify"));
}

#[test]
fn find_symbol_references_ignores_comments_and_strings_across_languages() {
    // TypeScript
    let ts_src = r#"
// verify should be ignored in line comment
/* verify in block comment */
const msg = "verify in string";
const tmpl = `verify in template ${verify(tok)}`;
"#;
    let ts_refs = find_symbol_references("src/a.ts", ts_src, &["verify"]);
    assert_eq!(ts_refs.len(), 1);
    assert_eq!(ts_refs[0].line, 5);

    // Python
    let py_src = r#"
# verify in comment
"""verify in docstring"""
msg = "verify in string"
ok = verify(token)
"#;
    let py_refs = find_symbol_references("pkg/a.py", py_src, &["verify"]);
    assert_eq!(py_refs.len(), 1);
    assert_eq!(py_refs[0].line, 5);

    // Go
    let go_src = r#"
package main
// Verify in comment
func main() {
    _ = "Verify in string"
    Verify("abc")
}
"#;
    let go_refs = find_symbol_references("cmd/main.go", go_src, &["Verify"]);
    assert_eq!(go_refs.len(), 1);
    assert_eq!(go_refs[0].line, 6);
}

#[test]
fn serde_uses_camel_case_field_names() {
    let conflict = SymbolConflict {
        peer_tx_id: "tx-1".to_string(),
        peer_file: "a.rs".to_string(),
        self_file: "b.rs".to_string(),
        symbol: "verify".to_string(),
        reason: "changed".to_string(),
        line: 10,
    };
    let json = serde_json::to_value(&conflict).unwrap();
    assert_eq!(json["peerTxId"], "tx-1");
    assert_eq!(json["peerFile"], "a.rs");
    assert_eq!(json["selfFile"], "b.rs");
}
