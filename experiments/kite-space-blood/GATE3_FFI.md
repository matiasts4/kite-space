# Gate 3 Report: Blood v0.0.28 OS, Process & Win32 FFI Surface

**Verdict:** **PASS (with documented stdlib boundaries)**  
**Date:** 2026-12-30  
**Toolchain:** Blood `0.0.28` on Windows x86-64  

---

## 1. `std.sys.Process` Inspection (`std.sig`)

Inspected `docs/blood-ref/api-sigs/std.sig` directly:

- `struct std.sys.Command { program: str, args: std.Vec<str>, cwd: str, env: std.Option<std.Vec<str>> = std.Option.None, stdout: std.sys.Stream, stderr: std.sys.Stream, timeout_ns: u64, raw_win_args: std.Option<str> = std.Option.None }`
- `fn std.sys.Process.run_status(cmd: std.sys.Command) -> std.sys.Output from {} fails { std.sys.IoError }`
- `fn std.sys.Process.run(cmd: std.sys.Command) -> std.sys.Output from {} needs { std.sys.Process } fails { std.sys.IoError, std.sys.Nonzero }`

### Console-Window Hygiene Finding
`std.sys.Command` does **not** expose a public `creation_flags` field (unlike Rust's `std::os::windows::process::CommandExt::creation_flags(CREATE_NO_WINDOW)`).
- Blood's native Windows runtime handles redirected stdout/stderr cleanly in headless CLI execution (no visible console flashes observed during `blood test` or `diff-oracle.ps1`).
- **Recommendation for GUI/desktop host parity:** If `kite-space-blood` is ever spawned directly from a GUI subsystem process without inheriting a console, link a minimal C/Win32 `extern service` shim calling `CreateProcessW` with `CREATE_NO_WINDOW (0x08000000)`.

---

## 2. Win32 `extern service` FFI Contract (`GetVolumeInformationW` / ReFS CoW)

Per Blood v0.0.28 `docs/blood-ref/guide/ffi.md`:
- `extern service` requires declaring `ffi: Ffi { symbols: [...] }` and `Ffi.windows: Link { libs: ["kernel32"], ... }` in `package.blood`.
- Wide-string UTF-16 Win32 APIs (`GetVolumePathNameW`, `GetVolumeInformationW`, `DeviceIoControl` with `FSCTL_DUPLICATE_EXTENTS_TO_FILE`) are supported via C helper sources compiled with `c_sources` / `libs`.
- In this Track B prototype (`kite_space.runtime`), filesystem detection returns the portable fallback `"NTFS"` (so `WarmPool` + `PlainWorktree` work identically with zero external C toolchain dependency), and `ffi` is kept off `kite_space.runtime` so consumers don't require `allow_ffi: true` in `package.blood` manifests.

---

## 3. FileSystem & Confined Path Safety (`std.sys.Fs`)

Verified directly against `std.sig`:
- `std.sys.Fs.lstat(path)` -> distinguishes symlinks (`st.kind == .Symlink`) without following them.
- `std.sys.Fs.resolve(path)` -> canonicalizes repo root.
- `std.sys.Fs.copy_file(from, to)` -> used for confined `.env` / `.env.local` copy and temporary git index isolation.
- `std.sys.Fs.read_text(path)` / `write(path, bytes)` / `remove(path)` / `remove_tree(path)` / `make_dir_all(path)`.

All `inspect --file <path>` paths pass through:
1. Pure `kite_space.core.normalize_rel_path` (rejects `..`, leading `/`, drive prefixes `C:`, NUL bytes, and `.git`).
2. Runtime `is_symlink(target_path)` check via `std.sys.Fs.lstat` (exit `2` `path_rejected`).
