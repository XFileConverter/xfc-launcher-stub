# xfc-launcher-stub

The native launcher of an XFileConverter folder on Windows: `xfc-cli.exe` (and, for future GUI
entry points, a windowed variant). It has no logic of its own and almost never changes:

1. it finds the folder from its own path and its launcher name from its file name;
2. it reads `state/launch.ptr`, which the manager rewrites after every update: the Python
   interpreter, the active core and manager, and one `entry <launcher> <entry id>` line per entry
   point;
3. it runs `<python> -I -c "<launch shim>" <core src> <manager src> -- <entry id> <args>` with
   `XFC_ROOT` set, waits, and passes the exit code on. Ctrl+C goes to the child (no
   "Terminate batch job?" prompt), and a job object ends the child if the stub is killed.

Linux and macOS folders use a shell script instead. The stub also builds there (it `exec`s), so
the tests run on every OS.

The binary is **not code-signed** (no paid certificates), so a browser download of it may trigger
SmartScreen. The install scripts of `xfc-distribution` avoid that.

## Develop

```sh
cargo test                       # needs Python on the PATH
cargo build --release --features windowed
```

Release: bump `version` in `Cargo.toml`, commit, push a tag `vX.Y.Z`. Then set the version in
`xfc-registry/runtime.toml`.

Design: xfc-docs `design/distribution.md` (P3–P6).
