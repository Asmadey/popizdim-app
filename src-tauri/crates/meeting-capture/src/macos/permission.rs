//! macOS has no public way to ask for the system audio permission. The private TCC calls are the
//! ones Zapyso and AudioCap use; without them the answer is `Unknown`.

use crate::Permission;
use block2::{Block, RcBlock};
use objc2::runtime::Bool;
use objc2_foundation::{NSDictionary, NSString};
use std::ffi::{c_int, c_void, CStr};
use std::sync::{Mutex, OnceLock};

pub const SYSTEM_AUDIO: &str = "kTCCServiceAudioCapture";
pub const MICROPHONE: &str = "kTCCServiceMicrophone";

type Preflight = unsafe extern "C" fn(&NSString, Option<&NSDictionary>) -> c_int;
type Request = unsafe extern "C" fn(&NSString, Option<&NSDictionary>, &Block<dyn Fn(Bool)>);

fn tcc_symbol(name: &CStr) -> Option<*mut c_void> {
    static TCC: OnceLock<usize> = OnceLock::new();
    let tcc = *TCC.get_or_init(|| {
        let path = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
        // SAFETY: a system library without load-time side effects; it stays loaded.
        unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) as usize }
    });
    if tcc == 0 {
        return None;
    }
    // SAFETY: the handle came from dlopen and the name is a valid C string.
    let address = unsafe { libc::dlsym(tcc as *mut c_void, name.as_ptr()) };
    (!address.is_null()).then_some(address)
}

pub fn state(service: &str) -> Permission {
    let Some(address) = tcc_symbol(c"TCCAccessPreflight") else {
        return Permission::Unknown;
    };
    // SAFETY: the signature AudioCap uses; NSString and NSDictionary are toll-free bridged.
    let preflight: Preflight = unsafe { std::mem::transmute(address) };
    match unsafe { preflight(&NSString::from_str(service), None) } {
        0 => Permission::Granted,
        1 => Permission::Denied,
        _ => Permission::Unknown,
    }
}

pub fn request(done: impl FnOnce(bool) + Send + 'static) {
    if !super::supported() {
        return done(false);
    }
    if state(SYSTEM_AUDIO) == Permission::Granted {
        return done(true);
    }
    let Some(address) = tcc_symbol(c"TCCAccessRequest") else {
        return done(false);
    };
    // SAFETY: as above.
    let request: Request = unsafe { std::mem::transmute(address) };
    let done = Mutex::new(Some(done));
    let block = RcBlock::new(move |granted: Bool| {
        let done = done.lock().ok().and_then(|mut done| done.take());
        if let Some(done) = done {
            done(granted.as_bool());
        }
    });
    // SAFETY: TCC copies the block.
    unsafe { request(&NSString::from_str(SYSTEM_AUDIO), None, &block) }
}
