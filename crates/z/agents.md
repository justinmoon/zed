# z - Standalone Minimal Editor

A minimal text editor using Zed's `editor::Editor` widget with vim mode and syntax highlighting.

## Development

```bash
# Run tests
just test

# Run dev (requires file argument)
just dev /path/to/file.rs

# Build
just build-dev
```

## Debugging Procedure

**Always write a failing test first before asking for manual testing.**

Example: When syntax highlighting doesn't work in `just dev`:

1. Write a test that reproduces the issue:
```rust
#[gpui::test]
async fn test_syntax_highlighting_produces_colored_chunks(cx: &mut TestAppContext) {
    // ... setup ...
    let has_grammar = buffer.language().map(|l| l.grammar().is_some()).unwrap_or(false);
    assert!(has_grammar, "Language should have a grammar for syntax highlighting");
}
```

2. Run the test to confirm it fails:
```bash
cargo test -p z --lib test_syntax_highlighting_produces_colored_chunks
```

3. Diagnose the root cause from the test failure
4. Fix the code
5. Verify the test passes
6. Then (optionally) manually verify with `just dev`

**Do not ask users to manually test something you haven't first verified with an automated test.**

## Architecture

- `lib.rs` - Core functionality (ZWindow, language registry, vim mode)
- `main.rs` - Binary entry point
- `test.rs` - E2E tests

## Known Issues

### Syntax Highlighting Not Working

**Symptom:** Language is detected but no syntax colors appear.

**Root Cause:** The `load-grammars` feature must be enabled for tree-sitter grammars to be compiled and linked. Without it, `language.grammar()` returns `None`.

**Test that reproduces this:**
```rust
let has_grammar = buffer.language().map(|l| l.grammar().is_some()).unwrap_or(false);
assert!(has_grammar); // FAILS without load-grammars feature
```
