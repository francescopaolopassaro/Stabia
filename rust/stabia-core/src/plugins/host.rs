//! The plugin's side of the pipe: one process for one native library, so that a fault in it takes
//! nothing else down. Requests and replies are one JSON object to a line.
//!
//! The library exports the C functions of Kodinn CLI's plugin contract (version 2 to 4), named
//! `stabia_plugin_*` or `KodinnCli_plugin_*`; everything that crosses is UTF-8 JSON.

use std::cell::Cell;
use std::ffi::{c_char, CStr, CString};
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use libloading::Library;
use serde_json::{json, Value};

const OLDEST: i32 = 2;
const NEWEST: i32 = 4;

type Version = unsafe extern "C" fn() -> i32;
type Ask = unsafe extern "C" fn() -> *const c_char;
type Start = unsafe extern "C" fn(*const c_char) -> *const c_char;
type Call = unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char;
type Free = unsafe extern "C" fn(*const c_char);
type Attach = unsafe extern "C" fn(*const HostCalls);

/// What a plugin may call to report while it works.
#[repr(C)]
struct HostCalls {
    size: u32,
    progress: unsafe extern "C" fn(*const c_char, f64, *const c_char),
    log: unsafe extern "C" fn(*const c_char, i32, *const c_char),
    stream: unsafe extern "C" fn(*const c_char, *const c_char),
    current_call: unsafe extern "C" fn() -> *const c_char,
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

/// Where the callbacks write; one library to a process.
static OUT: OnceLock<Out> = OnceLock::new();

thread_local! {
    static CURRENT: Cell<*const c_char> = const { Cell::new(std::ptr::null()) };
}

fn send(out: &Out, line: &Value) {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// # Safety
/// `text` is null or a C string.
unsafe fn text(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    CStr::from_ptr(text).to_string_lossy().into_owned()
}

/// A report for the call named, or else the one this thread is serving.
unsafe fn report(call: *const c_char, mut event: Value) {
    let call = if call.is_null() { CURRENT.get() } else { call };
    event["id"] = text(call).parse::<u64>().unwrap_or(0).into();
    if let Some(out) = OUT.get() {
        send(out, &event);
    }
}

unsafe extern "C" fn progress(call: *const c_char, percent: f64, message: *const c_char) {
    report(call, json!({"event": "progress", "percent": percent, "text": text(message)}));
}

unsafe extern "C" fn log(call: *const c_char, level: i32, line: *const c_char) {
    report(call, json!({"event": "log", "level": level, "text": text(line)}));
}

unsafe extern "C" fn stream(call: *const c_char, piece: *const c_char) {
    report(call, json!({"event": "stream", "text": text(piece)}));
}

unsafe extern "C" fn current_call() -> *const c_char {
    CURRENT.get()
}

static CALLS: HostCalls = HostCalls {
    size: std::mem::size_of::<HostCalls>() as u32,
    progress,
    log,
    stream,
    current_call,
};

struct Exports {
    describe: Ask,
    start: Start,
    gate: Call,
    invoke: Call,
    stop: Ask,
    free: Free,
    poll: Option<Ask>,
    command: Option<Call>,
    attach: Option<Attach>,
    /// Kept loaded as long as the functions are used.
    _library: Library,
}

/// # Safety
/// `T` is the signature the contract gives the function.
unsafe fn find<T: Copy>(library: &Library, name: &str) -> Option<T> {
    ["stabia", "KodinnCli"].iter().find_map(|prefix| library.get::<T>(format!("{prefix}_plugin_{name}\0").as_bytes()).ok().map(|s| *s))
}

impl Exports {
    fn load(path: &Path) -> Result<Self, String> {
        // SAFETY: loading a library runs its code; the user approved this very file, and the
        // process is its own.
        unsafe {
            let library = Library::new(path).map_err(|e| format!("cannot load {}: {e}", path.display()))?;
            let missing = |name: &str| format!("the library does not export plugin_{name}");
            let version: Version = find(&library, "abi_version").ok_or_else(|| missing("abi_version"))?;
            let version = version();
            if !(OLDEST..=NEWEST).contains(&version) {
                return Err(format!("the library speaks plugin contract {version}; this Stabia speaks {OLDEST} to {NEWEST}"));
            }
            Ok(Self {
                describe: find(&library, "describe").ok_or_else(|| missing("describe"))?,
                start: find(&library, "start").ok_or_else(|| missing("start"))?,
                gate: find(&library, "gate").ok_or_else(|| missing("gate"))?,
                invoke: find(&library, "invoke").ok_or_else(|| missing("invoke"))?,
                stop: find(&library, "stop").ok_or_else(|| missing("stop"))?,
                free: find(&library, "free").ok_or_else(|| missing("free"))?,
                poll: find(&library, "poll"),
                command: find(&library, "command"),
                attach: find(&library, "attach"),
                _library: library,
            })
        }
    }

    /// Copies what the plugin returned and gives the memory back to it.
    fn take(&self, returned: *const c_char) -> Option<String> {
        if returned.is_null() {
            return None;
        }
        // SAFETY: the contract returns a C string that `free` releases, once.
        unsafe {
            let copy = text(returned);
            (self.free)(returned);
            Some(copy)
        }
    }

    fn call(&self, function: Call, name: &str, arguments: &Value) -> Option<String> {
        let (name, arguments) = (CString::new(name).ok()?, CString::new(arguments.to_string()).ok()?);
        // SAFETY: both strings live until the call returns.
        self.take(unsafe { function(name.as_ptr(), arguments.as_ptr()) })
    }
}

/// The plugin's envelope as a reply: `ok`, `result`, `error`.
fn envelope(id: u64, answer: Option<String>) -> Value {
    let Some(answer) = answer else { return json!({"id": id, "ok": false, "error": "the plugin returned nothing"}) };
    match serde_json::from_str::<Value>(&answer) {
        Ok(Value::Object(mut reply)) if reply.get("ok").is_some_and(Value::is_boolean) => {
            reply.insert("id".into(), id.into());
            Value::Object(reply)
        }
        _ => json!({"id": id, "ok": false, "error": format!("the plugin's answer is not an envelope: {}", answer.chars().take(200).collect::<String>())}),
    }
}

fn answer(exports: &Exports, request: &Value) -> Value {
    let id = request["id"].as_u64().unwrap_or(0);
    let tool = request["toolName"].as_str().unwrap_or_default();
    let arguments = if request["arguments"].is_object() { request["arguments"].clone() } else { json!({}) };
    match request["kind"].as_str().unwrap_or_default() {
        "start" => {
            let context = CString::new(arguments.to_string()).unwrap_or_default();
            // SAFETY: the string lives until the call returns.
            envelope(id, exports.take(unsafe { (exports.start)(context.as_ptr()) }))
        }
        "stop" => envelope(id, exports.take(unsafe { (exports.stop)() })),
        "gate" => match exports.call(exports.gate, tool, &arguments) {
            None => json!({"id": id, "ok": true}),
            // What cannot be read means: ask, and offer nothing standing.
            Some(said) => match serde_json::from_str::<Value>(&said) {
                Ok(gate) if gate["display"].is_string() => json!({"id": id, "ok": true, "gate": gate}),
                _ => json!({"id": id, "ok": true, "gate": {"display": tool, "alwaysAskable": false}}),
            },
        },
        "invoke" => {
            let call = CString::new(id.to_string()).unwrap_or_default();
            CURRENT.set(call.as_ptr());
            let reply = envelope(id, exports.call(exports.invoke, tool, &arguments));
            CURRENT.set(std::ptr::null());
            reply
        }
        "command" => match exports.command {
            Some(command) => {
                let typed = request["typed"].as_str().unwrap_or_default();
                let (name, typed) = (CString::new(tool).unwrap_or_default(), CString::new(typed).unwrap_or_default());
                // SAFETY: both strings live until the call returns.
                let said = exports.take(unsafe { command(name.as_ptr(), typed.as_ptr()) });
                let command: Value = said.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({"message": null, "status": "reported"}));
                json!({"id": id, "ok": true, "command": command})
            }
            None => json!({"id": id, "ok": false, "error": "the library declares a command and does not export plugin_command"}),
        },
        other => json!({"id": id, "ok": false, "error": format!("unknown request '{other}'")}),
    }
}

/// Serves the library at `path` until the input ends. The first line written says what it is.
pub fn serve(path: &Path, input: impl BufRead, output: Box<dyn Write + Send>) -> Result<(), String> {
    let out: Out = Arc::new(Mutex::new(output));
    let _ = OUT.set(Arc::clone(&out));
    let exports = match Exports::load(path) {
        Ok(exports) => Arc::new(exports),
        Err(e) => {
            send(&out, &json!({"ready": false, "error": e}));
            return Err(e);
        }
    };
    let manifest = exports.take(unsafe { (exports.describe)() }).and_then(|m| serde_json::from_str::<Value>(&m).ok());
    let Some(manifest) = manifest else {
        let e = "the plugin does not describe itself".to_string();
        send(&out, &json!({"ready": false, "error": e}));
        return Err(e);
    };
    if let Some(attach) = exports.attach {
        // SAFETY: the table lives as long as the process.
        unsafe { attach(&CALLS) };
    }
    send(&out, &json!({"ready": true, "manifest": manifest}));

    let started = Arc::new(AtomicBool::new(false));
    let stopping = Arc::new(AtomicBool::new(false));
    if let Some(poll) = exports.poll.filter(|_| manifest["client"] == true) {
        let (exports, out, started, stopping) = (Arc::clone(&exports), Arc::clone(&out), Arc::clone(&started), Arc::clone(&stopping));
        std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(1));
                if !started.load(Ordering::SeqCst) {
                    continue;
                }
                // SAFETY: poll takes nothing and returns a string or null.
                let asked = exports.take(unsafe { poll() }).and_then(|s| serde_json::from_str::<Value>(&s).ok());
                if let Some(goal) = asked.as_ref().filter(|a| a["wantResult"] != true).and_then(|a| a["goal"].as_str()) {
                    send(&out, &json!({"event": "submit", "id": 0, "text": goal}));
                }
            }
        });
    }
    let mut calls = Vec::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        if request["kind"] == "invoke" {
            // Calls may run at the same time.
            let (exports, out) = (Arc::clone(&exports), Arc::clone(&out));
            calls.push(std::thread::spawn(move || send(&out, &answer(&exports, &request))));
            calls.retain(|c| !c.is_finished());
            continue;
        }
        let reply = answer(&exports, &request);
        if request["kind"] == "start" && reply["ok"] == true {
            started.store(true, Ordering::SeqCst);
        }
        send(&out, &reply);
        if request["kind"] == "stop" {
            break;
        }
    }
    stopping.store(true, Ordering::SeqCst);
    calls.into_iter().for_each(|c| drop(c.join()));
    Ok(())
}
