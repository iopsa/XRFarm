//! Sample XinuRustyFarm native plugin: answers the ECHO command.
//! Build: rustc --crate-type cdylib -O echo_plugin.rs -o libecho_plugin.so
//! Install: copy the .so into <config>/plugins/ and restart XinuRustyFarm.
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

#[no_mangle]
pub extern "C" fn asf_plugin_name() -> *const c_char {
    CString::new("EchoPlugin").unwrap().into_raw() as *const c_char
}

#[no_mangle]
pub extern "C" fn asf_plugin_version() -> *const c_char {
    CString::new("1.0.0").unwrap().into_raw() as *const c_char
}

#[no_mangle]
pub extern "C" fn asf_plugin_command(
    _bot: *const c_char,
    command: *const c_char,
    args: *const c_char,
) -> *mut c_char {
    if command.is_null() {
        return std::ptr::null_mut();
    }
    let command = unsafe { CStr::from_ptr(command) }.to_string_lossy();
    if command != "ECHO" {
        return std::ptr::null_mut();
    }
    let args = if args.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(args) }.to_string_lossy().into_owned()
    };
    CString::new(format!("Echo: {args}"))
        .unwrap()
        .into_raw()
}

#[no_mangle]
pub extern "C" fn asf_plugin_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}
