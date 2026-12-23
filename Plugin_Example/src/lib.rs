//! A native plugin: one tool that counts lines and words, and one command, `/count FILE`.

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Value};

static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A string the host gives back to `stabia_plugin_free`.
fn give(value: Value) -> *const c_char {
    CString::new(value.to_string()).unwrap_or_default().into_raw()
}

/// # Safety
/// `text` is a C string of the host, valid during the call.
unsafe fn read(text: *const c_char) -> String {
    CStr::from_ptr(text).to_string_lossy().into_owned()
}

fn count(file: &str) -> Result<String, String> {
    let folder = FOLDER.lock().map_err(|e| e.to_string())?.clone().unwrap_or_default();
    let text = std::fs::read_to_string(folder.join(file)).map_err(|e| format!("{file}: {e}"))?;
    Ok(format!("{file}: {} lines, {} words", text.lines().count(), text.split_whitespace().count()))
}

#[no_mangle]
pub extern "C" fn stabia_plugin_abi_version() -> i32 {
    4
}

#[no_mangle]
pub extern "C" fn stabia_plugin_describe() -> *const c_char {
    give(json!({
        "pluginContract": 4,
        "name": "wordcount",
        "version": "1.0.0",
        "instructions": "Use wordcount when asked how long a file is.",
        "tools": [{
            "name": "wordcount",
            "description": "Counts the lines and words of a file.",
            "inputSchema": { "type": "object", "properties": { "file": { "type": "string" } }, "required": ["file"] },
            "gated": "dynamic"
        }],
        "commands": [{ "name": "count", "summary": "lines and words of a file" }]
    }))
}

/// # Safety
/// `context` is a C string of the host.
#[no_mangle]
pub unsafe extern "C" fn stabia_plugin_start(context: *const c_char) -> *const c_char {
    let context: Value = serde_json::from_str(&read(context)).unwrap_or_default();
    if let Ok(mut folder) = FOLDER.lock() {
        *folder = context["workingDirectory"].as_str().map(PathBuf::from);
    }
    give(json!({"ok": true}))
}

/// A file outside the working folder is asked about.
///
/// # Safety
/// Both are C strings of the host.
#[no_mangle]
pub unsafe extern "C" fn stabia_plugin_gate(_tool: *const c_char, arguments: *const c_char) -> *const c_char {
    let arguments: Value = serde_json::from_str(&read(arguments)).unwrap_or_default();
    let file = arguments["file"].as_str().unwrap_or_default();
    let outside = std::path::Path::new(file).is_absolute() || file.contains("..");
    if outside {
        give(json!({"display": format!("read {file}"), "alwaysAskable": false}))
    } else {
        std::ptr::null()
    }
}

/// # Safety
/// Both are C strings of the host.
#[no_mangle]
pub unsafe extern "C" fn stabia_plugin_invoke(_tool: *const c_char, arguments: *const c_char) -> *const c_char {
    let arguments: Value = serde_json::from_str(&read(arguments)).unwrap_or_default();
    let (success, output, error) = match count(arguments["file"].as_str().unwrap_or_default()) {
        Ok(text) => (true, text, Value::Null),
        Err(e) => (false, String::new(), e.into()),
    };
    give(json!({"ok": true, "result": {"success": success, "output": output, "errorMessage": error}}))
}

/// # Safety
/// Both are C strings of the host.
#[no_mangle]
pub unsafe extern "C" fn stabia_plugin_command(_name: *const c_char, typed: *const c_char) -> *const c_char {
    let message = count(read(typed).trim()).unwrap_or_else(|e| e);
    give(json!({"message": message, "status": "reported"}))
}

#[no_mangle]
pub extern "C" fn stabia_plugin_stop() -> *const c_char {
    give(json!({"ok": true}))
}

/// # Safety
/// `text` was returned by one of the functions above, and is freed once.
#[no_mangle]
pub unsafe extern "C" fn stabia_plugin_free(text: *const c_char) {
    if !text.is_null() {
        drop(CString::from_raw(text.cast_mut()));
    }
}
