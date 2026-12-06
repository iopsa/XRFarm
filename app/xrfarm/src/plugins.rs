//! Native plugin system (execution-plan item 7).
//!
//! ASF loads .NET assemblies implementing `IASFPlugin`. Those binaries
//! cannot run inside XinuRustyFarm — a different runtime — so XinuRustyFarm has
//! its own native plugin ABI instead (see `PLUGINS.md` in the repo):
//! shared libraries (`.so`/`.dll`/`.dylib`) placed in
//! `<config>/plugins/`, exporting C functions:
//!
//! - `asf_plugin_name() -> *const c_char` (required)
//! - `asf_plugin_version() -> *const c_char` (optional)
//! - `asf_plugin_command(bot, command, args) -> *mut c_char`
//!   (optional; NULL = not handled, otherwise a reply string)
//! - `asf_plugin_free_string(ptr)` (optional; frees returned strings)
//!
//! Extension points mirror ASF's: a plugin list for the IPC
//! `GET /Api/Plugins` endpoint, and `OnBotCommand`-style dispatch —
//! commands ASF itself does not recognize are offered to plugins
//! before the caller gets a parse error. One built-in example plugin
//! (PING → Pong) is compiled in and always registered.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
}

type CommandFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *const c_char) -> *mut c_char;
type FreeFn = unsafe extern "C" fn(*mut c_char);
type NameFn = unsafe extern "C" fn() -> *const c_char;

trait PluginImpl: Send {
    fn info(&self) -> PluginInfo;
    fn command(&self, bot: &str, command: &str, args: &[String]) -> Option<String>;
}

struct BuiltinPlugin {
    info: PluginInfo,
    handler: fn(&str, &[String]) -> Option<String>,
}

impl PluginImpl for BuiltinPlugin {
    fn info(&self) -> PluginInfo {
        self.info.clone()
    }
    fn command(&self, _bot: &str, command: &str, args: &[String]) -> Option<String> {
        (self.handler)(command, args)
    }
}

struct NativePlugin {
    info: PluginInfo,
    command_fn: Option<CommandFn>,
    free_fn: Option<FreeFn>,
    // Kept alive for as long as the plugin is registered.
    _lib: libloading::Library,
}

impl NativePlugin {
    /// Copy a plugin-owned string out, then hand it back for freeing.
    fn take_string(&self, ptr: *mut c_char) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        if let Some(free) = self.free_fn {
            unsafe { free(ptr) };
        }
        Some(text)
    }
}

impl PluginImpl for NativePlugin {
    fn info(&self) -> PluginInfo {
        self.info.clone()
    }
    fn command(&self, bot: &str, command: &str, args: &[String]) -> Option<String> {
        let f = self.command_fn?;
        let bot_c = CString::new(bot).ok()?;
        let cmd_c = CString::new(command).ok()?;
        let args_c = CString::new(args.join(" ")).ok()?;
        let out = unsafe { f(bot_c.as_ptr(), cmd_c.as_ptr(), args_c.as_ptr()) };
        self.take_string(out)
    }
}

static PLUGINS: Mutex<Vec<Box<dyn PluginImpl>>> = Mutex::new(Vec::new());

fn read_static_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

fn load_native(path: &Path) -> Result<NativePlugin, String> {
    let lib = unsafe { libloading::Library::new(path) }
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let free_fn: Option<FreeFn> = unsafe {
        lib.get::<FreeFn>(b"asf_plugin_free_string\0")
            .ok()
            .map(|f| *f)
    };
    let name_fn: NameFn = unsafe {
        *lib.get::<NameFn>(b"asf_plugin_name\0")
            .map_err(|e| format!("{}: missing asf_plugin_name ({e})", path.display()))?
    };
    let name_ptr = unsafe { name_fn() };
    let name = read_static_string(name_ptr)
        .ok_or_else(|| format!("{}: asf_plugin_name returned null", path.display()))?;
    if let Some(free) = free_fn {
        if !name_ptr.is_null() {
            unsafe { free(name_ptr as *mut c_char) };
        }
    }
    let version = unsafe { lib.get::<NameFn>(b"asf_plugin_version\0") }
        .ok()
        .and_then(|f| read_static_string(unsafe { f() }))
        .unwrap_or_else(|| "0".to_owned());
    let command_fn: Option<CommandFn> = unsafe {
        lib.get::<CommandFn>(b"asf_plugin_command\0")
            .ok()
            .map(|f| *f)
    };
    Ok(NativePlugin {
        info: PluginInfo { name, version },
        command_fn,
        free_fn,
        _lib: lib,
    })
}

/// Register the built-in example plugin and load every native plugin
/// found in `<config_dir>/plugins/`. Called once at startup.
pub fn init(config_dir: &Path) {
    let mut plugins: Vec<Box<dyn PluginImpl>> = Vec::new();
    plugins.push(Box::new(BuiltinPlugin {
        info: PluginInfo {
            name: "PingExample".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        handler: |command, _args| {
            if command == "PING" {
                Some("Pong!".to_owned())
            } else {
                None
            }
        },
    }));
    let dir = config_dir.join("plugins");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            let native = matches!(ext, "so" | "dll" | "dylib");
            if !native {
                continue;
            }
            match load_native(&path) {
                Ok(plugin) => {
                    println!(
                        "Plugin loaded: {} {} ({})",
                        plugin.info.name,
                        plugin.info.version,
                        path.display()
                    );
                    plugins.push(Box::new(plugin));
                }
                Err(e) => eprintln!("Plugin load failed: {e}"),
            }
        }
    }
    *PLUGINS.lock().unwrap() = plugins;
}

/// All registered plugins (ASF's GET /Api/Plugins data).
pub fn list() -> Vec<PluginInfo> {
    PLUGINS
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.info())
        .collect()
}

/// Offer an unrecognized command to the plugins, ASF-style
/// (`IASFPlugin.OnBotCommand`). `raw` is the command text without the
/// leading `!`. Returns the first plugin reply, if any.
pub fn dispatch(bot: &str, raw: &str) -> Option<String> {
    let mut tokens = raw.split_whitespace();
    let command = tokens.next()?.to_ascii_uppercase();
    let args: Vec<String> = tokens.map(str::to_owned).collect();
    for plugin in PLUGINS.lock().unwrap().iter() {
        if let Some(reply) = plugin.command(bot, &command, &args) {
            return Some(reply);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_ping_plugin_answers() {
        init(Path::new("/nonexistent-config-dir"));
        assert_eq!(dispatch("somebot", "ping").as_deref(), Some("Pong!"));
        assert_eq!(dispatch("somebot", "nosuchcommand"), None);
        let names: Vec<String> = list().into_iter().map(|p| p.name).collect();
        assert!(names.contains(&"PingExample".to_owned()));
    }
}
