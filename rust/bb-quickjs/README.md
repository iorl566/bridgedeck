# bb-quickjs

Native QuickJS sandbox for `bridge exec --sandbox quickjs`.

The crate embeds QuickJS 2025-09-13 as a static C archive built by `build.rs`
with `cc`. The engine sources are vendored under `vendor/quickjs/`; the build
needs a C compiler (MinGW GCC on Windows GNU) but no system QuickJS, no
bindgen, and no network access.

## Contract

- The script runs inside a synchronous function; `return` produces the JSON
  `result`, `throw` produces a structured error with `code` / `message` /
  `data`, and `console.log/info/warn/error` are captured in `logs`.
- `page`, `page.locator(...)`, and `page.webmcp` are synchronous host functions.
  Each call goes through the `BridgeHost` trait, which the CLI implements with a
  blocking daemon RPC. The mapping from method names to RPCs and result shaping
  lives in `src/page.rs`; the exposed method set lives in `src/surface.rs`.
- Timeout: the effective deadline is at least 1000 ms (0 falls back to 30 s) and
  is enforced by QuickJS' interrupt handler. A blocking host call is not
  interrupted mid-call; if the script keeps running after it returns, the
  pending interrupt fires at the next poll.
- `async` / `await` scripts are rejected with `E_BAD_ARG`. Promise jobs are not
  drained, so `Promise.resolve().then(...)` callbacks do not run.
- `console.info` is exposed as an alias of `log` (same as the `vm` sandbox); the
  other console methods are `log`, `warn`, and `error`.
- No `setTimeout`, `args`, `process`, `require`, `fs`, or network globals are
  provided. This is not an OS-level sandbox; it only exposes `page` and
  `console`.

## Build notes

- `build.rs` compiles `quickjs.c`, `cutils.c`, `dtoa.c`, `libregexp.c`,
  `libunicode.c`, and `shim.c` with `EMSCRIPTEN=1` and `CONFIG_STACK_CHECK=1`.
  `EMSCRIPTEN` disables QuickJS' optional Atomics path (the Windows GNU
  toolchain here has no pthread headers) and keeps the allocation accounting the
  same shape as the WASM build; `CONFIG_STACK_CHECK` turns deep recursion into a
  catchable engine error instead of a host stack overflow.
- `JS_Eval` requires the source buffer to be NUL-terminated at `input_len`.
  `src/ffi.rs` copies the program and appends the terminator before calling the
  engine.
- The engine is linked statically; the CLI needs no Node runtime for
  `--sandbox quickjs`.

## Tests

```powershell
cargo test -p bb-quickjs
```

The suite has unit tests for the page mapping and async detection, engine smoke
tests, and an oracle test that replays `tests/cases.json`. That file is recorded
from the CLI's exec sandbox by:

```powershell
node rust/tools/gen-exec-cases.mjs
```

The generator uses a fake page host and an isolated `BB_HOME`, so it never
contacts a daemon or browser. It also runs
`tests/unit/exec-quickjs.test.mjs`. Regenerate the fixture after changing the
recorded behaviour, and review `tests/oracle.rs` when a documented divergence
changes.

## API

```rust
pub fn run_exec(request: &ExecRequest, host: Box<dyn BridgeHost>)
    -> Result<ExecOutcome, ExecError>;
```

`ExecOutcome { result: Option<Value>, logs: Vec<LogEntry> }` uses `None` for a
JavaScript `undefined` result. `ExecError { code, message, data }` carries
script and host failures. `BridgeHost::call(&mut self, method, params)` performs
one RPC and returns its `result`.

## Known divergences

See `.ref/rust-port/audit/exec-quickjs.md` for the recorded comparison with the
CLI's existing sandbox: `console.info`, native stack-overflow handling, lone
surrogates in results, and NUL truncation in `console` logs.
