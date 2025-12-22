#!/bin/bash
# Test that reproduces the SIGILL crash when opening a .rs file
# The crash happens in wasmtime/cranelift during tree-sitter WASM initialization
#
# The crash is timing-dependent - it happens when the background syntax
# parsing task runs and initializes the wasmtime engine.

cd "$(dirname "$0")/../../.."

TEST_FILE="/tmp/z_runtime_crash_test.rs"

cleanup() {
    rm -f "$TEST_FILE"
    pkill -f "target/debug/z" 2>/dev/null || true
}
trap cleanup EXIT

echo "Building z..."
cargo build -p z --quiet

echo "Creating test file..."
echo 'fn main() { let x = 42; println!("{}", x); }' > "$TEST_FILE"

echo "Running z with .rs file (waiting up to 10s for crash)..."
./target/debug/z "$TEST_FILE" 2>&1 &
PID=$!

# Wait up to 10 seconds, checking if process is still alive
for i in 1 2 3 4 5 6 7 8 9 10; do
    sleep 1
    if ! kill -0 $PID 2>/dev/null; then
        wait $PID
        EXIT_CODE=$?
        if [ $EXIT_CODE -eq 132 ]; then
            echo "FAIL: z crashed with SIGILL (exit code 132) after ${i}s"
            exit 1
        else
            echo "FAIL: z exited with code $EXIT_CODE after ${i}s"
            exit 1
        fi
    fi
    echo "  ...still running after ${i}s"
done

echo "PASS: z is still running after 10 seconds"
kill $PID 2>/dev/null || true
exit 0
