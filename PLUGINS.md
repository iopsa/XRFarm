# XinuRustyFarm plugins

ASF (the .NET original) loads plugin assemblies implementing
`IASFPlugin` from its `plugins` folder. **Those .NET assemblies cannot
be loaded by XinuRustyFarm** — they target the CLR, and XinuRustyFarm is a native
Rust binary. There is no compatibility shim; this is a hard runtime
difference, not a missing feature.

XinuRustyFarm instead provides a native plugin system with the same
extension points:

- **Discovery/listing** — loaded plugins are reported by
  `GET /Api/Plugins` as `{ "Name": ..., "Version": ... }` entries, and
  `POST /Api/Plugins/Update` answers with the same list (there is no
  upstream feed for native plugins; ASF's feed serves .NET assemblies).
- **Commands** — a command XinuRustyFarm does not recognize is offered to
  every plugin (`IASFPlugin.OnBotCommand` equivalent) before the
  caller gets an error.

## Writing a native plugin

A plugin is a shared library (`.so` on Linux, `.dll` on Windows,
`.dylib` on macOS) placed in `<config>/plugins/`. It exports C ABI
functions (all strings are NUL-terminated UTF-8):

| Symbol | Required | Meaning |
| --- | --- | --- |
| `asf_plugin_name() -> *const c_char` | yes | Plugin name |
| `asf_plugin_version() -> *const c_char` | no | Plugin version |
| `asf_plugin_command(bot, command, args) -> *mut c_char` | no | Return a reply string, or NULL when the command is not handled. `command` is upper-case; `args` is the rest of the line, space-joined |
| `asf_plugin_free_string(ptr)` | no | Frees strings returned by the functions above (they are allocated with `CString::into_raw` in Rust plugins) |

Plugins must not panic across the FFI boundary and must not block for
long: command dispatch is synchronous.

A complete sample lives in `plugins-sample/echo_plugin.rs` (answers
`ECHO <text>` with `Echo: <text>`):

```sh
rustc --crate-type cdylib -O plugins-sample/echo_plugin.rs -o libecho_plugin.so
cp libecho_plugin.so <config>/plugins/
```

One example plugin is compiled into XinuRustyFarm itself: `PingExample`
answers `PING` with `Pong!`.
