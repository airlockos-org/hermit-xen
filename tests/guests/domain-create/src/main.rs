//! Lab-only native libxl creation with an explicit requested domain ID. The
//! ordinary upstream builder/protocols remain intact. This permits real ID reuse
//! evidence without modifying Xen's allocator or creating thousands of domains.
use std::{ffi::CString, io::Read, mem::MaybeUninit, ptr};

// Generated declarations from the exact SDK selected by the lab derivation.
// Naming/layout is upstream ABI, outside first-party formatting/lint scope.
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unsafe_op_in_unsafe_fn
)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/libxl.rs"));
}

/// Own libxl's required native logger until after the context is destroyed.
struct Logger {
    /// Upstream logger object with its base vtable; stderr remains owned by libc.
    raw: *mut ffi::xentoollog_logger,
}

impl Drop for Logger {
    fn drop(&mut self) {
        unsafe {
            ffi::xtl_logger_destroy(self.raw);
        }
    }
}

/// Own the native context until all synchronous libxl operations have returned.
struct Context {
    /// libxl allocation; null is rejected before this wrapper is constructed.
    raw: *mut ffi::libxl_ctx,
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            ffi::libxl_ctx_free(self.raw);
        }
    }
}

/// Own a properly initialized native configuration through parse and creation.
struct Config {
    /// Layout and disposal come from the same pinned upstream SDK.
    raw: ffi::libxl_domain_config,
}

impl Drop for Config {
    fn drop(&mut self) {
        unsafe {
            ffi::libxl_domain_config_dispose(&mut self.raw);
        }
    }
}

/// Read bounded native JSON produced by `xl create -n`, request one free domain
/// ID, and return only after upstream libxl successfully creates its paused VM.
/// Errors are not replayed; the owning lab controller reconciles/tears down the
/// disposable laboratory instead of assuming creation had no external effect.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("native JSON path required")?;
    let requested: u32 = args.next().ok_or("requested domain ID required")?.parse()?;
    if requested == 0 || requested >= 0x7ff0 {
        return Err("ordinary guest domain ID required".into());
    }
    let mut json = Vec::new();
    std::fs::File::open(path)?
        .take(1_048_577)
        .read_to_end(&mut json)?;
    if json.len() > 1_048_576 {
        return Err("native configuration too large".into());
    }
    let json = CString::new(json)?;
    // libxl stores this pointer and dereferences it even for routine diagnostics.
    // Native stderr is valid for the whole process; declaration order keeps the
    // logger alive through Context::drop on both success and every error path.
    let logger = unsafe {
        ffi::xtl_createlogger_stdiostream(ffi::stderr, ffi::xentoollog_level_XTL_INFO, 0)
    };
    if logger.is_null() {
        return Err("libxl logger allocation failed".into());
    }
    let logger = Logger { raw: logger.cast() };
    let mut raw = ptr::null_mut();
    let result = unsafe { ffi::libxl_ctx_alloc(&mut raw, ffi::LIBXL_VERSION as _, 0, logger.raw) };
    if result != 0 || raw.is_null() {
        return Err(format!("libxl context: {result}").into());
    }
    let context = Context { raw };
    let mut config = MaybeUninit::<ffi::libxl_domain_config>::uninit();
    unsafe {
        ffi::libxl_domain_config_init(config.as_mut_ptr());
    }
    let mut config = Config {
        raw: unsafe { config.assume_init() },
    };
    let result =
        unsafe { ffi::libxl_domain_config_from_json(context.raw, &mut config.raw, json.as_ptr()) };
    if result != 0 {
        return Err(format!("libxl native JSON: {result}").into());
    }
    config.raw.c_info.domid = requested;
    let mut domain = u32::MAX;
    let result = unsafe {
        ffi::libxl_domain_create_new(
            context.raw,
            &mut config.raw,
            &mut domain,
            ptr::null(),
            ptr::null(),
        )
    };
    if result != 0 {
        return Err(format!("libxl create: {result}, reported domain {domain}").into());
    }
    if domain != requested {
        return Err(format!("libxl selected {domain}, requested {requested}").into());
    }
    println!("{domain}");
    Ok(())
}
