# Zed Core Abstractions

This document explains the main architectural abstractions in Zed that `z` intentionally bypasses to stay minimal. Understanding these helps explain why certain features (like `ctrl-o` navigation) don't work out-of-the-box.

## Workspace

**Location:** `crates/workspace/src/workspace.rs`

The `Workspace` is the top-level container for a Zed window. It manages:
- **Panes** - The tabbed editor containers (can be split)
- **Docks** - Side panels (project panel, terminal, etc.)
- **Status Bar** - Bottom bar with git status, diagnostics, etc.
- **Modal Layer** - Command palette, file finder overlays
- **Project** - The underlying project data
- **Collaboration** - Screen sharing, following, etc.

A Workspace owns a `Project` and provides the UI shell around it. Most Zed actions (like `pane::GoBack`) are dispatched through the Workspace.

**Why z doesn't use it:** Workspace brings in collaboration, docks, multiple panes, persistence, and a lot of complexity. z just needs a single editor.

## Pane

**Location:** `crates/workspace/src/pane.rs`

A `Pane` is a tabbed container for editor items. It manages:
- **Tabs** - Multiple open files as tabs
- **Navigation History** - Back/forward navigation (`ctrl-o`/`ctrl-i`)
- **Tab Lifecycle** - Opening, closing, saving tabs
- **Toolbar** - The toolbar above the editor
- **Split** - Panes can be split horizontally/vertically

The Pane's `nav_history` is what powers `pane::GoBack` and `pane::GoForward` actions.

**Why z doesn't use it:** z only has one "tab" (the current file). Pane's tab management, history, and split functionality are overkill.

## Project

**Location:** `crates/project/src/project.rs`

The `Project` is the core data model representing an opened project. It manages:
- **Worktrees** - The directory trees being edited
- **Buffer Store** - All open text buffers
- **LSP Store** - Language server connections and state
- **Git Store** - Repository status and operations
- **Diagnostics** - Aggregated diagnostics from all LSP servers
- **Search** - Project-wide search functionality
- **Task Store** - Task definitions and runners
- **Terminals** - Terminal instances

Project is the "backend" while Workspace is the "frontend". Project can exist without a Workspace (e.g., in headless mode).

**Why z doesn't use it:** Project assumes multiple worktrees, complex LSP orchestration, and collaboration support. z manages a single file with a simpler LSP setup via `LspRegistry`.

## Worktree

**Location:** `crates/worktree/src/worktree.rs`

A `Worktree` represents a single directory tree. It manages:
- **File System Watching** - Detects external file changes
- **Entry Tree** - In-memory representation of the directory structure
- **Ignore Rules** - .gitignore processing
- **File Scanning** - Background scanning of directory contents

A Project can have multiple Worktrees (multi-root workspaces).

**Why z doesn't use it:** z just reads/writes single files directly. No need for directory scanning or file watching.

## Buffer vs MultiBuffer

**Location:** `crates/language/src/buffer.rs`, `crates/multi_buffer/src/multi_buffer.rs`

- **Buffer** - A single text document with language, diagnostics, LSP integration
- **MultiBuffer** - A virtual buffer that can contain excerpts from multiple Buffers

The Editor always works with a MultiBuffer. For a single file, it's a "singleton" MultiBuffer wrapping one Buffer.

**Why z uses these:** z does use Buffer and MultiBuffer - they're essential for the editor. What z skips is the BufferStore that manages buffer lifecycle across the project.

## Item / ItemHandle

**Location:** `crates/workspace/src/item.rs`

`Item` is a trait for anything that can appear in a Pane tab:
- Editors (most common)
- Image viewers
- Markdown previews
- Terminal tabs
- Settings editors

Items have lifecycle methods (`can_save`, `save`, `close`, etc.) and participate in navigation history.

**Why z doesn't use it:** z's "item" is always an editor. No need for the abstraction.

## Navigation History (ItemNavHistory)

**Location:** `crates/workspace/src/history_manager.rs`

Each Pane has a `NavHistory` that tracks navigation events:
- Cursor position changes beyond a threshold
- Go-to-definition jumps
- File switches

This is what `ctrl-o` (GoBack) and `ctrl-i` (GoForward) use.

**Why z reimplements it:** The built-in nav history is tied to Pane. z implements its own `NavHistory` struct to track file + position for back/forward navigation.

## How Actions Flow in Full Zed

1. User presses `ctrl-o`
2. GPUI dispatches `pane::GoBack` action
3. Workspace's Pane receives the action
4. Pane calls `nav_history.pop_backward()`
5. Pane opens the target Item and moves cursor

## How Actions Flow in z

1. User presses `ctrl-o`
2. GPUI dispatches `z::GoBack` action (our custom action)
3. ZWindow receives the action
4. ZWindow calls its own `go_back()` method
5. ZWindow opens the file and moves cursor

## Summary: What z Uses vs. Skips

| Abstraction | Full Zed | z |
|------------|----------|---|
| Workspace | ✓ | ✗ - Uses ZWindow directly |
| Pane | ✓ | ✗ - Single editor, no tabs |
| Project | ✓ | ✗ - Uses LspRegistry directly |
| Worktree | ✓ | ✗ - Direct file I/O |
| Buffer | ✓ | ✓ - Essential for editor |
| MultiBuffer | ✓ | ✓ - Editor requires it |
| Editor | ✓ | ✓ - The core component |
| NavHistory | ✓ (in Pane) | ✓ (custom impl in ZWindow) |
| Item trait | ✓ | ✗ - Always an editor |
| LSP Store | ✓ (in Project) | ✗ - Uses LspRegistry |

The goal of z is to be a minimal, fast editor that can open a single file with full LSP support, vim mode, and syntax highlighting - without the multi-file, multi-pane, collaborative complexity of the full Zed workspace.
