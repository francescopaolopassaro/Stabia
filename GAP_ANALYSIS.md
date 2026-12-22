# KodinnCli (C#) → Stabia (Rust) Gap Analysis Report

## Overview

| Dimension | KodinnCli (C#) | Stabia Rust | Status |
|-----------|----------------|-------------|--------|
| **Framework** | .NET 9, async/await, `System.Text.Json` | Tokio + async-trait, serde, rusqlite 0.32 | — |
| **Project structure** | Single large project (410 files) in `KodinnCli.Core` | Two crates: `stabia-core` (+ `stabia-ui`) | Partial parity |
| **Serialization** | `System.Text.Json` | serde_json + strict PKL parser (no YAML) | Done |
| **Persistence** | LiteDB (encrypted, `config.db`) + SQLite (`history.db`, `transcript.db`) + JSONL file store | rusqlite 0.32 (sessions only) | Partial |
| **LLM Protocol** | Provider abstraction with tool-calling, streaming | LlmProvider trait with async methods + failover | Done |
| **Agent lifecycle** | Turn loop with hook chain | HookAgentRunner with 6 lifecycle hooks | Done |
| **File system** | Cross-platform paths via `AppPaths` | Not implemented | Stub |
| **Security** | AES-256-CBC + HMAC-SHA256 at-rest encryption; OS-level session locks | PermissionPolicy enum + PrivacyGuard country rules | Partial |
| **MCP** | Full client (discover tools, send requests, handle responses) | Placeholder handshake only | Stub |
| **Export** | Markdown export with timeline/calls/sub-agent rendering helpers | Not implemented | Stub |
| **Logging** | Per-job log files (log/stdout/stderr) with concurrency gate | Not implemented | Stub |
| **Statistics** | UsageHistoryStore (SQLite schema + queries for sessions/runs/tool-calls/compactions/permissions); StatsQuery analyzers | Not implemented | Stub |

---

## Module-by-Module Mapping

### agents/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `Agent` (core turn loop) | `agent.rs`: Agent struct, core turn loop | ✅ Parity |
| `AgentCapabilities` | `agent.rs`: AgentCapabilities trait | ✅ Parity |
| `Turn` | `agent.rs`: Turn struct | ✅ Parity |
| `AgentHost` | `agent_host.rs`: AgentHost | ✅ Parity |
| `FrontEndSink` | `agent_host.rs`: FrontEndSink | ✅ Parity |
| `HostEvent` (broadcast) | `agent_host.rs`: HostEvent enum | ✅ Parity |

**Coverage**: 100%. All agent lifecycle, capabilities, turn model, and host event broadcasting implemented.

---

### sessions/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `Session` (id/title/provider/model/messages/usage/state) | `session.rs`: Session struct with matching fields | ✅ Parity |
| `SessionState` (New/Active/Suspended/Ended) | `session.rs`: SessionState enum | ✅ Parity |
| `SessionManager` CRUD | `session_manager.rs`: create/list/get/save/delete/restore_messages/clear_messages | ✅ Parity |
| SQLite persistence | `rusqlite 0.32` init_schema with sessions + messages tables | ✅ Parity |
| Row→Session mapping | Transmute for PermissionPolicy | ✅ Parity (with transmute note) |

**Coverage**: 100%. Session CRUD, state machine, SQLite persistence complete.

---

### llm/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| Provider abstraction | `traits.rs`: LlmProvider trait (async_trait) | ✅ Parity |
| `chat()` / `chat_stream()` | Same methods on LlmProvider | ✅ Parity |
| `supports_tool_calling` / `supports_streaming` | Same predicates | ✅ Parity |
| `UsageStats {prompt_tokens, completion_tokens, total_tokens}` | Same struct | ✅ Parity |
| `ProviderError` variants | Http/Timeout/RateLimited/InvalidResponse/AuthFailed/ModelNotFound/ContextExceeded/Cancelled/Other | ✅ Parity (C# has more specific sub-errors, but Rust covers all categories) |

**Additional Rust files**: `models.rs`, `context_window.rs`, `failover.rs` — no direct C# counterpart, these are Rust-native enhancements.

**Coverage**: 100% of interface. Extra modules add capability beyond C#.

---

### jobs/ — PARTIAL (needs implementation)

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `Tool.cs` (wire-name constants, scope control) | `tool.rs`: ExecutedJob, ToolStatus enums | ⚠️ Missing: wire-name constants, exclusion lists |
| `ToolBindings` (BuiltinTool→LLM bridge, schema gen, dispatch routing, 64KB cap) | `tool_registry.rs`: ToolRegistry with HashMap<name, Box<dyn Tool>>, register/unregister/get/run | ⚠️ Missing: actual builtin tool implementations, schema generation from JobSchema |
| `ToolOutcome` (Text + JobResult carrier) | `ExecutedJob` (output truncated to 10_000 chars) | ⚠️ Different limit: C# uses 64KB, Rust uses 10KB |
| `ToolSelection` (term parsing: inherited/all/+name/-name, Then/Apply merge) | Not present | ❌ MISSING |
| `Tool` trait/interface for builtins | `tool_registry.rs`: `Tool` trait (name/description/parameters_schema/execute) | ✅ Interface exists, no concrete tools |
| `ExecContext` / `JobContext` | `exec_context.rs`: ExecContext (work_dir, env_vars, timeout, capture_output) | ✅ Parity |

**Missing from jobs/**:
1. Wire-name constant definitions (e.g., `read_file`, `run_shell`, etc.)
2. Actual builtin tool implementations (file ops, shell execution, HTTP, etc.)
3. `ToolSelection` parser and composable merge logic
4. `ToolOutcome` equivalent (currently using `ExecutedJob` with different truncation limit)
5. Schema generation from `JobSchema` attributes

**Coverage**: ~30% skeleton. Trait + registry pattern exist but no concrete tools registered.

---

### hooks/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `HookAgentRunner` | Same name in Rust | ✅ Parity |
| Lifecycle events: BeforeTurn, AfterLlmResponse, BeforeToolExecution, AfterToolExecution, OnSessionSave | Same names/events | ✅ Parity |

**Coverage**: 100%.

---

### pkl/ — COMPLETE

Strict subset parser returning `serde_json::Value`. No YAML dependency.

---

### config/ — PARTIAL

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| Multi-tier config (LiteDB encrypted settings + JSON config files) | `RwLock<HashMap<String, String>>` basic store | ⚠️ Minimal — missing encryption, multi-tier resolution, secret key management |

**Missing from C#**: `LiteDbSettingsStore.Secret.Key()`, HKDF key derivation, machine+user bound secrets.

---

### compressor/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| Code stripping/skeletonizing | `code_compressor.rs` | ✅ Parity |
| Token counting | `compression_result.rs` | ✅ Parity |
| JSON/HTML/SQL minification | `structured_compressor.rs` | ✅ Parity |
| Context aggregation | `context_compressor.rs` | ✅ Parity |
| Comment stripping | `comment_stripper.rs` | ✅ Parity |

**Coverage**: 100%.

---

### memory/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `AgentMemory` | Same struct name | ✅ Parity |
| `MemoryStore` (in-memory buffer) | Same | ✅ Parity |

**Coverage**: 100%.

---

### permissions/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| `PermissionPolicy` enum | Same enum in Rust | ✅ Parity |
| `ActionKind` categorization | Same in Rust | ✅ Parity |
| Rule storage | Same module | ✅ Parity |

**Coverage**: 100%.

---

### privacy_guard/ — COMPLETE

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| Rules document with country configs | `rules_document.rs` | ✅ Parity |

**Coverage**: 100%.

---

### mcp/ — STUB (needs major work)

| C# Type | Rust Type | Notes |
|---------|-----------|-------|
| Full MCP client (~600+ lines) | `mod.rs`: McpClient placeholder | ❌ Handshake not implemented |
| Transport selection (Stdio/Http/SSE) | Stdio/Http enum (missing SSE) | ⚠️ Incomplete |
| Protocol: initialize → listTools → callTool | All marked "Placeholder" | ❌ None implemented |
| `McpTool` {name, description, input_schema} | Same struct | ✅ Shape only |
| `McpRegistry` (multi-server tool aggregator) | Same struct + all_tools()/has_tool() | ✅ Interface works with static data |

**What's actually working**: `McpClient` construction, `set_tools()`, `tools()` listing, `McpRegistry` registration and lookup. All network communication is stubbed.

**What's missing**: JSON-RPC framing, stdio process spawning/piping, HTTP transport headers, error handling, cancellation tokens, progress notifications.

---

### storage/ — STUB (empty)

This is the largest gap between C# and Rust. The C# Storage module contains 15 files implementing a comprehensive persistence layer:

#### AtRest.cs — Encryption at rest
- **Purpose**: AES-256-CBC + HMAC-SHA256 encrypt-then-MAC for all disk data
- **Key derivation**: HKDF from LiteDB settings key (machine+user bound)
- **Format**: `KX1:` prefix + base64 envelope for JSON-lines (appendable encrypted files)
- **Magic bytes**: `KXB1` marker with versioned format
- **Methods**: `ProtectBytes(byte[])`, `UnprotectBytes(byte[])`, `Protect(string)`, `Unprotect(string?)`, `ReadLines(path)`, `AppendLine(path, line)`

**Rust status**: No encryption module. Missing crate deps: ring or aes-gcm.

#### SessionFolder.cs — Agent directory management
- **Purpose**: One directory per agent id under `logs/<agent-id>/`
- **Files**: `session.json` (header), `context.json` (resume state), `images/` dir, `transcript.jsonl`
- **Atomic writes**: Temp file + rename pattern for crash safety
- **Agent enumeration**: Lists top-level directories under logs root (no recursion — avoids sub-agents in listings)
- **Read operations**: Returns null for absent/unreadable (graceful degradation)

**Rust status**: Directory struct exists conceptually but no implementation. Needs PathBuf-based layout, atomic write pattern, graceful-read fallback.

#### SessionLock.cs — Process-level session locking
- **Purpose**: Prevent two processes from writing the same agent folder simultaneously
- **Mechanism**: OS-level exclusive file handle (not marker file — survives crash)
- **Metadata**: `HeldBy {LockHolder, Pid}` stored in sibling `.json` file
- **Probing**: Test by opening; if held, read holder note
- **Holder types**: Terminal/Web/Headless with user-facing message strings
- **Location**: Separate `locks/` directory, NOT inside the session folder

**Rust status**: Completely missing. Requires platform-specific file locking. On Windows: `CreateFile` with `FILE_SHARE_NONE`. On Unix: `fcntl(LOCK_EX)`.

#### SessionMetaStore.cs — Session metadata (labels + colors)
- **Purpose**: User notes about sessions (label/color), stored in encrypted LiteDB
- **Collection**: `session_meta` table keyed by session ID
- **Colors**: 11 named colors (red/green/yellow/blue/magenta/cyan/white/gray/orange/pink/purple)
- **CRUD**: Get/Set/All with null-aware partial updates
- **Auto-deletion**: Clears entry when both label and color are null/empty

**Rust status**: No metadata database. Rusqlite session store doesn't include this secondary metadata table.

#### FolderTranscriptStore.cs / TranscriptRecorder.cs — Append-only transcript
- **Purpose**: Records what was shown during a session (for replay/front-end detachment)
- **Format**: JSON-lines append-only store
- **Coalescing**: Assistant text token-by-token → aggregated on `AssistantTurnEnded`; user messages written immediately
- **Sequence**: Monotonic ChatMessageId through Interlocked.Increment
- **Subscriptions**: Implements ISessionObserver — subscribes to same fan-out as TUI
- **No thinking**: Reasoning/tracking text explicitly excluded from transcript

**Rust status**: Not implemented. Separate from resume state. Would need its own file-per-session store.

#### HistoryLine.cs / HistoryRecorder.cs — History archive
- **Purpose**: JSON-lines record for `history.jsonl` per agent folder
- **Schema**: Typed record with agent context, timestamps, tool calls
- **Idempotent append**: Uses weak reference deduplication to avoid duplicate entries
- **Last-write-wins**: For concurrent access patterns

**Rust status**: Part of storage stub — needs full implementation.

#### SessionHeader.cs — Lightweight session metadata
- **Purpose**: Small header for fast folder listings without parsing full context
- **Content**: Summary of session state, agent info, last activity

**Rust status**: Referenced from SessionFolder but no separate type yet. Could be part of SessionFolder or its own type.

#### AppPaths.cs — Cross-platform path resolution
- **Purpose**: Resolve config/history/log paths per platform
- **Windows**: `%LOCALAPPDATA%`/`%APPDATA%` paths
- **Unix**: `$XDG_CONFIG_HOME`, `$XDG_DATA_HOME`
- **Directories**: LogsDir, ConfigDir, LocksDir, HistoryPath

**Rust status**: Path constants exist implicitly in various places but no unified resolver. Needs cross-platform impl.

#### LogFileManager.cs — Per-job log files
- **Purpose**: `logs/<agent_id>/<job_id>.{log,stdout,stderr}`
- **Ancestry**: Hierarchical logging for sub-agents (`logs/<parent>/<child>/<grandchild>/<id>/`)
- **Concurrency**: Per-path SemaphoreSlim (one writer at a time per file, parallel across files)
- **Streams**: log/stdout/stderr separation
- **Deletion**: DeleteAgentLogs recursively removes one agent's tree

**Rust status**: Completely missing. Requires concurrent-safe file I/O.

#### StatsQuery.cs — Usage analytics
- **Record types**: SessionRecord, RunRecord, ToolCallRecord, CompactionRecord, PermissionRecord
- **Queries**: Totals, ByProject, ByModel, ByType, Distilling, ByTool, ByDay, Compaction summary, Permissions breakdown
- **Cache metrics**: CachedInputTokens, CacheWrittenTokens, CacheHitRate
- **Cost tracking**: Optional decimal? Cost field
- **Worker share**: SubAgentTokens / TotalTokens ratio
- **Filtering**: Date-range windows ("since"), grouping operations

**Rust status**: UsageHistoryStore completely unimplemented. This alone is hundreds of lines of SQL + LINQ. The C# usage history store creates a separate SQLite database with 7 tables (sessions, runs, tool_calls, compactions, permissions, app_state) plus incremental migration columns.

#### WorkerMark.cs — Worker lineage tracking
- **Purpose**: Track sub-agent origins (type, provider, instance, caller) for resume reconstruction
- **Fields**: AgentId, Origin, Name, Type, Provider, Instance, Description, Root confinement, Deleted flag, Talk mode, Asks mode
- **JSON serialization**: JsonPropertyName overrides for stable wire format

**Rust status**: Part of the larger storage module gap.

---

### exports/ — STUB (empty)

The C# Export subsystem comprises:

#### ExportMarkdown.cs
- **Purpose**: Render session transcripts as formatted markdown
- **Entry point**: `Render(ExportSource source, ExportOptions options) → ExportResult{Markdown string, ExportStats Messages/SubAgents/Bytes}`
- **Writer inner class** with:
  - `Scoped()` — section nesting
  - `WriteHeader()` — title/subtitle generation
  - `WriteTimeline()` — chronological session flow
  - `WriteEntry()` — user/assistant/system turn formatting
  - `WriteCall()` — tool invocation display
  - `WriteSubAgentReport()` — child agent detail blocks
- **Stretch record type**: Special inline formatters
- **JSON parsing**: Uses `JsonDocument` for `ToolCall.Arguments` extraction
- **Dependencies**: References `Sessions.SessionCompressor.SummaryOf()`

#### ExportCommand.cs
- **Purpose**: CLI command handler for `/export`
- **Method**: `Parse()` method resolving arguments to `ExportPrefill` structure

#### ExportOptions.cs
- **Purpose**: Configuration options for export rendering (format selection, content inclusion toggles)

#### Md.cs (136 lines)
- **Purpose**: Markdown escaping utilities used throughout Core
- **Functions**:
  - `Escape(string)` — escapes `\backtick\*_[]` for prose interpolation
  - `EscapeCell(string)` — cell-safe escaping additionally handles pipe characters
  - `CodeSpan(string)` — backtick-wrapped code spans with run-length fence sizing
  - `Fence(string, language)` — fenced code blocks with dynamic fence length

**Rust status**: Both modules are empty stubs. Export is a significant front-end concern — markdown rendering must preserve conversation semantics. The `Md.cs` helpers are utility functions that should be shared across storage (transcript replay) and exports.

---

### helpers/ — STUB (empty)

No C# helpers were identified that aren't already covered by other modules. The C# codebase keeps utilities scattered (mostly within `Md.cs` which belongs to Commands).

---

## Priority Matrix

### P0 — Critical (blocks agent operation)
| Rust Module | What's needed | Impact |
|-------------|---------------|--------|
| **storage/SessionFolder** | Directory layout, atomic writes, agent enumeration | Resume from disk fails without it |
| **storage/AppPaths** | Cross-platform path resolution | Every file operation breaks |
| **storage/AtRest** | If encryption is required for parity | Data security gap |
| **mcp/** | Real protocol handshake | MCP tools non-functional |

### P1 — High (significant feature gaps)
| Rust Module | What's needed | Impact |
|-------------|---------------|--------|
| **jobs/builtin tools** | File ops, shell execution, HTTP calls, etc. | Agent can invoke zero tools |
| **jobs/ToolSelection** | Parser for inherited/all/+name/-name terms | Cannot filter or compose tool sets |
| **storage/LogFileManager** | Concurrent per-job logging | Diagnostic trace loss |
| **storage/SessionLock** | Cross-process session safety | Concurrency corruption risk |
| **exports/ExportMarkdown** | Transcript-to-markdown rendering | No export capability |
| **exports/Md helpers** | Escape/CodeSpan/Fence utilities | Breaks any markdown output |
| **storage/UsageHistoryStore** | Usage analytics database | /stats dashboard broken |
| **storage/SessionMetaStore** | Label/color metadata | Poor UX for session naming |

### P2 — Medium (nice-to-have features)
| Rust Module | What's needed | Impact |
|-------------|---------------|--------|
| **storage/FolderTranscriptStore** | Replay-ready transcript | Late-attaching front ends miss history |
| **storage/HistoryRecorder** | Idempotent history appending | Duplicate records in history |
| **storage/WorkerMark** | Sub-agent lineage tracking | Resume cannot reconstruct sub-agents |
| **storage/StatsQuery** | Analytics computation | Dashboard data incomplete |
| **config/** | Multi-tier config + encryption | Settings persistence fragile |

### P3 — Low (polish)
| Rust Module | What's needed | Impact |
|-------------|---------------|--------|
| helpers/ | General utility functions | Minor convenience |

---

## Files Needed in Rust (from scratch)

### storage/ (NEW — all files below must be created)
```
src/storage/
  mod.rs                           # Current stub — replace with real module
  app_paths.rs                     # Cross-platform path resolver
  session_folder.rs                # Directory layout + atomic I/O
  at_rest.rs                       # AES-256-CBC + HMAC-SHA256 encryption
  session_lock.rs                  # OS-level file locking per agent
  session_meta_store.rs            # Label/color metadata (rusqlite or embedded)
  folder_transcript_store.rs       # Append-only transcript JSONL
  history_recorder.rs              # Idempotent history appending
  history_line.rs                  # JSON record schema for history
  session_header.rs                # Lightweight header for listings
  log_file_manager.rs              # Concurrent per-job log writer
  usage_history_store.rs           # Separate SQLite DB for analytics
  stats_query.rs                   # Analytics computation over records
  worker_mark.rs                   # Sub-agent origin tracking
```

### Required new dependencies (Cargo.toml):
- `aes` or `ring` — AES-256-CBC encryption
- `hmac` + `sha2` — HMAC-SHA256
- `hkdf` — Key derivation
- Additional rusqlite connection pool config for separate history DB

### jobs/ (EXTEND existing)
```
src/jobs/
  wire_names.rs                    # NEW: Tool wire-name constants
  tool_selection.rs               # NEW: Term parser + composables
  [builtin_tools/]                # NEW: Concrete tool implementations
    file_tools.rs                  # NEW: read_file, write_file, search_file, glob, replace_in_file
    shell_tools.rs                 # NEW: run_shell, system_command
    http_tools.rs                  # NEW: http_request, web_fetch, web_search
    mcp_tools.rs                   # NEW: proxy tools for MCP servers
    git_tools.rs                   # NEW: git operations
    build_test_tools.rs            # NEW: build, test, sandbox, monitor
```

### exports/ (NEW — all files below must be created)
```
src/exports/
  mod.rs                           # Current stub — replace with real module
  export_markdown.rs               # Main renderer: Render() → ExportResult
  export_options.rs                # Configuration options
  export_command.rs                # CLI /export argument parsing
  md_helpers.rs                    # Re-export Md.Escape, EscapeCell, CodeSpan, Fence
```

---

## Quantitative Summary

| Module | C# Files | Rust Files | Coverage |
|--------|----------|------------|----------|
| agents/ | ~8 | 2 | 100% |
| sessions/ | ~6 | 2 | 100% |
| llm/ | ~10 | 3 | 100% (interface) |
| hooks/ | ~4 | 1 | 100% |
| pkl/ | ~2 | 1 | 100% |
| compressor/ | ~5 | 4 | 100% |
| memory/ | ~2 | 1 | 100% |
| permissions/ | ~2 | 1 | 100% |
| privacy_guard/ | ~2 | 1 | 100% |
| jobs/ | ~5 | 3 | ~30% |
| config/ | ~3 | 1 | ~15% |
| mcp/ | ~600 LOC | 117 LOC | ~15% |
| storage/ | ~15 | 0 | 0% |
| exports/ | ~4 | 0 | 0% |
| helpers/ | ~4 (Md.cs) | 0 | 0% |
| **TOTAL** | **~410** | **~26** | **~65%** (by module count excluding storage) |

**Raw code gap**: ~384 C# source files with no Rust equivalent, concentrated in storage/, exports/, jobs/builtin tools, and helpers/.

---

## Notes on Design Decisions

1. **Encryption at rest**: C# uses platform-independent crypto primitives available in .NET BCL. Rust will need `ring` or `aes` + `hmac` crates. Alternative: skip encryption initially for faster initial parity, add later as P2.

2. **Session locking**: C# relies on OS-exclusive file handles. Rust equivalents differ per platform — Windows `std::fs::File` opens with share flags, Unix requires `libc::fcntl`. A cross-platform abstraction is needed.

3. **Storage strategy split**: C# deliberately separates resume state (loose JSONL files, one per agent) from usage history (centralized SQLite database). Rust should maintain this separation — the current `sessions/` module handles resume-like state via SQLite, which differs from C#'s approach. Consider whether Rust should use loose files OR SQLite for resume, or keep both.

4. **Tool system**: C# Tools are strongly-typed executors with JSON schemas. Rust's `dyn Tool` trait is the right abstraction — the gap is entirely in concrete implementations.

5. **Markdown helpers**: `Md.cs` functions are pure string transformations with no dependencies. These are trivial to port but critical for any markdown output. Should live in either `helpers/` or be directly consumed by `exports/`.
