use super::Engine;
use std::ffi::{c_char, CStr, CString};

#[no_mangle]
pub extern "C" fn mud_new() -> *mut Engine {
    Box::into_raw(Box::default())
}

#[no_mangle]
pub unsafe extern "C" fn mud_execute(engine: *mut Engine, input: *const c_char) -> *mut c_char {
    if engine.is_null() || input.is_null() {
        return std::ptr::null_mut();
    }
    let result = match CStr::from_ptr(input).to_str() {
        Ok(line) => (*engine).respond(line),
        Err(_) => {
            (*engine).batch = None;
            r#"{"error":"invalid UTF-8"}"#.to_owned()
        }
    };
    CString::new(result).unwrap().into_raw()
}
#[no_mangle]
pub unsafe extern "C" fn mud_free_string(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s))
    }
}
#[no_mangle]
pub unsafe extern "C" fn mud_free(engine: *mut Engine) {
    if !engine.is_null() {
        drop(Box::from_raw(engine))
    }
}

#[cfg(feature = "debug-server")]
#[no_mangle]
pub unsafe extern "C" fn mud_debug_start(engine: *mut Engine) -> *mut c_char {
    let Some(world) = engine.as_mut() else {
        return std::ptr::null_mut();
    };
    let result = world
        .start_debug()
        .unwrap_or_else(|e| serde_json::json!({"error":e}));
    CString::new(result.to_string()).unwrap().into_raw()
}
#[cfg(feature = "debug-server")]
#[no_mangle]
pub unsafe extern "C" fn mud_debug_poll(engine: *mut Engine) -> *mut c_char {
    engine
        .as_mut()
        .and_then(Engine::poll_debug)
        .map(|v| CString::new(v.to_string()).unwrap().into_raw())
        .unwrap_or(std::ptr::null_mut())
}
#[cfg(feature = "debug-server")]
#[no_mangle]
pub unsafe extern "C" fn mud_debug_stop(engine: *mut Engine) {
    if let Some(world) = engine.as_mut() {
        world.stop_debug()
    }
}

mod structured;
